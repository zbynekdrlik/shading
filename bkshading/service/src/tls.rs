//! The service's own HTTPS for the `[tls]` name (shading#41). `wstack-https` keeps the certificate:
//! it asks Let's Encrypt, renews in time and shows the one that is there. Here is only what is
//! shading's own: who may read the token's file, the certificate of a release before 1.2.1, the
//! listener ([`crate::https`]) and the state that `/api/cameras` reports as `Aggregate.tls`.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bkshading_proto::wire::TlsStatus;
use wstack_https::{Certificate, Store};

use crate::config::TlsConfig;
use crate::https::Https;

/// The certificate's folder inside the data folder.
const FOLDER: &str = "tls";
/// How often a taken HTTPS port is tried again.
const BIND_RETRY: Duration = Duration::from_secs(30);

#[derive(Debug, Default)]
struct Inner {
    /// Why the port is not bound (`None`: bound, or not tried yet).
    port: Option<String>,
    /// How it stands with the certificate, as its keeper told it last.
    certificate: wstack_https::Https,
    listener: Option<Arc<Https>>,
}

/// What the listener and the certificate's keeper say, for `Aggregate.tls`.
#[derive(Debug)]
pub struct TlsState {
    name: String,
    inner: Mutex<Inner>,
}

impl TlsState {
    /// The state of the `[tls]` name `name`.
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            inner: Mutex::default(),
        }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `Aggregate.tls`: a port that nobody can connect to is named first, then what is wrong with
    /// the certificate.
    pub fn status(&self) -> TlsStatus {
        let inner = self.inner();
        let ended = inner.listener.as_ref().is_some_and(|l| !l.serving());
        let ended = ended.then(|| "the HTTPS server stopped (see the service log)".to_string());
        let until = inner.certificate.until;
        TlsStatus {
            name: self.name.clone(),
            serving: until.is_some() && inner.listener.is_some() && ended.is_none(),
            not_after: until.and_then(|until| until.try_into().ok()),
            last_error: inner
                .port
                .clone()
                .or(ended)
                .or_else(|| inner.certificate.error.clone()),
        }
    }

    /// The bound listener, once there is one.
    pub fn https(&self) -> Option<Arc<Https>> {
        self.inner().listener.clone()
    }
}

/// Why nobody is asked for a certificate, if the token's file must not be used: whoever reads it
/// can write the zone's DNS, so its mode has to be 600 on Unix. A file that is not there yet is
/// fine, it is looked for again at each attempt.
fn refused(token: &Path) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(token).ok()?.permissions().mode() & 0o777;
        (mode != 0o600).then(|| {
            format!(
                "Cloudflare token: {} has mode {mode:o}, not 600: refused (chmod 600 it, owned by \
                 the service's user, and restart the service)",
                token.display()
            )
        })
    }
    #[cfg(not(unix))]
    {
        let _ = token;
        None
    }
}

/// A release before 1.2.1 kept the certificate and its key as two files. They are taken over once,
/// so that no new certificate is asked for, and then they go: the key shall not lie there twice.
fn carry_over(folder: &Path, store: &Store, name: &str) -> Result<bool, String> {
    let (chain, key) = (folder.join("cert.pem"), folder.join("key.pem"));
    if matches!(store.certificate(name), Ok(Some(_))) || !(chain.exists() && key.exists()) {
        return Ok(false);
    }
    let read =
        |file: &Path| std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()));
    let pem = format!("{}\n{}", read(&chain)?, read(&key)?);
    store.keep_certificate(&Certificate::read(pem, name)?)?;
    for file in [&chain, &key] {
        std::fs::remove_file(file).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    Ok(true)
}

/// Serves `app` over HTTPS for `cfg`, next to the plain listener on `bind_ip`, for the service's
/// life: a taken port costs HTTPS only and is tried again. `state` was attached to the aggregator
/// before, so the very first push carries it.
pub fn start(cfg: &TlsConfig, app: axum::Router, bind_ip: IpAddr, state: Arc<TlsState>) {
    let addr = SocketAddr::new(bind_ip, cfg.port);
    let cfg = cfg.clone();
    tracing::info!(name = %cfg.name, %addr, data_dir = %cfg.data_dir.display(), "HTTPS: starting");
    tokio::spawn(async move {
        let folder = cfg.data_dir.join(FOLDER);
        let mut store = Store::new(&folder);
        match carry_over(&folder, &store, &cfg.name) {
            Ok(true) => tracing::info!("HTTPS: the certificate that was there is taken over"),
            Ok(false) => {}
            Err(why) => tracing::warn!("HTTPS: the certificate that was there is not used: {why}"),
        }
        let token = &cfg.token_file;
        let no_token = refused(token);
        if no_token.is_none() {
            store = store.token_in(token);
        }
        let no_token = no_token.unwrap_or_else(|| {
            format!(
                "Cloudflare token: {} does not exist (a token with Zone > DNS > Edit on the \
                 name's zone, mode 600, owned by the service's user)",
                token.display()
            )
        });
        let told = Arc::clone(&state);
        let kept = wstack_https::keep(cfg.name, "bkshading", no_token, store, move |certificate| {
            told.inner().certificate = certificate;
        });
        let config = match wstack_https::config(Arc::new(kept)) {
            Ok(config) => Arc::new(config),
            Err(e) => {
                tracing::error!("HTTPS: {e}");
                state.inner().port = Some(e.to_string());
                return;
            }
        };
        let https = loop {
            match Https::serve(addr, app.clone(), Arc::clone(&config)) {
                Ok(https) => break https,
                Err(e) => {
                    let why = format!("the HTTPS port {addr} cannot be bound: {e}");
                    let known = state.inner().port.replace(why.clone()).is_some();
                    if !known {
                        tracing::warn!(retry_s = BIND_RETRY.as_secs(), "{why}");
                    }
                    tokio::time::sleep(BIND_RETRY).await;
                }
            }
        };
        let mut inner = state.inner();
        inner.port = None;
        inner.listener = Some(Arc::new(https));
    });
}

#[cfg(test)]
pub(crate) mod test_certs;

#[cfg(test)]
mod tests;

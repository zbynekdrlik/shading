//! The service's own HTTPS (shading#41, the airuleset #1414 standard, ported from fohmixer-hub
//! #17): the certificate of the `[tls] name`, its store in the data folder, what it covers and
//! until when, the TLS configuration the HTTPS listener serves it with, the Cloudflare token
//! file, and the state `/api/cameras` reports as `Aggregate.tls`.
//!
//! `<data_dir>/tls/cert.pem` holds the chain (the certificate first) and `<data_dir>/tls/key.pem`
//! its private key (owner-only, mode 600 on Unix). The ACME client (`acme.rs`) writes both; a
//! certificate put there by hand is served the same way.
//!
//! [`start`] runs it all next to the plain-HTTP listener, only when the config has `[tls]`: the
//! HTTPS port is bound (retried while it is taken: a taken port costs HTTPS only), the stored
//! certificate is served, and [`acme::keep`] keeps it renewed for the service's life.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bkshading_proto::wire::TlsStatus;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;

use crate::config::TlsConfig;
use crate::https::Https;

pub mod acme;
pub mod cloudflare;

/// The store's folder inside the data folder.
pub const TLS_DIR: &str = "tls";
/// The chain file.
pub const CERT_FILE: &str = "cert.pem";
/// The private key file.
pub const KEY_FILE: &str = "key.pem";
/// A certificate is renewed when it has less than this left: 30 days.
pub const RENEW_BEFORE_SECS: i64 = 30 * 24 * 60 * 60;
/// How often a taken HTTPS port is tried again.
pub const BIND_RETRY: Duration = Duration::from_secs(30);
/// The longest a Cloudflare token may be (a real one is 40 characters).
pub const MAX_TOKEN_LEN: usize = 256;

/// The wall clock in Unix seconds.
pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// What a certificate covers and until when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertInfo {
    /// Its DNS names (subject alternative names).
    pub names: Vec<String>,
    /// Its end of validity (Unix seconds).
    pub not_after: i64,
}

impl CertInfo {
    /// Whether it names `name` (exactly; DNS names compare without case).
    pub fn covers(&self, name: &str) -> bool {
        self.names.iter().any(|n| n.eq_ignore_ascii_case(name))
    }

    /// Whether it is due for renewal at `now`.
    pub fn renewal_due(&self, now: i64) -> bool {
        self.not_after - now < RENEW_BEFORE_SECS
    }
}

/// A chain and its key, as PEM text, and what the certificate covers.
#[derive(Clone, PartialEq, Eq)]
pub struct Pem {
    pub chain: String,
    pub key: String,
    pub info: CertInfo,
}

impl std::fmt::Debug for Pem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pem")
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

/// The chain's certificates, in order.
fn chain_ders(chain: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(chain.as_bytes())
        .collect::<Result<_, _>>()
        .map_err(|e| format!("the chain does not parse: {e}"))?;
    if certs.is_empty() {
        return Err("the chain holds no certificate".to_string());
    }
    Ok(certs)
}

/// What the chain's first certificate covers and until when.
pub fn cert_info(chain: &str) -> Result<CertInfo, String> {
    let certs = chain_ders(chain)?;
    let (_, cert) = x509_parser::parse_x509_certificate(&certs[0])
        .map_err(|e| format!("the certificate does not parse: {e}"))?;
    let names = cert
        .subject_alternative_name()
        .map_err(|e| format!("the certificate's names do not parse: {e}"))?
        .map(|san| {
            san.value
                .general_names
                .iter()
                .filter_map(|name| match name {
                    x509_parser::extensions::GeneralName::DNSName(dns) => Some(dns.to_string()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(CertInfo {
        names,
        not_after: cert.validity().not_after.timestamp(),
    })
}

/// `chain` and `key` as rustls serves them, on ring: a key that is not the certificate's is an
/// error (what rustls's `with_single_cert` checks).
pub fn certified_key(chain: &str, key: &str) -> Result<Arc<CertifiedKey>, String> {
    let certs = chain_ders(chain)?;
    let key = PrivateKeyDer::from_pem_slice(key.as_bytes())
        .map_err(|e| format!("the private key does not parse: {e}"))?;
    CertifiedKey::from_der(certs, key, &rustls::crypto::ring::default_provider())
        .map(Arc::new)
        .map_err(|e| format!("the certificate and the key do not go together: {e}"))
}

/// The one served certificate, for every client: with or without SNI, whatever name it asks
/// for (rustls's own SNI resolver answers none without SNI, which would fail a client that
/// reaches the box by its IP).
#[derive(Debug)]
struct OneCert(Arc<CertifiedKey>);

impl ResolvesServerCert for OneCert {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(Arc::clone(&self.0))
    }
}

/// The HTTPS listener's TLS configuration for `key`: rustls on ring, TLS 1.2 and 1.3, HTTP/1.1
/// (the `/ws` upgrade included; a WebSocket over HTTP/2 is refused by browsers' servers alike).
pub fn server_config(key: Arc<CertifiedKey>) -> Result<Arc<rustls::ServerConfig>, String> {
    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| format!("TLS versions: {e}"))?
    .with_no_client_auth()
    .with_cert_resolver(Arc::new(OneCert(key)));
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// A checked chain and key: they parse, go together, and cover `name`.
pub fn checked(chain: String, key: String, name: &str) -> Result<Pem, String> {
    certified_key(&chain, &key)?;
    let info = cert_info(&chain)?;
    if !info.covers(name) {
        return Err(format!(
            "the certificate names {:?}, not {name}",
            info.names
        ));
    }
    Ok(Pem { chain, key, info })
}

/// Replaces `path` whole with `data`: written to a temporary file next to it, then renamed (a
/// crash leaves the old file or the new one, never half of one). `private`: the new file is
/// owner-only (mode 600) from its creation on Unix.
pub fn replace_file(path: &Path, data: &[u8], private: bool) -> io::Result<()> {
    use std::io::Write as _;
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let written = options.open(&tmp).and_then(|mut file| {
        // `mode` applies only to a NEW file: a leftover temporary file keeps its own mode.
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(data)?;
        file.sync_all()
    });
    match written.and_then(|()| std::fs::rename(&tmp, path)) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// The certificate store in `<data_dir>/tls/`.
#[derive(Debug, Clone)]
pub struct CertStore {
    dir: PathBuf,
}

impl CertStore {
    /// The store of the data folder `data_dir`.
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join(TLS_DIR),
        }
    }

    /// The chain file's path.
    pub fn cert_path(&self) -> PathBuf {
        self.dir.join(CERT_FILE)
    }

    /// The key file's path.
    pub fn key_path(&self) -> PathBuf {
        self.dir.join(KEY_FILE)
    }

    /// The stored chain and key for `name`: `Ok(None)` when there is none, an error when the
    /// files do not parse, do not go together or do not cover `name` (the caller logs it and
    /// gets a new one).
    pub fn load(&self, name: &str) -> io::Result<Option<Result<Pem, String>>> {
        let read = |path: PathBuf| match std::fs::read_to_string(&path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        };
        match (read(self.cert_path())?, read(self.key_path())?) {
            (Some(chain), Some(key)) => Ok(Some(checked(chain, key, name))),
            _ => Ok(None),
        }
    }

    /// Stores a checked chain and key: the key first (owner-only), then the chain, each replaced
    /// whole (a crash leaves the old pair or a pair `load` refuses, never half a file).
    pub fn save(&self, pem: &Pem) -> io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        replace_file(&self.key_path(), pem.key.as_bytes(), true)?;
        replace_file(&self.cert_path(), pem.chain.as_bytes(), false)
    }
}

/// What the start and the keeper do with the stored certificate of `name`.
#[derive(Debug, PartialEq, Eq)]
pub enum Stored {
    /// Serve it.
    Serve(Box<Pem>),
    /// None stored yet.
    Missing,
    /// It cannot be served (the reason).
    Unusable(String),
}

/// The stored certificate of `name` in `store`.
pub fn stored(store: &CertStore, name: &str) -> Stored {
    match store.load(name) {
        Ok(Some(Ok(pem))) => Stored::Serve(Box::new(pem)),
        Ok(None) => Stored::Missing,
        Ok(Some(Err(why))) => Stored::Unusable(why),
        Err(e) => Stored::Unusable(format!("reading {}: {e}", store.cert_path().display())),
    }
}

/// Why a token file is not used: the start of every such reason, so the keeper retries it every
/// [`acme::NO_TOKEN_RETRY`] and warns of it once.
pub const TOKEN_REFUSED: &str = "Cloudflare token: ";

/// The Cloudflare API token in `path`. Refused (no ACME attempt is made): a missing file, a file
/// another user can read (its mode must be 600 on Unix: the token edits the zone's DNS), a file
/// that holds no token. The reason never quotes the file's content.
pub fn load_token(path: &Path) -> Result<String, String> {
    let shown = path.display();
    let meta = std::fs::metadata(path).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            format!("{TOKEN_REFUSED}{shown} does not exist (a token with Zone > DNS > Edit on the name's zone, mode 600, owned by the service's user)")
        } else {
            format!("{TOKEN_REFUSED}reading {shown}: {e}")
        }
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = meta.permissions().mode() & 0o777;
        if mode != 0o600 {
            return Err(format!(
                "{TOKEN_REFUSED}{shown} has mode {mode:o}, not 600: refused (chmod 600 it, owned by the service's user)"
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = &meta;
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("{TOKEN_REFUSED}reading {shown}: {e}"))?;
    let token = text.trim();
    let shaped = !token.is_empty()
        && token.len() <= MAX_TOKEN_LEN
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !shaped {
        return Err(format!(
            "{TOKEN_REFUSED}{shown} does not hold a Cloudflare API token"
        ));
    }
    Ok(token.to_string())
}

#[derive(Debug, Default)]
struct Inner {
    /// Why the HTTPS port is not bound (`None`: bound, or not tried yet).
    bind_error: Option<String>,
    /// The served certificate.
    cert: Option<CertInfo>,
    /// Why the stored certificate is not served.
    cert_error: Option<String>,
    /// The ACME client's last failure.
    acme_error: Option<String>,
    /// ACME failures in a row.
    acme_failures: u32,
    /// When the ACME client last tried.
    last_attempt: Option<i64>,
}

/// The state the listener and the ACME client write and `Aggregate.tls` reads.
#[derive(Debug)]
pub struct TlsState {
    name: String,
    inner: Mutex<Inner>,
    /// The bound listener (`start` attaches it), for the status and the stop.
    listener: Mutex<Option<Arc<Https>>>,
}

impl TlsState {
    /// The state of the `[tls]` name `name`.
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            inner: Mutex::default(),
            listener: Mutex::default(),
        }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Why the HTTPS port could not be bound (`None`: it is bound).
    pub fn set_bind_error(&self, why: Option<String>) {
        self.inner().bind_error = why;
    }

    /// The listener serves `cert`.
    pub fn set_cert(&self, cert: CertInfo) {
        let mut inner = self.inner();
        inner.cert = Some(cert);
        inner.cert_error = None;
    }

    /// The stored certificate is not served, because of `why`.
    pub fn set_cert_error(&self, why: String) {
        self.inner().cert_error = Some(why);
    }

    /// The ACME client starts an attempt at `now`.
    pub fn acme_attempt(&self, now: i64) {
        self.inner().last_attempt = Some(now);
    }

    /// The ACME client got a certificate.
    pub fn acme_ok(&self) {
        let mut inner = self.inner();
        inner.acme_error = None;
        inner.acme_failures = 0;
    }

    /// An ACME attempt failed because of `why`: how many in a row now, and whether the one before
    /// failed for the same reason.
    pub fn acme_failed(&self, why: String) -> (u32, bool) {
        let mut inner = self.inner();
        let repeated = inner.acme_error.as_ref() == Some(&why);
        inner.acme_error = Some(why);
        inner.acme_failures += 1;
        (inner.acme_failures, repeated)
    }

    /// The ACME failures in a row.
    pub fn acme_failures(&self) -> u32 {
        self.inner().acme_failures
    }

    /// `Aggregate.tls`: the name, the served certificate's end, the last attempt and the reason
    /// HTTPS is not as it should be (a taken port first, then the ACME client's failure, then an
    /// unusable stored certificate).
    pub fn status(&self) -> TlsStatus {
        // A server task that ended (an accept IO error) serves nothing, whatever the certificate.
        let server_down = self.https().is_some_and(|https| !https.serving());
        let inner = self.inner();
        let down = (inner.cert.is_some() && server_down)
            .then(|| "the HTTPS server stopped (see the service log)".to_string());
        TlsStatus {
            name: self.name.clone(),
            serving: inner.cert.is_some() && inner.bind_error.is_none() && !server_down,
            not_after: inner.cert.as_ref().map(|c| c.not_after),
            last_attempt: inner.last_attempt,
            last_error: inner
                .bind_error
                .clone()
                .or(down)
                .or_else(|| inner.acme_error.clone())
                .or_else(|| inner.cert_error.clone()),
        }
    }

    /// Attaches the bound listener.
    pub fn attach(&self, https: Arc<Https>) {
        *self.listener.lock().unwrap_or_else(PoisonError::into_inner) = Some(https);
    }

    /// The bound listener, once there is one.
    pub fn https(&self) -> Option<Arc<Https>> {
        self.listener
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Serves `pem` on `https` and records it.
pub fn serve(https: &Https, state: &TlsState, pem: &Pem) -> Result<(), String> {
    https.set_cert(pem)?;
    state.set_cert(pem.info.clone());
    Ok(())
}

/// At the start: the HTTPS listener serves the stored certificate of `name`, when there is a
/// usable one (else it waits for the ACME client; plain HTTP serves meanwhile).
pub fn serve_stored(https: &Https, state: &TlsState, data_dir: &Path, name: &str) {
    let outcome = match stored(&CertStore::new(data_dir), name) {
        Stored::Serve(pem) => {
            if pem.info.not_after < now_secs() {
                tracing::warn!(name, not_after = pem.info.not_after, "HTTPS: the stored certificate has expired: served until the ACME client replaces it");
            }
            serve(https, state, &pem).err()
        }
        // A normal first start, not an error: the status reads "starting" until the ACME client
        // gets the first certificate (or fails, with its own reason).
        Stored::Missing => {
            tracing::info!(name, "HTTPS: no certificate yet: HTTPS starts with the first one (plain HTTP serves meanwhile)");
            None
        }
        Stored::Unusable(why) => Some(why),
    };
    if let Some(why) = outcome {
        tracing::warn!(name, "HTTPS: {why}");
        state.set_cert_error(why);
    }
}

/// The HTTPS address: the plain listener's IP (`bind_ip`) on the `[tls]` port.
pub fn https_addr(bind_ip: IpAddr, cfg: &TlsConfig) -> SocketAddr {
    SocketAddr::new(bind_ip, cfg.port)
}

/// Binds `addr`, trying again every `retry` while it fails (a taken or forbidden port costs
/// HTTPS only): the bound socket. The first failure is a warning and stays in the status until
/// the port is bound.
pub async fn bind_until_free(
    addr: SocketAddr,
    state: &TlsState,
    retry: Duration,
) -> std::net::TcpListener {
    let mut warned = false;
    loop {
        match Https::listen(addr) {
            Ok(listener) => {
                if warned {
                    tracing::info!(%addr, "HTTPS: the port is bound now");
                }
                state.set_bind_error(None);
                return listener;
            }
            Err(e) => {
                let why = format!("the HTTPS port {addr} cannot be bound: {e}");
                if !warned {
                    tracing::warn!(retry_s = retry.as_secs(), "{why}");
                    warned = true;
                }
                state.set_bind_error(Some(why));
                tokio::time::sleep(retry).await;
            }
        }
    }
}

/// Starts the service's HTTPS for `[tls]` `cfg` next to the plain listener on `bind_ip`: one task
/// binds the port (retried while taken), serves the stored certificate and then keeps it renewed
/// by ACME for the service's life. `state` (made with [`TlsState::new`], attached to the
/// aggregator first, so the very first push carries it) is what `Aggregate.tls` shows; the
/// listener is attached to it once bound (the stop reads it there).
pub fn start(cfg: &TlsConfig, app: axum::Router, bind_ip: IpAddr, state: Arc<TlsState>) {
    let addr = https_addr(bind_ip, cfg);
    let cfg = cfg.clone();
    let task_state = state;
    tracing::info!(name = %cfg.name, %addr, data_dir = %cfg.data_dir.display(), "HTTPS: starting");
    tokio::spawn(async move {
        let https = loop {
            let listener = bind_until_free(addr, &task_state, BIND_RETRY).await;
            match Https::new(listener, app.clone()) {
                Ok(https) => break Arc::new(https),
                Err(e) => {
                    let why = format!("the HTTPS listener: {e}");
                    tracing::error!(retry_s = BIND_RETRY.as_secs(), "{why}");
                    task_state.set_bind_error(Some(why));
                    tokio::time::sleep(BIND_RETRY).await;
                }
            }
        };
        task_state.attach(Arc::clone(&https));
        serve_stored(&https, &task_state, &cfg.data_dir, &cfg.name);
        match acme::Acme::new(&cfg) {
            Ok(acme) => acme::keep(acme, https, task_state).await,
            Err(why) => {
                tracing::error!("ACME: {why}");
                task_state.acme_failed(why);
            }
        }
    });
}

#[cfg(test)]
pub(crate) mod test_certs;

#[cfg(test)]
mod tests;

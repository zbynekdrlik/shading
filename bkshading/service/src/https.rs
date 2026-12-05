//! The HTTPS listener of the `[tls]` name (shading#41, ported from fohmixer-hub's `https.rs`, the
//! #1414 standard): axum-server's rustls acceptor next to the plain-HTTP `:8770` listener, serving
//! the SAME router (panel, `/api/*`, `/ws`). It is bound at the start (`tls::start`), serves from
//! the name's first certificate on (the stored one at the start, else the first the ACME client
//! gets), and a renewed certificate is swapped in for new connections without a restart
//! (`RustlsConfig::reload_from_config`).

use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum_server::tls_rustls::{RustlsAcceptor, RustlsConfig};
use axum_server::Handle;
use tokio::task::JoinHandle;

use crate::tls::Pem;

/// The listener: bound, serving once it has a certificate.
pub struct Https {
    addr: SocketAddr,
    app: Router,
    /// The bound socket until the first certificate starts the server.
    unused: Mutex<Option<std::net::TcpListener>>,
    /// `None` until the first certificate.
    config: Mutex<Option<RustlsConfig>>,
    handle: Handle,
    task: Mutex<Option<JoinHandle<io::Result<()>>>>,
}

impl Https {
    /// Binds `addr` (port 0: any): the socket for [`Https::new`].
    pub fn listen(addr: SocketAddr) -> io::Result<std::net::TcpListener> {
        let listener = std::net::TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        Ok(listener)
    }

    /// Binds `addr` for `app` (tests).
    pub fn bind(addr: SocketAddr, app: Router) -> io::Result<Self> {
        Self::new(Self::listen(addr)?, app)
    }

    /// The listener on the bound `listener` for `app`.
    pub fn new(listener: std::net::TcpListener, app: Router) -> io::Result<Self> {
        Ok(Self {
            addr: listener.local_addr()?,
            app,
            unused: Mutex::new(Some(listener)),
            config: Mutex::default(),
            handle: Handle::new(),
            task: Mutex::new(None),
        })
    }

    /// The bound address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Whether it serves (it has a certificate).
    /// Whether it serves now: it has a certificate and its server task still runs (a server that
    /// ended on an IO error serves nothing, whatever the certificate).
    pub fn serving(&self) -> bool {
        lock(&self.config).is_some()
            && lock(&self.task)
                .as_ref()
                .is_some_and(|task| !task.is_finished())
    }

    /// Serves `pem`. A pair that does not go together is refused and changes nothing. The first
    /// certificate starts the server on the bound socket; after that a new one is swapped in for
    /// new connections. Inside a tokio runtime.
    pub fn set_cert(&self, pem: &Pem) -> Result<(), String> {
        let key = crate::tls::certified_key(&pem.chain, &pem.key)?;
        let config = crate::tls::server_config(key)?;
        let mut current = lock(&self.config);
        if let Some(served) = current.as_ref() {
            served.reload_from_config(config);
            tracing::info!(addr = %self.addr, names = ?pem.info.names, not_after = pem.info.not_after, "HTTPS certificate replaced");
            return Ok(());
        }
        let Some(listener) = lock(&self.unused).take() else {
            return Err("starting the HTTPS listener: the HTTPS listener was stopped".to_string());
        };
        let rustls = RustlsConfig::from_config(config);
        let server = axum_server::Server::from_tcp(listener)
            .acceptor(RustlsAcceptor::new(rustls.clone()))
            .handle(self.handle.clone())
            .serve(
                self.app
                    .clone()
                    .into_make_service_with_connect_info::<SocketAddr>(),
            );
        let addr = self.addr;
        *lock(&self.task) = Some(tokio::spawn(async move {
            let ended = server.await;
            match &ended {
                Ok(()) => tracing::info!(%addr, "HTTPS server ended"),
                Err(e) => {
                    tracing::error!(%addr, error = %e, "the HTTPS server stopped on an error")
                }
            }
            ended
        }));
        *current = Some(rustls);
        tracing::info!(addr = %self.addr, names = ?pem.info.names, not_after = pem.info.not_after, "HTTPS server listening");
        Ok(())
    }

    /// The stop: the socket closes at once, open requests get `drain`.
    pub fn stop(&self, drain: Duration) {
        drop(lock(&self.unused).take());
        self.handle.graceful_shutdown(Some(drain));
    }

    /// Waits up to `bound` for the server to end after [`Https::stop`]; whether it ended (true
    /// when it never served). A wait that timed out can be repeated.
    pub async fn stopped(&self, bound: Duration) -> bool {
        let Some(mut task) = lock(&self.task).take() else {
            return true;
        };
        match tokio::time::timeout(bound, &mut task).await {
            Ok(Ok(Ok(()))) => true,
            Ok(Ok(Err(e))) => {
                tracing::error!(error = %e, "the HTTPS server failed");
                true
            }
            Ok(Err(e)) => {
                tracing::error!(error = %e, "the HTTPS server task failed");
                true
            }
            Err(_) => {
                *lock(&self.task) = Some(task);
                false
            }
        }
    }
}

impl std::fmt::Debug for Https {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Https")
            .field("addr", &self.addr)
            .field("serving", &self.serving())
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Stops `https`, if there is one (`tls::TlsState::https`), and waits up to `bound` for it to end.
pub async fn stop_listener(https: Option<Arc<Https>>, drain: Duration, bound: Duration) {
    if let Some(https) = https {
        https.stop(drain);
        if !https.stopped(bound).await {
            tracing::warn!("the HTTPS server did not end within {bound:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tls::checked;
    use crate::tls::test_certs::{connect, handshake, handshake_sni, TestCa};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    const NAME: &str = "shading.example.org";

    fn serving(app: Router) -> (Https, TestCa) {
        let ca = TestCa::new();
        let now = crate::tls::now_secs();
        let (chain, key) = ca.leaf(&[NAME], now - 3600, now + 86_400);
        let https = Https::bind("127.0.0.1:0".parse().unwrap(), app).unwrap();
        let pem = checked(chain, key, NAME).unwrap();
        https.set_cert(&pem).unwrap();
        (https, ca)
    }

    #[tokio::test]
    async fn the_stop_waits_for_an_open_connection_up_to_its_drain() {
        let (https, _) = serving(Router::new());
        assert!(https.serving());
        // A client that connects and never finishes its handshake holds the server in its drain
        // (once the server has accepted it).
        let _client = tokio::net::TcpStream::connect(https.addr()).await.unwrap();
        for _ in 0..500 {
            if https.handle.connection_count() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(https.handle.connection_count(), 1);
        https.stop(Duration::from_millis(1500));
        assert!(
            !https.stopped(Duration::from_millis(100)).await,
            "still draining"
        );
        // The wait can be repeated: the server ends with its drain.
        assert!(https.stopped(Duration::from_secs(5)).await);
        assert!(https.stopped(Duration::from_millis(1)).await, "ended");
    }

    #[tokio::test]
    async fn an_idle_server_ends_at_once_and_a_second_certificate_is_swapped_in() {
        let (https, first) = serving(Router::new());
        let served = handshake(https.addr(), NAME, &first.pem).await.unwrap();
        assert_eq!(served.names, vec![NAME.to_string()]);
        // Without SNI (a client on the bare IP): the same certificate.
        let no_sni = handshake_sni(https.addr(), NAME, &first.pem, false)
            .await
            .unwrap();
        assert_eq!(no_sni, served);
        // A second certificate, of another CA, replaces the first one for the next connection.
        let ca = TestCa::new();
        let now = crate::tls::now_secs();
        let (chain, key) = ca.leaf(&[NAME], now - 3600, now + 2 * 86_400);
        let pem = checked(chain, key, NAME).unwrap();
        https.set_cert(&pem).unwrap();
        assert!(https.serving());
        let swapped = handshake(https.addr(), NAME, &ca.pem).await.unwrap();
        assert_eq!(swapped.not_after, now + 2 * 86_400);
        assert!(handshake(https.addr(), NAME, &first.pem).await.is_err());
        // A pair that does not go together is refused and changes nothing.
        let mut foreign = pem.clone();
        foreign.key = ca.leaf(&[NAME], now - 3600, now + 86_400).1;
        let error = https.set_cert(&foreign).unwrap_err();
        assert!(
            error.starts_with("the certificate and the key do not go together"),
            "{error}"
        );
        assert_eq!(
            handshake(https.addr(), NAME, &ca.pem).await.unwrap(),
            swapped
        );
        https.stop(Duration::from_millis(100));
        assert!(https.stopped(Duration::from_secs(5)).await);
        // Stopped before it ever served: its socket is closed, it cannot start.
        let unused = Https::bind("127.0.0.1:0".parse().unwrap(), Router::new()).unwrap();
        unused.stop(Duration::from_millis(10));
        assert!(
            unused.stopped(Duration::from_millis(10)).await,
            "never served"
        );
        let error = unused.set_cert(&pem).unwrap_err();
        assert_eq!(
            error,
            "starting the HTTPS listener: the HTTPS listener was stopped"
        );
        assert!(!unused.serving());
    }

    #[tokio::test]
    async fn it_serves_the_router_with_the_peer_address() {
        use axum::extract::ConnectInfo;
        use axum::routing::get;
        let app = Router::new().route(
            "/who",
            get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.ip().to_string() }),
        );
        let (https, ca) = serving(app);
        let mut tls = connect(https.addr(), NAME, &ca.pem, true).await.unwrap();
        tls.write_all(
            b"GET /who HTTP/1.1\r\nHost: shading.example.org\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
        let mut answer = String::new();
        tls.read_to_string(&mut answer).await.ok();
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.ends_with("127.0.0.1"), "{answer}");
        let https = Arc::new(https);
        stop_listener(
            Some(Arc::clone(&https)),
            Duration::from_millis(10),
            Duration::from_secs(5),
        )
        .await;
        assert!(!https.serving(), "an ended server serves nothing");
        stop_listener(None, Duration::from_millis(10), Duration::from_secs(1)).await;
    }
}

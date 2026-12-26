//! The HTTPS listener of the `[tls]` name (shading#41): axum-server's rustls acceptor next to the
//! plain-HTTP `:8770` listener, serving the SAME router (panel, `/api/*`, `/ws`). rustls asks for the
//! certificate at every connection (`wstack_https::Kept`), so a renewed one needs nothing here; while
//! there is none, nobody gets in.

use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum_server::tls_rustls::{RustlsAcceptor, RustlsConfig};
use axum_server::Handle;
use tokio::task::JoinHandle;

/// The listener, from its bind to its stop.
pub struct Https {
    addr: SocketAddr,
    handle: Handle<SocketAddr>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl Https {
    /// Binds `addr` (port 0: any) and serves `app` there. Inside a tokio runtime.
    pub fn serve(
        addr: SocketAddr,
        app: Router,
        config: Arc<rustls::ServerConfig>,
    ) -> io::Result<Self> {
        let listener = std::net::TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let handle = Handle::new();
        let server = axum_server::from_tcp(listener)?
            .acceptor(RustlsAcceptor::new(RustlsConfig::from_config(config)))
            .handle(handle.clone())
            .serve(app.into_make_service_with_connect_info::<SocketAddr>());
        let task = tokio::spawn(async move {
            match server.await {
                Ok(()) => tracing::info!(%addr, "HTTPS server ended"),
                Err(e) => {
                    tracing::error!(%addr, error = %e, "the HTTPS server stopped on an error")
                }
            }
        });
        tracing::info!(%addr, "HTTPS server listening");
        Ok(Self {
            addr,
            handle,
            task: Mutex::new(Some(task)),
        })
    }

    /// The bound address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Whether its server still runs (one that ended on an IO error serves nothing, whatever the
    /// certificate).
    pub fn serving(&self) -> bool {
        lock(&self.task)
            .as_ref()
            .is_some_and(|task| !task.is_finished())
    }

    /// The stop: the socket closes at once, open requests get `drain`.
    pub fn stop(&self, drain: Duration) {
        self.handle.graceful_shutdown(Some(drain));
    }

    /// Waits up to `bound` for the server to end after [`Https::stop`]; whether it ended (true
    /// when it had ended before). A wait that timed out can be repeated.
    pub async fn stopped(&self, bound: Duration) -> bool {
        let Some(mut task) = lock(&self.task).take() else {
            return true;
        };
        match tokio::time::timeout(bound, &mut task).await {
            Ok(Ok(())) => true,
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
    use crate::tls::test_certs::{connect, TestCa};
    use rustls::pki_types::pem::PemObject as _;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    const NAME: &str = "shading.example.org";

    fn serving(app: Router) -> (Https, TestCa) {
        let ca = TestCa::new();
        let (chain, key) = ca.leaf(NAME, 4_000_000_000);
        let chain = CertificateDer::from_pem_slice(chain.as_bytes()).unwrap();
        let key = PrivateKeyDer::from_pem_slice(key.as_bytes()).unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![chain], key)
            .unwrap();
        let any = "127.0.0.1:0".parse().unwrap();
        (Https::serve(any, app, Arc::new(config)).unwrap(), ca)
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

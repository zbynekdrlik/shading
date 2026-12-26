//! shading#41 (the #1414 standard): the REAL service binary with `[tls]` and a certificate in its
//! store serves the panel and the API over TLS on the `[tls]` port while `:8770`-style plain HTTP
//! keeps serving; without `[tls]` there is no HTTPS listener and `/api/cameras` keeps its shape.
//! Let's Encrypt is never asked here: the certificate has 90 days left, and there is no token.
//! The certificate lies there as a release before 1.2.1 left it (shading#120).

use std::io::Read as _;
use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use rustls::pki_types::pem::PemObject as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const NAME: &str = "shading.example.org";
const DAY: i64 = 86_400;

/// The service child, killed when the test ends (also on a failed assert).
struct Service(Child);

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Service {
    /// Kills it and returns everything it logged.
    fn log(mut self) -> String {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let mut out = String::new();
        if let Some(mut stdout) = self.0.stdout.take() {
            stdout.read_to_string(&mut out).unwrap();
        }
        if let Some(mut stderr) = self.0.stderr.take() {
            stderr.read_to_string(&mut out).unwrap();
        }
        out
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// A test CA and a leaf for NAME it signed, ending at `not_after`: (CA PEM, chain PEM, key PEM).
fn ca_and_leaf(not_after: i64) -> (String, String, String) {
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params
        .distinguished_name
        .push(DnType::CommonName, "bkshading test CA");
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = params.self_signed(&ca_key).unwrap();
    let issuer = Issuer::new(params, ca_key);
    let mut leaf = CertificateParams::new(vec![NAME.to_string()]).unwrap();
    leaf.not_before = time::OffsetDateTime::from_unix_timestamp(now() - DAY).unwrap();
    leaf.not_after = time::OffsetDateTime::from_unix_timestamp(not_after).unwrap();
    let key = KeyPair::generate().unwrap();
    let cert = leaf.signed_by(&key, &issuer).unwrap();
    (ca_cert.pem(), cert.pem(), key.serialize_pem())
}

fn start(config: &Path) -> Service {
    Service(
        Command::new(env!("CARGO_BIN_EXE_bkshading"))
            .arg("--config")
            .arg(config)
            .env("RUST_LOG", "info")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start bkshading"),
    )
}

/// A plain-HTTP GET, retried until the service answers (it is just starting): the JSON body.
async fn get_json(url: &str) -> serde_json::Value {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(reply) = client.get(url).send().await {
            if reply.status().is_success() {
                return reply.json().await.unwrap();
            }
        }
        assert!(Instant::now() < deadline, "{url} never answered");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// An HTTPS GET of `path` on `addr` for NAME (SNI), trusting only `ca_pem`: the raw answer.
async fn https_get(addr: SocketAddr, path: &str, ca_pem: &str) -> Result<String, String> {
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(rustls::pki_types::CertificateDer::from_pem_slice(ca_pem.as_bytes()).unwrap())
        .unwrap();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let tcp = tokio::net::TcpStream::connect(addr)
        .await
        .map_err(|e| e.to_string())?;
    let server = rustls::pki_types::ServerName::try_from(NAME.to_string()).unwrap();
    let mut tls = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(server, tcp)
        .await
        .map_err(|e| e.to_string())?;
    tls.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: {NAME}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await
    .map_err(|e| e.to_string())?;
    let mut answer = String::new();
    // A peer that closes without close_notify still gave the whole answer.
    let _ = tls.read_to_string(&mut answer).await;
    Ok(answer)
}

#[tokio::test]
async fn with_tls_and_a_stored_certificate_https_serves_next_to_plain_http() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let not_after = now() + 90 * DAY;
    let (ca, chain, key) = ca_and_leaf(not_after);
    std::fs::create_dir_all(data.join("tls")).unwrap();
    std::fs::write(data.join("tls/cert.pem"), &chain).unwrap();
    std::fs::write(data.join("tls/key.pem"), &key).unwrap();
    let (http_port, https_port) = (free_port(), free_port());
    let config = dir.path().join("bkshading.toml");
    std::fs::write(
        &config,
        format!(
            "bind = \"127.0.0.1:{http_port}\"\n\n[tls]\nname = \"{NAME}\"\nport = {https_port}\n\
             token_file = \"{}\"\ndata_dir = \"{}\"\n",
            dir.path().join("absent-token").display(),
            data.display()
        ),
    )
    .unwrap();
    let service = start(&config);
    // Plain HTTP serves as before.
    let version = get_json(&format!("http://127.0.0.1:{http_port}/api/version")).await;
    assert_eq!(version["version"], env!("CARGO_PKG_VERSION"));
    // HTTPS serves the same router with the stored certificate.
    let addr: SocketAddr = format!("127.0.0.1:{https_port}").parse().unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let answer = loop {
        match https_get(addr, "/api/version", &ca).await {
            Ok(answer) if answer.starts_with("HTTP/1.1 200") => break answer,
            other => {
                assert!(Instant::now() < deadline, "HTTPS never served: {other:?}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    };
    assert!(
        answer.contains(&format!("\"version\":\"{}\"", env!("CARGO_PKG_VERSION"))),
        "{answer}"
    );
    // The panel page too.
    let page = https_get(addr, "/", &ca).await.unwrap();
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    // `/api/cameras` (plain HTTP) reports the served certificate; no ACME attempt was needed.
    let cameras = get_json(&format!("http://127.0.0.1:{http_port}/api/cameras")).await;
    let tls = &cameras["tls"];
    assert_eq!(tls["name"], NAME);
    assert_eq!(tls["serving"], true);
    assert_eq!(tls["notAfter"], not_after);
    assert_eq!(tls.get("lastAttempt"), None);
    assert_eq!(tls["lastError"], serde_json::Value::Null);
    // The same over HTTPS.
    let over_tls = https_get(addr, "/api/cameras", &ca).await.unwrap();
    assert!(
        over_tls.contains(&format!("\"notAfter\":{not_after}")),
        "{over_tls}"
    );
    let log = service.log();
    assert!(log.contains("HTTPS server listening"), "{log}");
    // shading#120: it lies where `wstack-https` keeps it, and the files of an older release are gone.
    let kept = data.join("tls/certificate.sealed");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&kept).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(kept.exists());
    for old in ["cert.pem", "key.pem"] {
        assert!(!data.join("tls").join(old).exists(), "{old}");
    }
}

#[tokio::test]
async fn without_tls_there_is_no_https_and_api_cameras_keeps_its_shape() {
    let dir = tempfile::tempdir().unwrap();
    let http_port = free_port();
    let config = dir.path().join("bkshading.toml");
    std::fs::write(
        &config,
        format!(
            "bind = \"127.0.0.1:{http_port}\"\n\n[[camera]]\nid = \"cam1\"\nlabel = \"CAM1\"\n\
             transport = \"cambox-relay\"\naddress = \"127.0.0.1:9\"\n"
        ),
    )
    .unwrap();
    let service = start(&config);
    let cameras = get_json(&format!("http://127.0.0.1:{http_port}/api/cameras")).await;
    let keys: Vec<&String> = cameras.as_object().unwrap().keys().collect();
    assert_eq!(keys, vec!["cameras", "version"], "{cameras}");
    assert_eq!(cameras["cameras"][0]["id"], "cam1");
    let log = service.log();
    assert!(log.contains("HTTPS: off (no [tls] in the config)"), "{log}");
    assert!(!log.contains("HTTPS: starting"), "{log}");
    assert!(!log.contains("HTTPS server listening"), "{log}");
}

#[test]
fn a_tls_table_the_service_cannot_use_fails_check_config() {
    let dir = tempfile::tempdir().unwrap();
    let cases = [
        ("name = \"nodots\"\ntoken_file = \"/t\"\n", "is not a DNS name"),
        (
            "name = \"a.example.org\"\ntoken_file = \"/t\"\nacme_directory = \"http://ca.example/dir\"\n",
            "unknown field",
        ),
        ("name = \"a.example.org\"\n", "token_file"),
        (
            "name = \"a.example.org\"\ntoken_file = \"/t\"\ntoken = \"secret\"\n",
            "unknown field",
        ),
    ];
    for (body, why) in cases {
        let path = dir.path().join("bad.toml");
        std::fs::write(&path, format!("[tls]\n{body}")).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_bkshading"))
            .arg("--check-config")
            .arg(&path)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{body}");
        assert!(stderr.contains(why), "{body}: {stderr}");
    }
    let good = dir.path().join("good.toml");
    std::fs::write(
        &good,
        "[tls]\nname = \"shading.newlevel.media\"\ntoken_file = \"/etc/bkshading/cloudflare-token\"\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_bkshading"))
        .arg("--check-config")
        .arg(&good)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

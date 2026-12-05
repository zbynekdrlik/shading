//! Tests of `tls/mod.rs` (shading#41, ported from fohmixer-hub's `tls.rs` tests): what a
//! certificate covers, the store, the token file, the state `Aggregate.tls` shows.

use super::test_certs::TestCa;
use super::*;

const DAY: i64 = 24 * 60 * 60;
const NAME: &str = "shading.example.org";

#[test]
fn the_info_names_the_certificate_and_its_end() {
    let ca = TestCa::new();
    let end = now_secs() + 90 * DAY;
    let (chain, _) = ca.leaf(&[NAME, "other.example.org"], now_secs() - DAY, end);
    let info = cert_info(&chain).unwrap();
    assert_eq!(
        info.names,
        vec![NAME.to_string(), "other.example.org".to_string()]
    );
    assert_eq!(info.not_after, end);
    assert!(info.covers(NAME));
    assert!(info.covers("SHADING.example.ORG"));
    assert!(!info.covers("example.org"));
    assert!(!info.covers("x.shading.example.org"));
    // The chain's first certificate counts (a leaf, then the CA).
    let with_ca = format!("{chain}{}", ca.pem);
    assert_eq!(cert_info(&with_ca).unwrap(), info);
    let ca_info = cert_info(&ca.pem).unwrap();
    assert!(ca_info.names.is_empty(), "no names: {ca_info:?}");
}

#[test]
fn bad_chains_are_errors() {
    assert_eq!(cert_info("").unwrap_err(), "the chain holds no certificate");
    let error =
        cert_info("-----BEGIN CERTIFICATE-----\n!!!\n-----END CERTIFICATE-----\n").unwrap_err();
    assert!(error.starts_with("the chain does not parse"), "{error}");
    let garbage = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    assert!(cert_info(garbage)
        .unwrap_err()
        .starts_with("the certificate does not parse"));
}

#[test]
fn renewal_is_due_under_thirty_days() {
    let info = |left: i64| CertInfo {
        names: vec![],
        not_after: 1_000_000_000 + left,
    };
    let at = 1_000_000_000;
    assert!(!info(30 * DAY).renewal_due(at));
    assert!(info(30 * DAY - 1).renewal_due(at));
    assert!(info(-DAY).renewal_due(at));
    assert_eq!(RENEW_BEFORE_SECS, 2_592_000);
}

#[test]
fn a_matching_pair_makes_a_config_and_a_foreign_key_does_not() {
    let ca = TestCa::new();
    let (chain, key) = ca.leaf(&[NAME], now_secs() - DAY, now_secs() + 90 * DAY);
    let config = server_config(certified_key(&chain, &key).unwrap()).unwrap();
    assert_eq!(config.alpn_protocols, vec![b"http/1.1".to_vec()]);
    let (_, other_key) = ca.leaf(&[NAME], now_secs() - DAY, now_secs() + 90 * DAY);
    let error = certified_key(&chain, &other_key).unwrap_err();
    assert!(
        error.starts_with("the certificate and the key do not go together"),
        "{error}"
    );
    assert!(certified_key(&chain, "not a key")
        .unwrap_err()
        .starts_with("the private key does not parse"));
    assert!(certified_key("", &key).is_err());
    let pem = checked(chain.clone(), key.clone(), NAME).unwrap();
    assert_eq!(pem.info.names, vec![NAME.to_string()]);
    assert_eq!(
        checked(chain, key, "other.example.org").unwrap_err(),
        "the certificate names [\"shading.example.org\"], not other.example.org"
    );
    let shown = format!("{pem:?}");
    assert!(!shown.contains("PRIVATE KEY"), "Debug never shows the key");
    assert!(
        shown.starts_with("Pem { info: CertInfo { names: [\"shading.example.org\"]"),
        "Debug shows what the certificate covers: {shown}"
    );
}

#[test]
fn the_store_saves_and_loads_a_checked_pair() {
    let dir = tempfile::tempdir().unwrap();
    let store = CertStore::new(dir.path());
    assert!(store.load(NAME).unwrap().is_none());
    assert_eq!(stored(&store, NAME), Stored::Missing);
    let ca = TestCa::new();
    let (chain, key) = ca.leaf(&[NAME], now_secs() - DAY, now_secs() + 90 * DAY);
    let pem = checked(chain, key, NAME).unwrap();
    store.save(&pem).unwrap();
    assert_eq!(store.cert_path(), dir.path().join("tls").join("cert.pem"));
    assert_eq!(store.key_path(), dir.path().join("tls").join("key.pem"));
    let loaded = store.load(NAME).unwrap().unwrap().unwrap();
    assert_eq!(loaded, pem);
    assert_eq!(stored(&store, NAME), Stored::Serve(Box::new(pem)));
    // Another configured name: the stored one is refused, not served.
    assert!(store.load("new.example.org").unwrap().unwrap().is_err());
    assert!(matches!(
        stored(&store, "new.example.org"),
        Stored::Unusable(_)
    ));
    // Only a chain, no key: nothing stored.
    std::fs::remove_file(store.key_path()).unwrap();
    assert!(store.load(NAME).unwrap().is_none());
    // An unreadable file is an error.
    std::fs::create_dir(store.key_path()).unwrap();
    assert!(store.load(NAME).is_err());
    assert!(matches!(stored(&store, NAME), Stored::Unusable(why) if why.starts_with("reading ")));
}

#[cfg(unix)]
#[test]
fn the_stored_key_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let ca = TestCa::new();
    let (chain, key) = ca.leaf(&[NAME], now_secs() - DAY, now_secs() + 90 * DAY);
    let store = CertStore::new(dir.path());
    store.save(&checked(chain, key, NAME).unwrap()).unwrap();
    let mode = std::fs::metadata(store.key_path())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// Writes `content` to `dir/token` with `mode` (Unix).
fn token_file(dir: &Path, content: &str, mode: u32) -> PathBuf {
    let path = dir.join("token");
    // A file left read-only (0400) by an earlier case cannot be overwritten.
    let _ = std::fs::remove_file(&path);
    std::fs::write(&path, content).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = mode;
    path
}

#[test]
fn a_600_token_file_is_read_trimmed() {
    let dir = tempfile::tempdir().unwrap();
    let secret = "AbC-12_x".repeat(5);
    let path = token_file(dir.path(), &format!("{secret}\n"), 0o600);
    assert_eq!(load_token(&path).unwrap(), secret);
}

#[cfg(unix)]
#[test]
fn a_token_file_with_a_mode_other_than_600_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let secret = "s".repeat(40);
    for mode in [0o644, 0o640, 0o604, 0o660, 0o400, 0o700] {
        let path = token_file(dir.path(), &secret, mode);
        let error = load_token(&path).unwrap_err();
        assert!(error.starts_with(TOKEN_REFUSED), "{mode:o}: {error}");
        assert!(
            error.contains(&format!("has mode {mode:o}, not 600: refused")),
            "{mode:o}: {error}"
        );
        assert!(!error.contains(&secret), "never the token: {error}");
    }
}

#[test]
fn a_missing_or_malformed_token_file_is_refused_without_quoting_it() {
    let dir = tempfile::tempdir().unwrap();
    let missing = load_token(&dir.path().join("absent")).unwrap_err();
    assert!(missing.starts_with(TOKEN_REFUSED), "{missing}");
    assert!(missing.contains("does not exist"), "{missing}");
    for bad in [
        "",
        "  \n",
        "has a space inside",
        "quote\"d",
        &"x".repeat(300),
    ] {
        let path = token_file(dir.path(), bad, 0o600);
        let error = load_token(&path).unwrap_err();
        assert!(
            error.ends_with("does not hold a Cloudflare API token"),
            "{bad:?}: {error}"
        );
        if !bad.trim().is_empty() {
            assert!(!error.contains(bad.trim()), "never the content: {error}");
        }
    }
}

#[test]
fn the_status_names_the_reason_https_is_not_right() {
    let state = TlsState::new(NAME);
    assert_eq!(
        state.status(),
        TlsStatus {
            name: NAME.into(),
            ..TlsStatus::default()
        }
    );
    state.set_cert_error("no certificate yet".into());
    assert_eq!(
        state.status().last_error.as_deref(),
        Some("no certificate yet")
    );
    state.acme_attempt(77);
    assert_eq!(state.acme_failed("HTTP 500".into()), (1, false));
    assert_eq!(state.acme_failed("HTTP 500".into()), (2, true));
    assert_eq!(state.acme_failures(), 2);
    let status = state.status();
    assert_eq!(status.last_attempt, Some(77));
    assert_eq!(status.last_error.as_deref(), Some("HTTP 500"));
    assert!(!status.serving);
    // A taken port is the first thing to tell.
    state.set_bind_error(Some("port taken".into()));
    assert_eq!(state.status().last_error.as_deref(), Some("port taken"));
    state.set_bind_error(None);
    state.set_cert(CertInfo {
        names: vec![NAME.into()],
        not_after: 1234,
    });
    state.acme_ok();
    let status = state.status();
    assert_eq!(
        (status.serving, status.not_after, status.last_error),
        (true, Some(1234), None)
    );
    assert_eq!(state.acme_failures(), 0);
}

#[tokio::test]
async fn a_taken_port_is_retried_and_named_in_the_status_until_it_is_free() {
    let state = TlsState::new(NAME);
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = taken.local_addr().unwrap();
    let bind = {
        let state = &state;
        async move { bind_until_free(addr, state, Duration::from_millis(20)).await }
    };
    tokio::pin!(bind);
    // While taken: still trying, the reason in the status.
    assert!(
        tokio::time::timeout(Duration::from_millis(150), &mut bind)
            .await
            .is_err(),
        "still trying"
    );
    let why = state.status().last_error.unwrap();
    assert!(
        why.starts_with(&format!("the HTTPS port {addr} cannot be bound")),
        "{why}"
    );
    drop(taken);
    let listener = tokio::time::timeout(Duration::from_secs(5), bind)
        .await
        .unwrap();
    assert_eq!(listener.local_addr().unwrap(), addr);
    assert_eq!(state.status().last_error, None);
}

#[tokio::test]
async fn a_server_that_ended_is_not_reported_serving() {
    let dir = tempfile::tempdir().unwrap();
    let state = TlsState::new(NAME);
    let https = Arc::new(Https::bind("127.0.0.1:0".parse().unwrap(), axum::Router::new()).unwrap());
    state.attach(Arc::clone(&https));
    // No stored certificate: a normal first start, no error ("starting" in the panel).
    serve_stored(&https, &state, dir.path(), NAME);
    let starting = state.status();
    assert_eq!((starting.serving, starting.last_error), (false, None));
    // A stored certificate is served.
    let ca = TestCa::new();
    let (chain, key) = ca.leaf(&[NAME], now_secs() - DAY, now_secs() + 90 * DAY);
    CertStore::new(dir.path())
        .save(&checked(chain, key, NAME).unwrap())
        .unwrap();
    serve_stored(&https, &state, dir.path(), NAME);
    assert!(state.status().serving);
    // The server task ends: no longer serving, and the status says why.
    https.stop(Duration::from_millis(10));
    assert!(https.stopped(Duration::from_secs(5)).await);
    let down = state.status();
    assert!(!down.serving);
    assert_eq!(
        down.last_error.as_deref(),
        Some("the HTTPS server stopped (see the service log)")
    );
    assert_eq!(state.https().unwrap().addr(), https.addr());
}

#[cfg(unix)]
#[test]
fn a_leftover_temporary_file_cannot_widen_the_key_mode() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("key.pem");
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    std::fs::write(&tmp, "old").unwrap();
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644)).unwrap();
    replace_file(&path, b"new", true).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
}

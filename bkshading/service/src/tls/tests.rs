use super::test_certs::TestCa;
use super::*;
use axum::Router;

const NAME: &str = "shading.example.org";
const UNTIL: i64 = 4_000_000_000;

fn certificate(until: Option<u64>, error: Option<&str>) -> wstack_https::Https {
    wstack_https::Https {
        name: NAME.to_string(),
        until,
        error: error.map(str::to_string),
    }
}

#[test]
fn the_certificate_of_an_older_release_is_taken_over_once_and_its_key_does_not_stay_twice() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let old = [dir.path().join("cert.pem"), dir.path().join("key.pem")];
    let put = |until: i64| {
        let (chain, key) = TestCa::new().leaf(NAME, until);
        std::fs::write(&old[0], chain).unwrap();
        std::fs::write(&old[1], key).unwrap();
    };
    assert_eq!(carry_over(dir.path(), &store, NAME), Ok(false), "no files");
    // For another name: it is not used, and nothing is lost.
    put(UNTIL);
    let error = carry_over(dir.path(), &store, "other.example.org").unwrap_err();
    assert!(error.contains("not for other.example.org"), "{error}");
    assert!(old.iter().all(|file| file.exists()));

    assert_eq!(carry_over(dir.path(), &store, NAME), Ok(true));
    let kept = format!("{:?}", store.certificate(NAME).unwrap().unwrap());
    assert!(kept.contains(&UNTIL.to_string()), "{kept}");
    assert!(!old.iter().any(|file| file.exists()));

    // The kept one wins over files that somebody puts there again.
    put(UNTIL - 1);
    assert_eq!(carry_over(dir.path(), &store, NAME), Ok(false));
    let still = format!("{:?}", store.certificate(NAME).unwrap().unwrap());
    assert_eq!(still, kept);
}

#[cfg(unix)]
#[test]
fn a_token_file_that_others_can_read_is_refused_without_quoting_it() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let token = dir.path().join("token");
    assert_eq!(refused(&token), None, "it may come later");
    let secret = "t".repeat(40);
    std::fs::write(&token, &secret).unwrap();
    for mode in [0o644, 0o640, 0o604, 0o660, 0o400, 0o700] {
        std::fs::set_permissions(&token, std::fs::Permissions::from_mode(mode)).unwrap();
        let error = refused(&token).unwrap();
        assert!(
            error.contains(&format!("has mode {mode:o}, not 600")),
            "{error}"
        );
        assert!(!error.contains(&secret), "never the token: {error}");
    }
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(refused(&token), None);
}

#[tokio::test]
async fn the_status_names_the_reason_https_is_not_right() {
    let state = TlsState::new(NAME);
    let starting = state.status();
    assert_eq!(starting.name, NAME);
    assert_eq!((starting.serving, starting.last_error), (false, None));

    // A certificate alone lets nobody in.
    state.inner().certificate = certificate(Some(7), None);
    assert!(!state.status().serving);
    state.inner().port = Some("taken".to_string());
    state.inner().certificate = certificate(Some(7), Some("no token"));
    assert_eq!(state.status().last_error.as_deref(), Some("taken"));

    let kept = wstack_https::ByName(Vec::new());
    let config = Arc::new(wstack_https::config(Arc::new(kept)).unwrap());
    let any = "127.0.0.1:0".parse().unwrap();
    let https = Arc::new(Https::serve(any, Router::new(), config).unwrap());
    state.inner().port = None;
    state.inner().listener = Some(Arc::clone(&https));
    let served = state.status();
    assert_eq!((served.serving, served.not_after), (true, Some(7)));
    // A renewal that fails: still served.
    assert_eq!(served.last_error.as_deref(), Some("no token"));
    state.inner().certificate = certificate(None, None);
    assert!(!state.status().serving, "no certificate");

    // A server that ended serves nothing, whatever the certificate.
    state.inner().certificate = certificate(Some(7), None);
    https.stop(Duration::from_millis(10));
    assert!(https.stopped(Duration::from_secs(5)).await);
    let ended = state.status();
    assert!(!ended.serving);
    assert!(ended.last_error.unwrap().contains("server stopped"));
}

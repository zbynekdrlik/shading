//! Tests of `acme.rs` (shading#41, ported from fohmixer-hub): the real ACME client
//! (instant-acme) against the local ACME double (`acme/double.rs`) and the Cloudflare DNS API
//! double (`cloudflare::double`), the keeper, and its pure decisions. Never live Let's Encrypt.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use instant_acme::RetryPolicy;

use super::double::{self as ca_double, SharedCa};
use super::*;
use crate::https::Https;
use crate::tls::cloudflare::double::{self as cf, Shared as CfApi};
use crate::tls::test_certs::{handshake, TestCa};
use crate::tls::{now_secs, CertInfo, CertStore, Stored, TlsState};

const NAME: &str = "shading.example.org";
const DAY: i64 = 86_400;

fn cf_secret() -> String {
    "c".repeat(24)
}

/// Writes the Cloudflare token file with mode 600 (or `mode`).
fn write_token(path: &Path, mode: u32) {
    std::fs::write(path, format!("{}\n", cf_secret())).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = mode;
}

/// The config of NAME with its token file and data folder in `dir`.
fn config(dir: &Path, directory: &str) -> TlsConfig {
    crate::config::ServiceConfig::from_toml_str(&format!(
        "[tls]\nname = \"{NAME}\"\ntoken_file = \"{}\"\ndata_dir = \"{}\"\nemail = \"owner@example.org\"\nacme_directory = \"{directory}\"\npropagation_s = 0\n",
        dir.join("cloudflare-token").display(),
        dir.join("data").display(),
    ))
    .unwrap()
    .tls
    .unwrap()
}

/// The two doubles and an ACME client of NAME pointed at them, with the Cloudflare token file
/// written in `dir` when `set_token`.
async fn setup(dir: &Path, set_token: bool) -> (Acme, CfApi, SharedCa) {
    let (cf_base, cf_api) = cf::start(&cf_secret(), &[("example.org", "zone-1")]).await;
    let (directory, ca) = ca_double::start(Arc::clone(&cf_api)).await;
    let cfg = config(dir, &directory);
    if set_token {
        write_token(&cfg.token_file, 0o600);
    }
    let mut acme = Acme::new(&cfg).unwrap();
    assert_eq!(acme.cloudflare_api, crate::tls::cloudflare::API);
    acme.cloudflare_api = cf_base;
    acme.retry = RetryPolicy::new()
        .initial_delay(Duration::from_millis(10))
        .timeout(Duration::from_secs(5));
    (acme, cf_api, ca)
}

fn count(ca: &SharedCa, request: &str) -> usize {
    ca.lock()
        .unwrap()
        .requests
        .iter()
        .filter(|r| r.as_str() == request)
        .count()
}

#[tokio::test]
async fn a_certificate_comes_by_dns01_and_the_record_goes_again() {
    let dir = tempfile::tempdir().unwrap();
    let (acme, cf_api, ca) = setup(dir.path(), true).await;
    let pem = acme.issue().await.unwrap();
    assert_eq!(pem.info.names, vec![NAME.to_string()]);
    assert!(pem.info.not_after > now_secs());
    assert!(pem.chain.contains("BEGIN CERTIFICATE"));
    assert!(pem.key.contains("PRIVATE KEY"));
    // The challenge record was written, checked by the CA, and removed.
    {
        let cf_state = cf_api.lock().unwrap();
        assert!(cf_state.records.is_empty(), "no record stays");
        assert!(
            cf_state
                .calls
                .iter()
                .any(|c| c == "POST /zones/zone-1/dns_records"),
            "{:?}",
            cf_state.calls
        );
        assert!(cf_state
            .calls
            .iter()
            .any(|c| c.starts_with("DELETE /zones/zone-1/dns_records/rec")));
    }
    let accounts = ca.lock().unwrap().new_accounts.clone();
    assert_eq!(accounts.len(), 1);
    assert_eq!(
        accounts[0]["contact"],
        serde_json::json!(["mailto:owner@example.org"])
    );
    assert!(acme.account_path().is_file(), "the account is stored");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(acme.account_path())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "the account key is owner-only");
    }
    // A second certificate reuses the stored account, and the CA reuses the account's valid
    // authorization: no new record, no challenge.
    acme.issue().await.unwrap();
    assert_eq!(count(&ca, "POST /new-account"), 1);
    assert_eq!(count(&ca, "POST /new-order"), 2);
    let posts = cf_api
        .lock()
        .unwrap()
        .calls
        .iter()
        .filter(|c| *c == "POST /zones/zone-1/dns_records")
        .count();
    assert_eq!(posts, 1);
    let challenges = ca
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|r| r.starts_with("POST /chall/"))
        .count();
    assert_eq!(challenges, 1);
}

#[tokio::test]
async fn a_record_a_crashed_attempt_left_is_removed_first() {
    let dir = tempfile::tempdir().unwrap();
    let (acme, cf_api, _ca) = setup(dir.path(), true).await;
    let fqdn = format!("_acme-challenge.{NAME}");
    let ours = crate::tls::cloudflare::TXT_COMMENT.to_string();
    cf_api
        .lock()
        .unwrap()
        .records
        .insert("stale".into(), (fqdn.clone(), "old-value".into(), ours));
    // A record another client (another ACME client) made is left alone.
    cf_api.lock().unwrap().records.insert(
        "foreign".into(),
        (fqdn.clone(), "theirs".into(), "certbot".into()),
    );
    acme.issue().await.unwrap();
    let records = cf_api.lock().unwrap().records.clone();
    assert_eq!(records.keys().collect::<Vec<_>>(), vec!["foreign"]);
    let calls = cf_api.lock().unwrap().calls.clone();
    assert!(calls.contains(&"DELETE /zones/zone-1/dns_records/stale".to_string()));
    assert!(!calls.contains(&"DELETE /zones/zone-1/dns_records/foreign".to_string()));
}

#[tokio::test]
async fn a_refused_challenge_is_an_error_and_the_record_still_goes() {
    let dir = tempfile::tempdir().unwrap();
    let (acme, cf_api, ca) = setup(dir.path(), true).await;
    ca.lock().unwrap().refuse_challenges = true;
    let error = acme.issue().await.unwrap_err();
    assert!(error.starts_with("ACME challenge: "), "{error}");
    assert!(
        error.contains("no TXT record with the key authorization"),
        "{error}"
    );
    assert!(
        cf_api.lock().unwrap().records.is_empty(),
        "removed after the failure too"
    );
    assert!(!CertStore::new(&acme.data_dir).cert_path().exists());
}

#[tokio::test]
async fn a_rate_limited_order_is_an_error_named_by_the_ca() {
    let dir = tempfile::tempdir().unwrap();
    let (acme, cf_api, ca) = setup(dir.path(), true).await;
    ca.lock().unwrap().rate_limited.insert(NAME.into());
    let error = acme.issue().await.unwrap_err();
    assert!(
        error.starts_with("ACME order: ") && error.contains("rateLimited"),
        "{error}"
    );
    assert!(cf_api.lock().unwrap().records.is_empty());
}

#[tokio::test]
async fn without_a_token_file_nothing_is_asked_of_anyone() {
    let dir = tempfile::tempdir().unwrap();
    let (acme, cf_api, ca) = setup(dir.path(), false).await;
    let error = acme.issue().await.unwrap_err();
    assert!(error.starts_with(crate::tls::TOKEN_REFUSED), "{error}");
    assert!(error.contains("does not exist"), "{error}");
    assert!(cf_api.lock().unwrap().calls.is_empty());
    assert!(ca.lock().unwrap().requests.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn a_token_file_readable_by_others_is_refused_before_any_call() {
    let dir = tempfile::tempdir().unwrap();
    let (acme, cf_api, ca) = setup(dir.path(), false).await;
    write_token(&acme.token_file, 0o644);
    let error = acme.issue().await.unwrap_err();
    assert!(error.contains("has mode 644, not 600: refused"), "{error}");
    assert!(!error.contains(&cf_secret()), "never the token: {error}");
    assert!(
        cf_api.lock().unwrap().calls.is_empty(),
        "no Cloudflare call"
    );
    assert!(ca.lock().unwrap().requests.is_empty(), "no ACME attempt");
    // Retried every 5 minutes, warned of once.
    assert_eq!(next_attempt(&error, 7), NO_TOKEN_RETRY);
    assert!(warns(&error, false));
    assert!(!warns(&error, true));
    // chmod 600: the next attempt goes through.
    write_token(&acme.token_file, 0o600);
    acme.issue().await.unwrap();
}

#[tokio::test]
async fn cloudflare_errors_stop_the_attempt_before_the_ca() {
    let dir = tempfile::tempdir().unwrap();
    let (mut acme, cf_api, ca) = setup(dir.path(), true).await;
    acme.name = "shading.elsewhere.org".into();
    let error = acme.issue().await.unwrap_err();
    assert!(
        error.starts_with("no Cloudflare zone for shading.elsewhere.org"),
        "{error}"
    );
    acme.name = NAME.into();
    cf_api.lock().unwrap().fail = Some((500, "Internal error".into()));
    let error = acme.issue().await.unwrap_err();
    assert!(error.ends_with("HTTP 500: Internal error"), "{error}");
    assert!(ca.lock().unwrap().requests.is_empty());
}

#[tokio::test]
async fn another_directory_or_a_corrupt_file_gets_a_new_account() {
    let dir = tempfile::tempdir().unwrap();
    let (mut acme, cf_api, ca) = setup(dir.path(), true).await;
    acme.email = None;
    acme.issue().await.unwrap();
    let accounts = ca.lock().unwrap().new_accounts.clone();
    assert_eq!(accounts[0]["contact"], serde_json::json!([]));
    // Another CA (staging -> production): a new account there.
    let (other, other_ca) = ca_double::start(Arc::clone(&cf_api)).await;
    acme.directory = other;
    acme.issue().await.unwrap();
    assert_eq!(count(&other_ca, "POST /new-account"), 1);
    // Back to the first CA: the stored account is the other CA's now; a corrupt file too.
    let first = ca.lock().unwrap().base.clone();
    acme.directory = format!("{first}/directory");
    std::fs::write(acme.account_path(), b"{not json").unwrap();
    acme.issue().await.unwrap();
    assert_eq!(count(&ca, "POST /new-account"), 2);
    // An account file that cannot be read is an error, never replaced.
    std::fs::remove_file(acme.account_path()).unwrap();
    std::fs::create_dir(acme.account_path()).unwrap();
    assert!(acme
        .issue()
        .await
        .unwrap_err()
        .starts_with("reading the ACME account"));
}

#[test]
fn an_https_directory_uses_the_verified_client() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(
        dir.path(),
        "https://acme-staging-v02.api.letsencrypt.org/directory",
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _inside = runtime.enter();
    let acme = Acme::new(&cfg).unwrap();
    assert_eq!(acme.propagation, Duration::ZERO);
    assert!(acme.builder().is_ok());
}

#[tokio::test]
async fn the_keeper_gets_stores_and_serves_a_certificate() {
    let dir = tempfile::tempdir().unwrap();
    let (acme, _cf, ca) = setup(dir.path(), true).await;
    let data_dir = acme.data_dir.clone();
    let https = Arc::new(Https::bind("127.0.0.1:0".parse().unwrap(), axum::Router::new()).unwrap());
    let state = Arc::new(TlsState::new(NAME));
    let task = tokio::spawn(keep(acme, Arc::clone(&https), Arc::clone(&state)));
    for _ in 0..500 {
        if https.serving() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    task.abort();
    assert!(https.serving());
    let store = CertStore::new(&data_dir);
    assert!(matches!(crate::tls::stored(&store, NAME), Stored::Serve(_)));
    let status = state.status();
    assert_eq!(status.name, NAME);
    assert!(status.serving);
    assert!(status.not_after.unwrap() > now_secs() + 30 * DAY);
    assert!(status.last_attempt.is_some());
    assert_eq!(status.last_error, None);
    let ca_pem = ca.lock().unwrap().test_ca.pem.clone();
    let served = handshake(https.addr(), NAME, &ca_pem).await.unwrap();
    assert_eq!(served.names, vec![NAME.to_string()]);
    https.stop(Duration::from_millis(10));
    assert!(https.stopped(Duration::from_secs(5)).await);
}

#[tokio::test]
async fn a_failed_attempt_is_counted_and_keeps_the_served_certificate() {
    let dir = tempfile::tempdir().unwrap();
    let (acme, _cf, ca) = setup(dir.path(), false).await;
    let https = Https::bind("127.0.0.1:0".parse().unwrap(), axum::Router::new()).unwrap();
    let state = TlsState::new(NAME);
    let store = CertStore::new(&acme.data_dir);
    // The old certificate, 10 days left, is served.
    let old_ca = TestCa::new();
    let now = now_secs();
    let (chain, key) = old_ca.leaf(&[NAME], now - 80 * DAY, now + 10 * DAY);
    let old = crate::tls::checked(chain, key, NAME).unwrap();
    crate::tls::serve(&https, &state, &old).unwrap();
    // No token: retried every 5 minutes, the old certificate stays.
    assert_eq!(
        acme.renew(&store, &https, &state).await,
        Err(NO_TOKEN_RETRY)
    );
    assert_eq!(
        acme.renew(&store, &https, &state).await,
        Err(NO_TOKEN_RETRY)
    );
    let status = state.status();
    assert!(status
        .last_error
        .as_deref()
        .unwrap()
        .starts_with(crate::tls::TOKEN_REFUSED));
    assert_eq!(state.acme_failures(), 2);
    assert_eq!(status.not_after, Some(now + 10 * DAY));
    let served = handshake(https.addr(), NAME, &old_ca.pem).await.unwrap();
    assert_eq!(served.not_after, now + 10 * DAY);
    // With the token file in place, the next attempt succeeds, resets the count and serves the
    // CA's certificate.
    write_token(&acme.token_file, 0o600);
    assert_eq!(acme.renew(&store, &https, &state).await, Ok(()));
    assert_eq!(state.acme_failures(), 0);
    assert_eq!(state.status().last_error, None);
    let ca_pem = ca.lock().unwrap().test_ca.pem.clone();
    let served = handshake(https.addr(), NAME, &ca_pem).await.unwrap();
    assert!(served.not_after > now + 30 * DAY, "{served:?}");
    // A refused challenge (a new authorization: another account) is an error retried after a
    // minute; the new certificate stays served.
    std::fs::remove_file(acme.account_path()).unwrap();
    ca.lock().unwrap().refuse_challenges = true;
    assert_eq!(acme.renew(&store, &https, &state).await, Err(FIRST_RETRY));
    assert_eq!(
        handshake(https.addr(), NAME, &ca_pem).await.unwrap(),
        served
    );
    https.stop(Duration::from_millis(10));
    assert!(https.stopped(Duration::from_secs(5)).await);
}

#[tokio::test]
async fn an_attempt_that_never_ends_is_cut_off() {
    let dir = tempfile::tempdir().unwrap();
    let (mut acme, _cf, _ca) = setup(dir.path(), true).await;
    // The CA takes the connection and never answers.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    acme.directory = format!("http://{}/directory", silent.local_addr().unwrap());
    acme.attempt_limit = Duration::from_millis(300);
    let https = Https::bind("127.0.0.1:0".parse().unwrap(), axum::Router::new()).unwrap();
    let state = TlsState::new(NAME);
    let store = CertStore::new(&acme.data_dir);
    assert_eq!(acme.renew(&store, &https, &state).await, Err(FIRST_RETRY));
    assert_eq!(
        state.status().last_error.as_deref(),
        Some("the attempt did not end within 300ms")
    );
    assert!(!https.serving());
    drop(silent);
}

#[test]
fn failed_attempts_are_retried_after_a_minute_doubling_to_six_hours() {
    let min = |m: u64| Duration::from_secs(60 * m);
    assert_eq!(retry_delay(0), min(1));
    assert_eq!(retry_delay(1), min(1));
    assert_eq!(retry_delay(2), min(2));
    assert_eq!(retry_delay(3), min(4));
    assert_eq!(retry_delay(9), min(256));
    assert_eq!(retry_delay(10), min(360));
    assert_eq!(retry_delay(u32::MAX), min(360));
    assert_eq!(FIRST_RETRY, min(1));
    assert_eq!(MAX_RETRY, min(360));
    assert_eq!(CHECK_EVERY, min(720));
}

#[test]
fn an_attempt_is_cut_off_far_beyond_a_slow_one_that_works() {
    assert_eq!(CA_CHECK, Duration::from_secs(120));
    assert_eq!(ATTEMPT_LIMIT, Duration::from_secs(1800));
    let slowest =
        Duration::from_secs(crate::config::MAX_PROPAGATION_S) + 2 * CA_CHECK + 10 * HTTP_TIMEOUT;
    assert!(ATTEMPT_LIMIT > slowest, "{slowest:?}");
    assert_eq!(
        cut_off(ATTEMPT_LIMIT),
        "the attempt did not end within 1800s"
    );
}

#[test]
fn a_refused_token_is_looked_for_every_five_minutes_and_warned_of_once() {
    let refused = format!("{}x does not exist", crate::tls::TOKEN_REFUSED);
    assert_eq!(NO_TOKEN_RETRY, Duration::from_secs(300));
    assert_eq!(next_attempt(&refused, 1), NO_TOKEN_RETRY);
    assert_eq!(next_attempt(&refused, 12), NO_TOKEN_RETRY);
    assert_eq!(next_attempt("HTTP 500", 1), FIRST_RETRY);
    assert_eq!(next_attempt("HTTP 500", 12), MAX_RETRY);
    assert!(warns(&refused, false));
    assert!(!warns(&refused, true));
    assert!(warns("HTTP 500", true));
    assert!(warns("HTTP 500", false));
}

#[test]
fn a_stored_account_counts_for_its_own_directory_only() {
    let directory = "https://ca.example/directory";
    let bytes = serde_json::to_vec(&serde_json::json!({
        "directory": directory,
        "credentials": {
            "id": "https://ca.example/acct/1",
            "key_pkcs8": "AAAA",
            "directory": directory,
        },
    }))
    .unwrap();
    assert!(stored_account(&bytes, directory).is_some());
    assert!(stored_account(&bytes, "https://other.example/directory").is_none());
    assert!(stored_account(b"{not json", directory).is_none());
    // The key in a file of another shape never reaches the log.
    let quoted = "QUOTEDVALUE";
    let odd = format!(r#"{{"directory": "{directory}", "credentials": "{quoted}"}}"#);
    let error = serde_json::from_str::<StoredAccount>(&odd)
        .err()
        .expect("a string is no account");
    assert!(
        error.to_string().contains(quoted),
        "serde quotes it: {error}"
    );
    let problem = parse_problem(&error);
    assert!(!problem.contains(quoted), "{problem}");
    assert!(
        problem.starts_with("Data error at line 1 column "),
        "{problem}"
    );
}

#[test]
fn a_certificate_is_kept_until_thirty_days_are_left() {
    let now = 1_000_000_000;
    let pem = |days: i64| {
        Stored::Serve(Box::new(crate::tls::Pem {
            chain: String::new(),
            key: String::new(),
            info: CertInfo {
                names: vec![NAME.into()],
                not_after: now + days * DAY,
            },
        }))
    };
    assert_eq!(plan(&pem(60), now), Plan::Keep);
    assert_eq!(plan(&pem(30), now), Plan::Keep);
    assert_eq!(plan(&pem(29), now), Plan::Obtain);
    assert_eq!(plan(&Stored::Missing, now), Plan::Obtain);
    assert_eq!(plan(&Stored::Unusable("x".into()), now), Plan::Obtain);
}

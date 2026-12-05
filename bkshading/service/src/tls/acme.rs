//! The certificate of the `[tls]` name from an ACME CA (shading#41, ported from fohmixer-hub's
//! `acme.rs`, the #1414 standard): Let's Encrypt by DNS-01 through the Cloudflare DNS API, in the
//! service itself (nothing else on the strih to install, renew or watch).
//!
//! [`keep`] runs for the service's life: a stored certificate with 30 days or more left is kept
//! (checked every [`CHECK_EVERY`]); otherwise one attempt orders a new one, writes the challenge
//! record, lets it reach Cloudflare's name servers (`[tls] propagation_s`), answers the
//! challenge, removes the record (always, also after a failure), stores the certificate and its
//! key and swaps them into the HTTPS listener. A failed attempt is logged with its reason, shown
//! in `Aggregate.tls`, and retried after [`next_attempt`] (1 min doubling to 6 h; every 5 min
//! while the token file is missing or refused, warned of once); the old certificate keeps being
//! served meanwhile.
//!
//! The ACME account's credentials are `<data_dir>/acme_account.json` (owner-only); the Cloudflare
//! token is the `[tls] token_file` (mode 600, `tls::load_token`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use instant_acme::{
    Account, AccountBuilder, AccountCredentials, AuthorizationStatus, ChallengeType, Identifier,
    NewAccount, NewOrder, Order, OrderStatus, RetryPolicy,
};
use serde::{Deserialize, Serialize};

use super::cloudflare::Dns;
use super::{CertStore, Pem, Stored, TlsState};
use crate::config::TlsConfig;
use crate::https::Https;

/// How often a kept certificate is looked at again.
pub const CHECK_EVERY: Duration = Duration::from_secs(12 * 60 * 60);
/// The wait after a first failed attempt.
pub const FIRST_RETRY: Duration = Duration::from_secs(60);
/// The longest wait between two failed attempts.
pub const MAX_RETRY: Duration = Duration::from_secs(6 * 60 * 60);
/// The wait while the token file is missing or refused: the check is local (nothing is asked of
/// anyone), so a token put there later is used within minutes.
pub const NO_TOKEN_RETRY: Duration = Duration::from_secs(5 * 60);
/// How long the CA's checks (the DNS record's, then the certificate's) are each polled.
pub const CA_CHECK: Duration = Duration::from_secs(120);
/// The time limit of one Cloudflare call.
pub const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest one attempt may take: far beyond a slow one that works (the propagation wait, at
/// most `config::MAX_PROPAGATION_S`, the two [`CA_CHECK`]s and a few Cloudflare calls of
/// [`HTTP_TIMEOUT`] each). A CA that never answers (instant-acme's requests have no time limit of
/// their own) ends the attempt there.
pub const ATTEMPT_LIMIT: Duration = Duration::from_secs(30 * 60);
/// The account file in the data folder.
pub const ACCOUNT_FILE: &str = "acme_account.json";

/// The wait before the next attempt after `failures` failed ones in a row: [`FIRST_RETRY`]
/// doubling, at most [`MAX_RETRY`].
pub fn retry_delay(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    FIRST_RETRY.saturating_mul(1 << doublings).min(MAX_RETRY)
}

/// Whether `why` is a refused or missing token file.
fn token_refused(why: &str) -> bool {
    why.starts_with(super::TOKEN_REFUSED)
}

/// The wait before the next attempt after `failures` failed ones in a row, the last because of
/// `why`.
pub fn next_attempt(why: &str, failures: u32) -> Duration {
    if token_refused(why) {
        NO_TOKEN_RETRY
    } else {
        retry_delay(failures)
    }
}

/// Whether a failure is logged as a warning: always, except the same token refusal again (every
/// 5 min; the first one was a warning and `Aggregate.tls` keeps showing it).
pub fn warns(why: &str, repeated: bool) -> bool {
    !repeated || !token_refused(why)
}

/// Why an attempt cut off at `limit` failed.
fn cut_off(limit: Duration) -> String {
    format!("the attempt did not end within {limit:?}")
}

/// The stored account when it belongs to `directory`. A file that does not parse is logged
/// ([`parse_problem`]) and replaced by a new account.
fn stored_account(bytes: &[u8], directory: &str) -> Option<StoredAccount> {
    match serde_json::from_slice::<StoredAccount>(bytes) {
        Ok(account) => (account.directory == directory).then_some(account),
        Err(e) => {
            let problem = parse_problem(&e);
            tracing::warn!("ACME: the stored account does not parse ({problem}); making a new one");
            None
        }
    }
}

/// What is logged of a stored account that does not parse: the kind and place of the error,
/// never serde's text (it can quote a value: the key).
fn parse_problem(e: &serde_json::Error) -> String {
    format!(
        "{:?} error at line {} column {}",
        e.classify(),
        e.line(),
        e.column()
    )
}

/// What the keeper does with the stored certificate at `now`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// It has 30 days or more: keep it.
    Keep,
    /// None, unusable or due: get a new one.
    Obtain,
}

/// The plan for `stored` at `now`.
pub fn plan(stored: &Stored, now: i64) -> Plan {
    match stored {
        Stored::Serve(pem) if !pem.info.renewal_due(now) => Plan::Keep,
        _ => Plan::Obtain,
    }
}

/// The account on disk: the directory it belongs to and its credentials.
#[derive(Serialize, Deserialize)]
struct StoredAccount {
    directory: String,
    credentials: AccountCredentials,
}

/// The ACME client of the `[tls]` name.
pub struct Acme {
    pub name: String,
    /// The CA's directory URL (`[tls] acme_directory`).
    pub directory: String,
    pub email: Option<String>,
    /// The wait for the challenge record to reach Cloudflare's name servers.
    pub propagation: Duration,
    pub data_dir: PathBuf,
    pub token_file: PathBuf,
    /// The Cloudflare API (`cloudflare::API`; a double in the tests).
    pub cloudflare_api: String,
    pub http: reqwest::Client,
    /// How long the CA's checks are polled.
    pub retry: RetryPolicy,
    /// Where an attempt is cut off ([`ATTEMPT_LIMIT`]; shorter in the tests).
    pub attempt_limit: Duration,
}

impl Acme {
    /// The client of `cfg`'s name and CA, the real Cloudflare API.
    pub fn new(cfg: &TlsConfig) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(HTTP_TIMEOUT)
            .user_agent(concat!("bkshading/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| format!("the Cloudflare HTTP client: {e}"))?;
        Ok(Self {
            name: cfg.name.clone(),
            directory: cfg.acme_directory.clone(),
            email: cfg.email.clone(),
            propagation: Duration::from_secs(cfg.propagation_s),
            data_dir: cfg.data_dir.clone(),
            token_file: cfg.token_file.clone(),
            cloudflare_api: super::cloudflare::API.to_string(),
            http,
            retry: RetryPolicy::new().timeout(CA_CHECK),
            attempt_limit: ATTEMPT_LIMIT,
        })
    }

    fn account_path(&self) -> PathBuf {
        self.data_dir.join(ACCOUNT_FILE)
    }

    /// The HTTP client for the CA: the verified HTTPS default, plain http only for a loopback
    /// directory (`config::TlsConfig::validate`: the test double).
    fn builder(&self) -> Result<AccountBuilder, String> {
        if self.directory.starts_with("http://") {
            let plain =
                hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
                    .build_http::<instant_acme::BodyWrapper<bytes::Bytes>>();
            return Ok(Account::builder_with_http(Box::new(plain)));
        }
        Account::builder().map_err(|e| format!("the ACME HTTP client: {e}"))
    }

    /// The account: the stored one of this directory, else a new one (stored at once).
    async fn account(&self) -> Result<Account, String> {
        let path = self.account_path();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("reading the ACME account {}: {e}", path.display())),
        };
        if let Some(account) = bytes.and_then(|b| stored_account(&b, &self.directory)) {
            return self
                .builder()?
                .from_credentials(account.credentials)
                .await
                .map_err(|e| format!("the ACME account: {e}"));
        }
        let contact = self.email.as_ref().map(|email| format!("mailto:{email}"));
        let contacts: Vec<&str> = contact.iter().map(String::as_str).collect();
        let (account, credentials) = self
            .builder()?
            .create(
                &NewAccount {
                    contact: &contacts,
                    terms_of_service_agreed: true,
                    only_return_existing: false,
                },
                self.directory.clone(),
                None,
            )
            .await
            .map_err(|e| format!("creating the ACME account: {e}"))?;
        let record = StoredAccount {
            directory: self.directory.clone(),
            credentials,
        };
        let json = serde_json::to_vec(&record).map_err(|e| format!("the ACME account: {e}"))?;
        std::fs::create_dir_all(&self.data_dir)
            .and_then(|()| super::replace_file(&path, &json, true))
            .map_err(|e| format!("storing the ACME account {}: {e}", path.display()))?;
        tracing::info!(directory = %self.directory, "ACME: created an account");
        Ok(account)
    }

    /// Writes the DNS-01 record of every pending authorization and answers its challenge; the
    /// record ids go to `records` as they are made.
    async fn authorize(
        &self,
        order: &mut Order,
        dns: &Dns<'_>,
        zone: &str,
        records: &mut Vec<String>,
    ) -> Result<(), String> {
        let mut authorizations = order.authorizations();
        while let Some(next) = authorizations.next().await {
            let mut authz = next.map_err(|e| format!("ACME authorization: {e}"))?;
            match authz.status {
                AuthorizationStatus::Pending => {}
                AuthorizationStatus::Valid => {
                    tracing::info!(name = %self.name, "ACME: the CA reuses a valid authorization");
                    continue;
                }
                other => return Err(format!("ACME authorization is {other:?}")),
            }
            let mut challenge = authz
                .challenge(ChallengeType::Dns01)
                .ok_or("the CA offers no DNS-01 challenge")?;
            let fqdn = format!("_acme-challenge.{}", challenge.identifier());
            let value = challenge.key_authorization().dns_value();
            records.push(dns.add_txt(zone, &fqdn, &value).await?);
            tracing::info!(%fqdn, wait_s = self.propagation.as_secs(), "ACME: waiting for the record to propagate");
            tokio::time::sleep(self.propagation).await;
            challenge
                .set_ready()
                .await
                .map_err(|e| format!("ACME challenge: {e}"))?;
        }
        let status = order
            .poll_ready(&self.retry)
            .await
            .map_err(|e| format!("ACME check of the DNS record: {e}"))?;
        if status == OrderStatus::Ready {
            Ok(())
        } else {
            Err(format!(
                "the CA did not accept the DNS record (order {status:?})"
            ))
        }
    }

    /// One attempt: a new certificate for the name, checked. A refused token file asks nothing
    /// of anyone.
    pub async fn issue(&self) -> Result<Pem, String> {
        let token = super::load_token(&self.token_file)?;
        let dns = Dns::new(&self.http, &self.cloudflare_api, &token);
        let zone = dns.zone_id(&self.name).await?;
        let fqdn = format!("_acme-challenge.{}", self.name);
        // A record an interrupted attempt left behind.
        for id in dns.txt_records(&zone, &fqdn).await? {
            dns.delete(&zone, &id).await?;
        }
        let account = self.account().await?;
        let mut order = account
            .new_order(&NewOrder::new(&[Identifier::Dns(self.name.clone())]))
            .await
            .map_err(|e| format!("ACME order: {e}"))?;
        let mut records = Vec::new();
        let authorized = self.authorize(&mut order, &dns, &zone, &mut records).await;
        for id in &records {
            if let Err(why) = dns.delete(&zone, id).await {
                tracing::warn!(record = %id, "ACME: the challenge record stays: {why}");
            }
        }
        authorized?;
        let key = order
            .finalize()
            .await
            .map_err(|e| format!("ACME finalize: {e}"))?;
        let chain = order
            .poll_certificate(&self.retry)
            .await
            .map_err(|e| format!("ACME certificate: {e}"))?;
        super::checked(chain, key, &self.name)
    }

    /// A new certificate, stored and served.
    async fn obtain(
        &self,
        store: &CertStore,
        https: &Https,
        state: &TlsState,
    ) -> Result<Pem, String> {
        let pem = self.issue().await?;
        store
            .save(&pem)
            .map_err(|e| format!("storing the certificate: {e}"))?;
        super::serve(https, state, &pem)?;
        Ok(pem)
    }

    /// One attempt that stores and serves what it gets, cut off at the limit: `Err(the wait
    /// before the next one)` when it fails.
    pub async fn renew(
        &self,
        store: &CertStore,
        https: &Https,
        state: &TlsState,
    ) -> Result<(), Duration> {
        state.acme_attempt(super::now_secs());
        tracing::info!(name = %self.name, directory = %self.directory, "ACME: getting a certificate");
        // Only `issue` awaits, so a cut-off attempt has stored and served nothing; a challenge
        // record it leaves goes at the next attempt.
        let attempt = tokio::time::timeout(self.attempt_limit, self.obtain(store, https, state));
        match attempt
            .await
            .unwrap_or_else(|_| Err(cut_off(self.attempt_limit)))
        {
            Ok(pem) => {
                state.acme_ok();
                tracing::info!(name = %self.name, not_after = pem.info.not_after, "ACME: new certificate served");
                Ok(())
            }
            Err(why) => {
                let (failures, repeated) = state.acme_failed(why.clone());
                let wait = next_attempt(&why, failures);
                if warns(&why, repeated) {
                    tracing::warn!(
                        name = %self.name,
                        failures,
                        retry_s = wait.as_secs(),
                        "ACME: no certificate: {why}"
                    );
                } else {
                    tracing::debug!(name = %self.name, failures, "ACME: still no certificate: {why}");
                }
                Err(wait)
            }
        }
    }
}

/// Keeps the name's certificate for the service's life (see the module doc).
pub async fn keep(acme: Acme, https: Arc<Https>, state: Arc<TlsState>) {
    let store = CertStore::new(&acme.data_dir);
    loop {
        let now = super::now_secs();
        let stored = super::stored(&store, &acme.name);
        let decided = plan(&stored, now);
        tracing::debug!(name = %acme.name, plan = ?decided, "ACME: certificate check");
        let wait = match decided {
            Plan::Keep => CHECK_EVERY,
            Plan::Obtain => match acme.renew(&store, &https, &state).await {
                Ok(()) => CHECK_EVERY,
                Err(wait) => wait,
            },
        };
        tokio::time::sleep(wait).await;
    }
}

#[cfg(test)]
#[path = "acme/double.rs"]
pub(crate) mod double;

#[cfg(test)]
#[path = "acme/tests.rs"]
mod tests;

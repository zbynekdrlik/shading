//! A per-client budget of lines per minute for the unauthenticated panel posts (shading#44
//! review): `POST /api/panel/lifecycle` writes one journal line per event and `POST /api/usage`
//! one file row per use, and anything on the venue LAN can post. A client past its budget in the
//! current window gets its extra lines dropped and counted; the window's end logs ONE WARN with
//! the count (written at the next post of any client, so a flood never floods the journal with
//! its own warnings).
//!
//! Each budget is the largest batch the panel itself can send (its outage queue), so one replay
//! after an outage always fits: a lifecycle event or a usage row the panel queued is never
//! dropped by its own resend.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;

/// The budget's window.
pub const BUDGET_WINDOW_MS: u64 = 60_000;

/// Journal lines one client may write per [`BUDGET_WINDOW_MS`] on `POST /api/panel/lifecycle`
/// (events, and a refusal's WARN as one): the most one batch carries (a beacon = the outage queue
/// plus the batch of a send in flight).
pub const LIFECYCLE_LINES_PER_WINDOW: usize = bkshading_proto::lifecycle::MAX_BATCH_EVENTS;

/// Rows one client may store per [`BUDGET_WINDOW_MS`] on `POST /api/usage` (and a refusal's
/// WARN as one): the most one batch carries (the panel's outage queue).
pub const USAGE_LINES_PER_WINDOW: usize = bkshading_proto::usage::MAX_BATCH_EVENTS;

/// The most bytes one post body may carry (the lifecycle and usage posts). Larger is refused with
/// 200 `{"error": "too-large"}` before it is parsed.
pub const MAX_POST_BODY_BYTES: usize = 64 * 1024;

/// The header Cloudflare's tunnel names the real client in.
pub const CF_CLIENT_HEADER: &str = "cf-connecting-ip";

#[derive(Debug, Clone, Copy)]
struct Window {
    start_ms: u64,
    used: usize,
    dropped: usize,
}

/// One endpoint's budget, per client (its IP address). Cheap to share behind an `Arc`.
#[derive(Debug)]
pub struct ClientBudget {
    /// The log's name in the WARN line (`usage`, `panel lifecycle`).
    what: &'static str,
    per_window: usize,
    windows: Mutex<HashMap<String, Window>>,
}

impl ClientBudget {
    pub fn new(what: &'static str, per_window: usize) -> Self {
        Self {
            what,
            per_window,
            windows: Mutex::new(HashMap::new()),
        }
    }

    /// How many of `n` lines `client` may write at `now_ms` (wall clock): the rest is dropped and
    /// counted. Ends every window that is over first (one WARN per window that dropped lines);
    /// a client whose window is over starts a fresh one.
    pub fn admit(&self, client: &str, n: usize, now_ms: u64) -> usize {
        let mut windows = self.windows.lock().unwrap_or_else(|p| p.into_inner());
        windows.retain(|c, w| {
            // A wall clock stepped back also ends the window (never a window that lasts longer).
            let over = now_ms < w.start_ms || now_ms - w.start_ms >= BUDGET_WINDOW_MS;
            if over && w.dropped > 0 {
                tracing::warn!(
                    client = %c,
                    dropped = w.dropped,
                    per_window = self.per_window,
                    window_s = BUDGET_WINDOW_MS / 1000,
                    "{}: client over its line budget, lines dropped",
                    self.what
                );
            }
            !over
        });
        let w = windows.entry(client.to_string()).or_insert(Window {
            start_ms: now_ms,
            used: 0,
            dropped: 0,
        });
        let admitted = n.min(self.per_window - w.used);
        w.used += admitted;
        w.dropped += n - admitted;
        admitted
    }

    /// Whether `client` may write one more line (a refusal's WARN) at `now_ms`.
    pub fn line(&self, client: &str, now_ms: u64) -> bool {
        self.admit(client, 1, now_ms) == 1
    }
}

/// The client a post counts against: the peer's IP, or, when the peer is this host (the
/// Cloudflare tunnel's `cloudflared` runs on the strih and connects over loopback), the IP the
/// tunnel names in [`CF_CLIENT_HEADER`]. Only a loopback peer is trusted with the header: a LAN
/// host that sends it is still counted as itself. Without it every remote panel would share the
/// tunnel's one budget.
pub fn client_of(peer: SocketAddr, cf_client: Option<&str>) -> String {
    if peer.ip().is_loopback() {
        if let Some(ip) = cf_client.and_then(|h| h.trim().parse::<IpAddr>().ok()) {
            return ip.to_string();
        }
    }
    peer.ip().to_string()
}

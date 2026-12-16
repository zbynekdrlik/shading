//! A per-client budget of lines per minute for the unauthenticated panel posts (shading#44
//! review): `POST /api/panel/lifecycle` writes one journal line per event and `POST /api/usage`
//! one file row per use, and anything on the venue LAN can post. A client past its budget in the
//! current window gets its extra lines dropped and counted; the window's end logs ONE WARN with
//! the count (seen at the next post of any client, so a flood never floods the journal with its
//! own warnings).

use std::collections::HashMap;
use std::sync::Mutex;

/// The budget's window.
pub const BUDGET_WINDOW_MS: u64 = 60_000;

/// Lines one client may write per [`BUDGET_WINDOW_MS`] (lifecycle events, usage rows; a refusal
/// line counts as one).
pub const LINES_PER_CLIENT_PER_WINDOW: usize = 120;

/// The most bytes one post body may carry (the lifecycle and usage posts). Larger is refused with
/// 200 `{"error": "too-large"}` before it is parsed.
pub const MAX_POST_BODY_BYTES: usize = 64 * 1024;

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
}

/// The client key of a peer: its IP address (`ip:port` loses the port; anything else as is).
pub fn client_key(peer: &str) -> String {
    peer.parse::<std::net::SocketAddr>()
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| peer.to_string())
}

//! One GATT write at a time, also behind one that was given up (shading#83). Giving up on a write does
//! not stop it: BlueZ goes on waiting for the camera and refuses the next write to the
//! characteristic (`In Progress`) meanwhile. So the next packet, often an exposure press behind a
//! colour, first waits for the end of that one.

use std::future::Future;
use std::time::Duration;

use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio::time::timeout;

#[derive(Default)]
pub struct OneAtATime {
    /// A write nobody waits for any more.
    given_up: Mutex<Option<JoinHandle<Result<(), String>>>>,
}

impl OneAtATime {
    /// Runs `write` and gives up after `limit`; waits at most as long for the end of an older one.
    /// Must run on a tokio runtime.
    pub async fn run<F>(&self, write: F, limit: Duration) -> Result<(), String>
    where
        F: Future<Output = Result<(), String>> + Send + 'static,
    {
        let mut given_up = self.given_up.lock().await;
        if let Some(old) = given_up.as_mut() {
            if timeout(limit, old).await.is_err() {
                return Err(format!(
                    "the packet before it still has no answer after {} ms more",
                    limit.as_millis()
                ));
            }
            *given_up = None;
        }
        let mut running = tokio::spawn(write);
        match timeout(limit, &mut running).await {
            Ok(Ok(sent)) => sent,
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => {
                *given_up = Some(running);
                Err(format!("no answer in {} ms", limit.as_millis()))
            }
        }
    }
}

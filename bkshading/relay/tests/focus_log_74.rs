//! shading#74: what the focus lane writes into the journal. autofocus sends up to 10 commands a
//! second, so a command is a debug line, a failing or recovered path one line per change, and a
//! minute of use one summary.
//!
//! ONE test in its own binary, not in `tests/it/` (shading#88): the camera call logs from a blocking
//! thread, so only a global subscriber sees every line, and a process has only one.

#[path = "it/support/mod.rs"]
mod support;

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bkshading_relay::transport::focus::{FocusPut, FOCUS_SUMMARY_PERIOD};
use bkshading_relay::transport::{CameraAddr, CameraLocator, CameraSession};
use support::{Cam, FakeCamera};

#[derive(Clone, Default)]
struct Journal(Arc<Mutex<Vec<u8>>>);

impl Write for Journal {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Journal {
    /// The focus lane's lines since the last call.
    fn take(&self) -> Vec<String> {
        let bytes = std::mem::take(&mut *self.0.lock().unwrap());
        String::from_utf8(bytes)
            .unwrap()
            .lines()
            .filter(|l| l.contains("transport::focus"))
            .map(str::to_string)
            .collect()
    }

    /// The same without the per-command debug lines.
    fn above_debug(&self) -> Vec<String> {
        let mut lines = self.take();
        lines.retain(|l| !l.contains("DEBUG"));
        lines
    }
}

// Paused time: an idle runtime jumps to the next timer, so the minute costs nothing. Time stands
// still while a blocking task (the camera call) runs.
#[tokio::test(start_paused = true)]
async fn commands_are_debug_changes_one_line_and_a_minute_one_summary_74() {
    let journal = Journal::default();
    let writer = journal.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .init();
    let cam = FakeCamera::start(Cam::default());
    let long = Duration::from_secs(60);
    let session = CameraSession::new(
        CameraLocator::Fixed(CameraAddr {
            host: "127.0.0.1".into(),
            port: cam.addr.port(),
        }),
        "0.2.40-test",
    )
    .with_rest_timeout(long)
    .with_focus_limits(long, long)
    .with_min_read_interval_ms(0);
    let session = tokio::task::spawn_blocking(move || {
        assert!(session.detect().is_some());
        Arc::new(session)
    })
    .await
    .unwrap();
    let lane = session.focus();

    for v in [0.1, 0.2, 0.3] {
        assert!(matches!(lane.put(v).await, Ok(FocusPut::Sent { .. })));
    }
    assert!(lane.read().await.is_ok());
    let lines = journal.take();
    assert_eq!(lines.len(), 3, "one line per command: {lines:#?}");
    for l in &lines {
        assert!(l.contains("DEBUG"), "{l}");
        assert!(l.contains("waited_ms=") && l.contains("camera_ms="), "{l}");
    }

    let refuse = |on: bool| {
        let mut c = cam.cam();
        if on {
            c.refuse.insert("/lens/focus".into(), (400, "no".into()));
        } else {
            c.refuse.remove("/lens/focus");
        }
    };
    refuse(true);
    for _ in 0..3 {
        assert!(lane.put(0.4).await.is_err());
    }
    let lines = journal.above_debug();
    assert_eq!(
        lines.len(),
        1,
        "one line when it starts failing: {lines:#?}"
    );
    assert!(lines[0].contains("WARN") && lines[0].contains("focus path failing"));
    refuse(false);
    for _ in 0..2 {
        assert!(lane.put(0.5).await.is_ok());
    }
    let lines = journal.above_debug();
    assert_eq!(lines.len(), 1, "one line when it works again: {lines:#?}");
    assert!(lines[0].contains("INFO") && lines[0].contains("works again"));

    tokio::time::sleep(FOCUS_SUMMARY_PERIOD + Duration::from_secs(1)).await;
    let lines = journal.take();
    assert_eq!(lines.len(), 1, "one summary: {lines:#?}");
    for part in [
        "INFO",
        " puts=8 ",
        " sent=5 ",
        " superseded=0 ",
        " dropped=0 ",
        " failed=3 ",
        " camera_ms_median=",
        " camera_ms_max=",
        " waited_ms_median=",
        " waited_ms_max=",
        " reads=1 ",
        " reads_failed=0",
    ] {
        assert!(lines[0].contains(part), "{part}: {}", lines[0]);
    }
    // A poll of focus assist on a camera whose displays do not serve it: one WARN, not one per read.
    cam.cam().displays = Some(vec!["LCD".into(), "HDMI".into()]);
    for _ in 0..3 {
        assert!(lane.read_assist().await.is_err());
    }
    let mut lines = journal.above_debug();
    lines.retain(|l| !l.contains("camera displays read"));
    assert_eq!(lines.len(), 1, "{lines:#?}");
    assert!(lines[0].contains("WARN") && lines[0].contains("does not serve focusAssist"));
    // Partial, failed and whole reads are each a change worth one line.
    let read = async |lcd: Option<bool>, hdmi: Option<bool>| {
        {
            let mut c = cam.cam();
            c.displays = Some(vec!["LCD".into(), "HDMI".into()]);
            c.focus_assist = [("LCD", lcd), ("HDMI", hdmi)]
                .into_iter()
                .filter_map(|(n, on)| Some((n.to_string(), on?)))
                .collect();
        }
        for _ in 0..2 {
            let _ = lane.read_assist().await;
        }
        let mut lines = journal.above_debug();
        lines.retain(|l| !l.contains("camera displays read"));
        assert_eq!(lines.len(), 1, "{lines:#?}");
        lines.remove(0)
    };
    let line = read(Some(true), None).await;
    assert!(
        line.contains("WARN") && line.contains("not read: HDMI"),
        "{line}"
    );
    let line = read(None, None).await;
    assert!(
        line.contains("WARN") && line.contains("does not serve"),
        "{line}"
    );
    let line = read(Some(true), Some(false)).await;
    assert!(
        line.contains("INFO") && line.contains("works again"),
        "{line}"
    );
    tokio::time::sleep(FOCUS_SUMMARY_PERIOD + Duration::from_secs(1)).await;
    let lines = journal.above_debug();
    assert!(
        lines[0].contains(" assist_reads=9 assist_partial=2 assist_failed=5"),
        "{lines:#?}"
    );
    // A focal length or off-speed read that fails: one line when it starts, one when it ends,
    // whatever the peaking.
    for (path, what) in [
        ("/lens/zoom", "focal length read"),
        ("/system/format", "off-speed read"),
    ] {
        cam.cam()
            .get_override
            .insert(path.into(), (500, "busy".into()));
        for _ in 0..2 {
            assert!(lane.read_assist().await.is_ok());
        }
        let lines = journal.above_debug();
        assert_eq!(lines.len(), 1, "{lines:#?}");
        assert!(lines[0].contains("WARN") && lines[0].contains(what));
        cam.cam().get_override.remove(path);
        assert!(lane.read_assist().await.is_ok());
        let lines = journal.above_debug();
        assert_eq!(lines.len(), 1, "{lines:#?}");
        assert!(lines[0].contains("INFO") && lines[0].contains(what));
    }
    tokio::time::sleep(FOCUS_SUMMARY_PERIOD + Duration::from_secs(1)).await;
    journal.take();
    // No use, no summary.
    tokio::time::sleep(FOCUS_SUMMARY_PERIOD * 3).await;
    assert_eq!(journal.take(), Vec::<String>::new());
    // The next use opens a new window.
    assert!(lane.put(0.6).await.is_ok());
    tokio::time::sleep(FOCUS_SUMMARY_PERIOD + Duration::from_secs(1)).await;
    let lines = journal.above_debug();
    assert_eq!(lines.len(), 1, "{lines:#?}");
    assert!(lines[0].contains(" puts=1 "), "{}", lines[0]);
    // shading#94: a camera without a display list says so once when it is found. What it does serve
    // was read, so that is no failure, not even after the link was gone.
    let state_read = || {
        let session = Arc::clone(&session);
        tokio::task::spawn_blocking(move || session.read_state().online)
    };
    cam.cam().down = true;
    assert!(!state_read().await.unwrap());
    assert!(lane.read_assist().await.is_err());
    {
        let mut c = cam.cam();
        c.down = false;
        c.displays = None;
    }
    assert!(state_read().await.unwrap());
    journal.take();
    for _ in 0..3 {
        assert!(lane.read_assist().await.is_ok());
    }
    let lines = journal.above_debug();
    assert_eq!(lines.len(), 2, "{lines:#?}");
    assert!(lines[0].contains("INFO") && lines[0].contains("serves no display list"));
    assert!(lines[1].contains("INFO") && lines[1].contains("works again"));
}

//! The Orange's read-only root and its relay.env (shading#45): the short rw window a pairing or a
//! transport switch needs, and the env-file edit that keeps every other line byte for byte.
//!
//! The root is read-only on every handheld (camera-box `ro-root.sh`): BlueZ writes the bond's long
//! term key ONLY at the pairing moment, and the transport lives in `/etc/bkshading/relay.env`, so
//! both changes must land inside a `remount,rw` .. `remount,ro` window. The window never leaves the
//! root writable silently: the mode is read back after each remount and a root that stays rw is an
//! ERROR line and an error to the caller.

use std::path::Path;
use std::time::Duration;

/// The root filesystem's mount mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootMode {
    Ro,
    Rw,
}

/// The root's mode read + remount. The real one is [`SystemRoot`]; tests use a fake (no root).
pub trait RootFs: Send + Sync {
    /// The root's current mode; `Err` when it cannot be read or is neither `ro` nor `rw`.
    fn mode(&self) -> Result<RootMode, String>;
    /// `mount -o remount,<mode> /`.
    fn remount(&self, mode: RootMode) -> Result<(), String>;
}

/// The mode from `findmnt -no OPTIONS /` (`ro,relatime,...`): the first option. Pure.
pub fn mode_from_options(options: &str) -> Option<RootMode> {
    match options.trim().split(',').next()? {
        "ro" => Some(RootMode::Ro),
        "rw" => Some(RootMode::Rw),
        _ => None,
    }
}

/// The mode of `/` from `/proc/mounts`: the LAST line mounted on `/` (an overmount wins). Pure.
pub fn mode_from_proc_mounts(mounts: &str) -> Option<RootMode> {
    mounts
        .lines()
        .rev()
        .find_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (f.len() >= 4 && f[1] == "/").then(|| f[3])
        })
        .and_then(mode_from_options)
}

/// The box's own root, through `findmnt` / `/proc/mounts` and `mount`. The relay runs as root.
pub struct SystemRoot;

impl RootFs for SystemRoot {
    fn mode(&self) -> Result<RootMode, String> {
        let findmnt = std::process::Command::new("findmnt")
            .args(["-no", "OPTIONS", "/"])
            .output();
        if let Ok(out) = &findmnt {
            if out.status.success() {
                if let Some(m) = mode_from_options(&String::from_utf8_lossy(&out.stdout)) {
                    return Ok(m);
                }
            }
        }
        let mounts = std::fs::read_to_string("/proc/mounts").map_err(|e| {
            format!("cannot read the root's mode: findmnt {findmnt:?}, /proc/mounts {e}")
        })?;
        mode_from_proc_mounts(&mounts)
            .ok_or_else(|| "cannot read the root's mode: no ro/rw for / in /proc/mounts".into())
    }

    fn remount(&self, mode: RootMode) -> Result<(), String> {
        let opt = match mode {
            RootMode::Ro => "remount,ro",
            RootMode::Rw => "remount,rw",
        };
        let out = std::process::Command::new("mount")
            .args(["-o", opt, "/"])
            .output()
            .map_err(|e| format!("mount -o {opt} /: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "mount -o {opt} / exited {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }
}

/// Why a rw window failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowError {
    /// The root could not be read or made writable; the work did not run.
    NotWritable(String),
    /// The work ran, but the root is still writable afterwards.
    LeftRw(String),
}

impl std::fmt::Display for WindowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WindowError::NotWritable(e) => write!(f, "the root could not be made writable: {e}"),
            WindowError::LeftRw(e) => write!(f, "the root stayed writable: {e}"),
        }
    }
}

/// How often and how far apart the window tries to make the root read-only again: bluetoothd (or
/// the env write) may still hold a file open for writing for a moment (`mount: / is busy`).
const RO_ATTEMPTS: u32 = 5;
const RO_RETRY: Duration = Duration::from_millis(1000);

/// Runs `work` with the root writable. A read-only root is remounted rw (read back), `work` runs,
/// then the root is remounted ro and read back, retried while busy. A root that is already rw (a
/// board before its read-only reboot) is left alone. The work's result comes back with the
/// window's own outcome: `Err(NotWritable)` = the work never ran (`None`).
pub fn with_rw_root<T>(
    fs: &dyn RootFs,
    why: &str,
    retry: Duration,
    work: impl FnOnce() -> T,
) -> (Option<T>, Result<(), WindowError>) {
    let before = match fs.mode() {
        Ok(m) => m,
        Err(e) => {
            tracing::error!(why, error = %e, "cannot read the root's mode: nothing changed");
            return (None, Err(WindowError::NotWritable(e)));
        }
    };
    if before == RootMode::Rw {
        tracing::info!(
            why,
            "root is rw already (a board before its read-only reboot): no remount"
        );
        return (Some(work()), Ok(()));
    }
    if let Err(e) = fs.remount(RootMode::Rw) {
        tracing::error!(why, error = %e, "cannot remount the root rw: nothing changed");
        return (None, Err(WindowError::NotWritable(e)));
    }
    match fs.mode() {
        Ok(RootMode::Rw) => {}
        other => {
            let e = format!("after remount,rw the root reads {other:?}");
            tracing::error!(why, error = %e, "root not writable: nothing changed");
            // Whatever it is, try to leave it ro.
            let _ = fs.remount(RootMode::Ro);
            return (None, Err(WindowError::NotWritable(e)));
        }
    }
    tracing::info!(
        why,
        "root: ro -> remount rw for the change, back to ro after"
    );
    // A panicking change still closes the window: the root goes back to ro first, then the panic
    // continues.
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
    let out = match out {
        Ok(v) => v,
        Err(p) => {
            tracing::error!(
                why,
                "the change panicked inside the rw window: closing it first"
            );
            let closed = close_ro(fs, why, retry);
            tracing::error!(why, closed = ?closed, "rw window closed after a panic");
            std::panic::resume_unwind(p);
        }
    };
    match close_ro(fs, why, retry) {
        Ok(()) => (Some(out), Ok(())),
        Err(e) => (Some(out), Err(e)),
    }
}

/// `remount,ro` until the root reads ro, [`RO_ATTEMPTS`] times `retry` apart.
fn close_ro(fs: &dyn RootFs, why: &str, retry: Duration) -> Result<(), WindowError> {
    let mut last = String::new();
    for attempt in 1..=RO_ATTEMPTS {
        let res = fs.remount(RootMode::Ro);
        match (res, fs.mode()) {
            (_, Ok(RootMode::Ro)) => {
                tracing::info!(why, attempt, "root back to ro");
                return Ok(());
            }
            (r, m) => {
                last = format!("remount,ro {r:?}, root reads {m:?}");
                tracing::warn!(why, attempt, detail = %last, "root not back to ro yet; retrying");
            }
        }
        if attempt < RO_ATTEMPTS {
            std::thread::sleep(retry);
        }
    }
    tracing::error!(
        why,
        detail = %last,
        "THE ROOT IS STILL READ-WRITE after the change: a power cut can now corrupt the SD card; \
         `mount -o remount,ro /` on the box"
    );
    Err(WindowError::LeftRw(last))
}

/// The default retry pause of [`with_rw_root`].
pub fn ro_retry() -> Duration {
    RO_RETRY
}

/// `relay.env` with `BKSHADING_TRANSPORT=<transport>` and, when given,
/// `BKSHADING_BLE_ADDRESS=<address>`: each replaces its first line (a later duplicate is dropped)
/// or is appended. Every other line stays byte for byte, the file's trailing newline too. Pure.
pub fn env_with_transport(text: &str, transport: &str, address: Option<&str>) -> String {
    let mut want: Vec<(&str, String)> = vec![("BKSHADING_TRANSPORT", transport.to_string())];
    if let Some(a) = address {
        want.push(("BKSHADING_BLE_ADDRESS", a.to_string()));
    }
    let mut done = vec![false; want.len()];
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        let key = line.split('=').next().unwrap_or("").trim();
        match want.iter().position(|(k, _)| *k == key) {
            Some(i) if !done[i] => {
                done[i] = true;
                out.push_str(&format!("{}={}", want[i].0, want[i].1));
                if line.ends_with('\n') {
                    out.push('\n');
                }
            }
            Some(_) => {}
            None => out.push_str(line),
        }
    }
    for (i, (k, v)) in want.iter().enumerate() {
        if !done[i] {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&format!("{k}={v}\n"));
        }
    }
    out
}

/// The value of `key` in a relay.env text (`KEY=value`, the first line), trimmed. Pure.
pub fn env_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == key).then(|| v.trim().to_string())
    })
}

/// Writes `text` to `path` through a temp file in the same directory + rename, so a power cut
/// leaves the old or the new file, never half of one. The old file's mode is kept.
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.bkshading-tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("env")
    ));
    std::fs::write(&tmp, text)?;
    if let Ok(meta) = std::fs::metadata(path) {
        std::fs::set_permissions(&tmp, meta.permissions())?;
    }
    let f = std::fs::File::open(&tmp)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)?;
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_root_mode_is_the_first_mount_option_45() {
        assert_eq!(
            mode_from_options("ro,relatime,errors=remount-ro\n"),
            Some(RootMode::Ro)
        );
        assert_eq!(mode_from_options("rw,noatime"), Some(RootMode::Rw));
        assert_eq!(mode_from_options("relatime,ro"), None);
        assert_eq!(mode_from_options(""), None);
    }

    #[test]
    fn proc_mounts_takes_the_last_mount_on_root_45() {
        let m = "sysfs /sys sysfs rw 0 0\n/dev/mmcblk0p1 / ext4 rw,relatime 0 0\n\
                 tmpfs /var/log tmpfs rw 0 0\n/dev/mmcblk0p1 / ext4 ro,relatime 0 0\n";
        assert_eq!(mode_from_proc_mounts(m), Some(RootMode::Ro));
        assert_eq!(mode_from_proc_mounts("tmpfs /tmp tmpfs rw 0 0\n"), None);
    }

    #[test]
    fn the_env_edit_keeps_every_other_line_byte_for_byte_45() {
        let env =
            "# camera-box\nBKSHADING_REGISTER_URL=http://strih.lan:8770/api/relays/register\n";
        assert_eq!(
            env_with_transport(env, "ble", Some("B4:E3:F9:4B:12:08")),
            format!("{env}BKSHADING_TRANSPORT=ble\nBKSHADING_BLE_ADDRESS=B4:E3:F9:4B:12:08\n")
        );
        // Replaced in place (its position kept), a duplicate dropped, no address = kept as is.
        let set = "A=1\nBKSHADING_TRANSPORT=ble\nBKSHADING_BLE_ADDRESS=AA:BB:CC:DD:EE:FF\nB=2\nBKSHADING_TRANSPORT=ble\n";
        assert_eq!(
            env_with_transport(set, "rest", None),
            "A=1\nBKSHADING_TRANSPORT=rest\nBKSHADING_BLE_ADDRESS=AA:BB:CC:DD:EE:FF\nB=2\n"
        );
        // No trailing newline: the appended line starts on its own line.
        assert_eq!(
            env_with_transport("A=1", "rest", None),
            "A=1\nBKSHADING_TRANSPORT=rest\n"
        );
        assert_eq!(
            env_with_transport("", "rest", None),
            "BKSHADING_TRANSPORT=rest\n"
        );
        // A key that only starts like ours is another key.
        assert_eq!(
            env_with_transport("BKSHADING_TRANSPORT_X=1\n", "ble", None),
            "BKSHADING_TRANSPORT_X=1\nBKSHADING_TRANSPORT=ble\n"
        );
        assert_eq!(
            env_value(set, "BKSHADING_BLE_ADDRESS").as_deref(),
            Some("AA:BB:CC:DD:EE:FF")
        );
        assert_eq!(env_value(set, "NOPE"), None);
    }

    #[test]
    fn the_atomic_write_replaces_the_file_and_keeps_its_mode_45() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("bkshading-rootfs-45-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("relay.env");
        std::fs::write(&p, "old\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o640)).unwrap();
        write_atomic(&p, "new\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "new\n");
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(
            std::fs::read_dir(&d).unwrap().count(),
            1,
            "no temp file left"
        );
        std::fs::remove_dir_all(&d).unwrap();
    }
}

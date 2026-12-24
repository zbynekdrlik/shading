//! What our own library for network video tells (shading#112, a child of `ndi_source`).

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use libloading::Library;

type Tell = unsafe extern "C" fn(*mut c_void, c_int, *const c_char);
/// nstack's `nstack_log`: it calls the given function with everything that happens, first with its
/// version. The closed library has no such function.
type NstackLog = unsafe extern "C" fn(Option<Tell>, *mut c_void);

/// Says which file is in use and asks nstack to tell what happens.
pub(super) fn tell_us(library: &Library, path: &Path) {
    tracing::info!(file = %path.display(), "library of the previews");
    // SAFETY: the type is that of nstack's function, and `told` can be called on every thread.
    unsafe {
        if let Ok(nstack_log) = library.get::<NstackLog>(b"nstack_log") {
            nstack_log(Some(told), std::ptr::null_mut());
        }
    }
}

/// `wrong` is 0 when all is as it should be.
unsafe extern "C" fn told(_: *mut c_void, wrong: c_int, what: *const c_char) {
    static TOLD: LazyLock<Mutex<Told>> = LazyLock::new(Default::default);
    // SAFETY: nstack gives a text that ends with a zero and lives through the call.
    let what = unsafe { CStr::from_ptr(what) }.to_string_lossy();
    let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
    let news = told.is_news(wrong != 0, &what, Instant::now());
    drop(told);
    match (news, wrong) {
        (false, _) => tracing::debug!("nstack: {what}"),
        (true, 0) => tracing::info!("nstack: {what}"),
        (true, _) => tracing::warn!("nstack: {what}"),
    }
}

/// A receiver lives for one picture (shading#44), so nstack tells the same of each camera three
/// times a second. The same text is told once in this time.
const FINE_AGAIN: Duration = Duration::from_secs(3600);
const WRONG_AGAIN: Duration = Duration::from_secs(60);
/// Most texts with a time or an address in them never come again.
const KEPT: usize = 500;

/// When each text was told last.
#[derive(Default)]
struct Told(HashMap<String, Instant>);

impl Told {
    fn is_news(&mut self, wrong: bool, what: &str, now: Instant) -> bool {
        let again = if wrong { WRONG_AGAIN } else { FINE_AGAIN };
        if self.0.get(what).is_some_and(|at| now - *at < again) {
            return false;
        }
        if self.0.len() >= KEPT {
            self.0.clear();
        }
        self.0.insert(what.to_owned(), now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_text_is_told_once_in_its_time() {
        let mut told = Told::default();
        let start = Instant::now();
        let mut at =
            |s, wrong, what: &str| told.is_news(wrong, what, start + Duration::from_secs(s));
        assert!(at(0, false, "CAM2: connected"));
        assert!(!at(1, false, "CAM2: connected"));
        assert!(at(1, false, "CAM5: connected"), "another camera is news");
        assert!(!at(3599, false, "CAM2: connected"));
        assert!(at(3600, false, "CAM2: connected"));

        assert!(at(0, true, "CAM2: late"));
        assert!(!at(59, true, "CAM2: late"));
        assert!(
            at(60, true, "CAM2: late"),
            "a fault that lasts is told again"
        );
    }

    #[test]
    fn texts_that_never_come_again_do_not_fill_the_memory() {
        let mut told = Told::default();
        let now = Instant::now();
        for n in 0..5 * KEPT {
            assert!(told.is_news(true, &format!("{n} ms late"), now));
            assert!(told.0.len() <= KEPT);
        }
    }
}

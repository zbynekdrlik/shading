//! Real NDI preview receiver (feature `ndi`, OFF by default).
//!
//! A MINIMAL `libloading` receiver that mirrors the appliance's verified `src/ndi.rs` recv
//! path — dynamic load of `libndi.so`, `find` the source by name, `recv_create_v3` at
//! **bandwidth LOWEST** (the NDI low-quality preview stream the owner specified), then
//! `recv_capture_v3` per frame. Since shading#44 in SNAPSHOT mode: camera-box's senders serve no
//! proxy, so LOWEST is the full stream; a receiver is created once per preview tick
//! ([`crate::preview::snapshot`]) from the source found once, takes one kept frame and is
//! destroyed (v0.2.37; v0.2.36's `NDIlib_recv_connect(recv, NULL)` did not stop the sender).
//! The FFI declarations are copied from `src/ndi.rs` (the
//! recv subset) so they match a live-verified layout rather than being reinvented; the pixel
//! math is delegated to the pure, unit-tested [`crate::preview::convert`] functions.
//!
//! This path is UNVERIFIED against a live cambox NDI source in this lane (there is no way to
//! exercise it on CI). It is gated OFF so the default build/CI uses the stub; end-to-end
//! verification + full FourCC coverage of the real low-bandwidth stream are the remaining
//! live rig-verify half (issue 1157).
//!
//! LIFECYCLE (issue 808, reconnect-safe): the loaded runtime is PROCESS-SHARED and load-once
//! ([`SharedRuntime`] keep-alive static below). The SDK's initialize/destroy pair is
//! application-lifetime and the destroy is process-GLOBAL — with a per-source runtime, one
//! camera's routine reconnect (the worker drops its source before every backoff) would tear
//! the SDK down under every other live receiver. Only the RECEIVER handle is per-source.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use libloading::Library;

use crate::preview::convert::{bgra_to_rgb, rgba_to_rgb, uyvy_to_rgb};
use crate::preview::frame::RawFrame;
use crate::preview::ndi_paths::{current_ndi_os, ndi_search_candidates};
use crate::preview::shared_runtime::SharedRuntime;
use crate::preview::snapshot::{stagger_phase, MinuteStats, SnapStep, SnapshotGate};
use crate::preview::source::PreviewSource;

// --- FFI layout (recv subset, copied verbatim from the appliance src/ndi.rs) --------------

#[allow(dead_code)] // FFI layout: some fields exist only for correct C struct size / are read by the SDK
#[repr(C)]
struct NDIlibFindCreateT {
    show_local_sources: bool,
    p_groups: *const c_char,
    p_extra_ips: *const c_char,
}

#[allow(dead_code)] // FFI layout: some fields exist only for correct C struct size / are read by the SDK
#[repr(C)]
#[derive(Clone, Copy)]
struct NDIlibSourceT {
    p_ndi_name: *const c_char,
    p_url_address: *const c_char,
}

#[allow(dead_code)] // FFI layout: some fields exist only for correct C struct size / are read by the SDK
#[repr(C)]
struct NDIlibRecvCreateV3T {
    source_to_connect_to: NDIlibSourceT,
    color_format: c_int,
    bandwidth: c_int,
    allow_video_fields: bool,
    p_ndi_recv_name: *const c_char,
}

#[allow(dead_code)] // FFI layout: some fields exist only for correct C struct size / are read by the SDK
#[repr(C)]
struct NDIlibVideoFrameV2RecvT {
    xres: c_int,
    yres: c_int,
    fourcc: u32,
    frame_rate_n: c_int,
    frame_rate_d: c_int,
    picture_aspect_ratio: f32,
    frame_format_type: c_int,
    timecode: i64,
    p_data: *mut u8,
    line_stride_in_bytes: c_int,
    p_metadata: *const c_char,
    timestamp: i64,
}

type FnInitialize = unsafe extern "C" fn() -> bool;
type FnDestroy = unsafe extern "C" fn();
type FnFindCreateV2 = unsafe extern "C" fn(*const NDIlibFindCreateT) -> *mut c_void;
type FnFindDestroy = unsafe extern "C" fn(*mut c_void);
type FnFindWaitForSources = unsafe extern "C" fn(*mut c_void, u32) -> bool;
type FnFindGetCurrentSources = unsafe extern "C" fn(*mut c_void, *mut u32) -> *const NDIlibSourceT;
type FnRecvCreateV3 = unsafe extern "C" fn(*const NDIlibRecvCreateV3T) -> *mut c_void;
type FnRecvDestroy = unsafe extern "C" fn(*mut c_void);
type FnRecvCaptureV3 = unsafe extern "C" fn(
    *mut c_void,
    *mut NDIlibVideoFrameV2RecvT,
    *mut c_void,
    *mut c_void,
    u32,
) -> c_int;
type FnRecvFreeVideoV2 = unsafe extern "C" fn(*mut c_void, *const NDIlibVideoFrameV2RecvT);

const FRAME_TYPE_NONE: c_int = 0;
const FRAME_TYPE_VIDEO: c_int = 1;
const FRAME_TYPE_ERROR: c_int = 4;

/// What one `NDIlib_recv_capture_v3` return means to the preview loop (shading#3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureOutcome {
    /// A video frame (`NDIlib_frame_type_video`).
    Video,
    /// The timeout passed with no frame (`NDIlib_frame_type_none`).
    Timeout,
    /// The connection was lost (`NDIlib_frame_type_error`). It returns at once, so the source
    /// must be rebuilt: retrying it in place spins a core.
    Lost,
    /// Any other event (audio, metadata, status change): returns at once, no frame.
    Other(i32),
}

/// What the source does with one capture return (shading#3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureStep {
    /// A usable video frame the worker keeps: copy, convert, then free.
    Build,
    /// A video frame the worker drops, or one it cannot use: free it untouched.
    Free,
    /// No frame (timeout or an event): nothing to free.
    Nothing,
    /// The connection was lost: nothing to free.
    Lost,
}

/// Decide the [`CaptureStep`] for a raw frame type. `usable` says whether a video frame can be
/// built (supported FourCC, pixel data present). `keep` is asked only for a usable video frame,
/// so a timeout, an event or an unusable frame never spends a decimation slot.
pub fn capture_step(frame_type: i32, usable: bool, keep: &mut dyn FnMut() -> bool) -> CaptureStep {
    match capture_outcome(frame_type) {
        CaptureOutcome::Video if usable && keep() => CaptureStep::Build,
        CaptureOutcome::Video => CaptureStep::Free,
        CaptureOutcome::Timeout | CaptureOutcome::Other(_) => CaptureStep::Nothing,
        CaptureOutcome::Lost => CaptureStep::Lost,
    }
}

/// What a capture that brought no frame means for the lost-link window (shading#3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NothingAction {
    /// A plain timeout: keep waiting.
    Quiet,
    /// An event (status change, metadata): log at debug, keep waiting.
    Event,
    /// An open lost-link window ran out with no video: rebuild the receiver.
    Rebuild,
}

/// Decide a no-frame return. Any of them, timeout or event, can end a window that ran out:
/// after a lost link the SDK may send only timeouts, or only status changes. Pure.
pub fn after_nothing(lost: &LostLink, frame_type: i32, now_ms: u64) -> NothingAction {
    if lost.on_quiet(now_ms) {
        NothingAction::Rebuild
    } else if frame_type == FRAME_TYPE_NONE {
        NothingAction::Quiet
    } else {
        NothingAction::Event
    }
}

/// Carry out a [`CaptureStep`]: `build` reads the SDK frame, `free` hands it back to the SDK.
/// Every video frame is freed exactly once, after `build` read it; no other step frees. The
/// FFI calls are the two closures, so this order is tested without libndi.
pub fn finish_capture<T>(
    step: CaptureStep,
    build: impl FnOnce() -> T,
    free: impl FnOnce(),
) -> Option<T> {
    match step {
        CaptureStep::Build => {
            let out = build();
            free();
            Some(out)
        }
        CaptureStep::Free => {
            free();
            None
        }
        CaptureStep::Nothing | CaptureStep::Lost => None,
    }
}

/// Bytes per pixel of a FourCC the preview converts, or `None` for one it cannot.
pub fn preview_bpp(fourcc: u32) -> Option<usize> {
    match fourcc {
        FOURCC_UYVY => Some(2),
        FOURCC_BGRA | FOURCC_BGRX | FOURCC_RGBA | FOURCC_RGBX => Some(4),
        _ => None,
    }
}

/// Can a video frame be built into a valid preview frame? Returns its bytes per pixel, or
/// `None` for null data, a zero size, a stride shorter than a row, an unknown FourCC, or an
/// odd-width UYVY (two pixels per four bytes). A frame that fails here is freed untouched and
/// never spends a decimation slot (shading#3). Pure.
pub fn frame_usable(
    has_data: bool,
    width: usize,
    height: usize,
    stride: usize,
    fourcc: u32,
) -> Option<usize> {
    let bpp = preview_bpp(fourcc)?;
    let fits = has_data && width > 0 && height > 0 && stride >= width * bpp;
    let packs = fourcc != FOURCC_UYVY || width.is_multiple_of(2);
    (fits && packs).then_some(bpp)
}

/// How long a link may report lost with no video frame before the receiver is rebuilt. The SDK
/// answers a dropped link with an error, then timeouts while it reconnects; a window in time
/// (not a count of errors in a row) still ends in a rebuild when it never comes back.
pub const LOST_REBUILD_AFTER_MS: u64 = 3000;
/// The wait after a lost-link error, so a dead link never spins.
pub const LOST_RETRY_WAIT: Duration = Duration::from_millis(200);

/// What a lost-link error means within its window (shading#3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LostStep {
    /// The first error of a window: worth a warning.
    Opened,
    /// A later error within the window: wait quietly.
    Waiting,
    /// No video for [`LOST_REBUILD_AFTER_MS`]: rebuild the receiver.
    Rebuild,
}

/// The lost-link window of one receiver (shading#3). Pure: the caller passes the time.
#[derive(Debug, Default, Clone)]
pub struct LostLink {
    since_ms: Option<u64>,
}

impl LostLink {
    /// A lost-link error at `now_ms`: opens the window, waits in it, or ends it in a rebuild.
    pub fn on_lost(&mut self, now_ms: u64) -> LostStep {
        match self.since_ms {
            None => {
                self.since_ms = Some(now_ms);
                LostStep::Opened
            }
            Some(since) if now_ms.saturating_sub(since) >= LOST_REBUILD_AFTER_MS => {
                LostStep::Rebuild
            }
            Some(_) => LostStep::Waiting,
        }
    }

    /// A timeout (no frame) at `now_ms`. True = a lost-link window is open and has had no video
    /// for [`LOST_REBUILD_AFTER_MS`]: rebuild. The SDK may report one error and then only
    /// timeouts, so the window must also end here, not only on the next error.
    pub fn on_quiet(&self, now_ms: u64) -> bool {
        self.since_ms
            .is_some_and(|since| now_ms.saturating_sub(since) >= LOST_REBUILD_AFTER_MS)
    }

    /// A video frame arrived: the link is back, close the window.
    pub fn on_video(&mut self) {
        self.since_ms = None;
    }
}

/// Map a raw NDI frame type to its [`CaptureOutcome`]. Pure.
pub fn capture_outcome(frame_type: i32) -> CaptureOutcome {
    match frame_type {
        FRAME_TYPE_VIDEO => CaptureOutcome::Video,
        FRAME_TYPE_NONE => CaptureOutcome::Timeout,
        FRAME_TYPE_ERROR => CaptureOutcome::Lost,
        other => CaptureOutcome::Other(other),
    }
}
// The colour format asked of the SDK, per vendor/distroav/lib/ndi/Processing.NDI.Recv.h
// (NDIlib_recv_color_format_BGRX_BGRA = 0, UYVY_BGRA = 1). shading#34: UYVY_BGRA, so the SDK
// hands over its native 4:2:2 and skips converting all 60 frames a second to BGRX (live strih-pp:
// 4.5 % vs 5.9-6.5 % of a core per receiver); `convert::uyvy_to_rgb` converts only the kept
// frames, video-range BT.709 like the SDK. A source with alpha still arrives BGRA (FourCC
// dispatch on capture).
const COLOR_FORMAT_UYVY_BGRA: c_int = 1;
const REQUESTED_COLOR_FORMAT: c_int = COLOR_FORMAT_UYVY_BGRA;
// The NDI low-quality preview stream (`NDIlib_recv_bandwidth_lowest`). src/ndi.rs uses 100
// (HIGHEST) for the full display; a shading preview only needs LOWEST.
const BANDWIDTH_LOWEST: c_int = 0;

const FOURCC_UYVY: u32 = u32::from_le_bytes(*b"UYVY");
const FOURCC_BGRA: u32 = u32::from_le_bytes(*b"BGRA");
const FOURCC_BGRX: u32 = u32::from_le_bytes(*b"BGRX");
const FOURCC_RGBA: u32 = u32::from_le_bytes(*b"RGBA");
const FOURCC_RGBX: u32 = u32::from_le_bytes(*b"RGBX");

// --- Loaded library -----------------------------------------------------------------------

struct NdiLib {
    _library: Library,
    destroy: FnDestroy,
    find_create_v2: FnFindCreateV2,
    find_destroy: FnFindDestroy,
    find_wait_for_sources: FnFindWaitForSources,
    find_get_current_sources: FnFindGetCurrentSources,
    recv_create_v3: FnRecvCreateV3,
    recv_destroy: FnRecvDestroy,
    recv_capture_v3: FnRecvCaptureV3,
    recv_free_video_v2: FnRecvFreeVideoV2,
}

// SAFETY: the NDI SDK is documented as safe for concurrent use across threads.
unsafe impl Send for NdiLib {}
unsafe impl Sync for NdiLib {}

/// The ONE process-wide NDI runtime slot (issue 808 reconnect-safe lifecycle): loaded +
/// initialized on the first connect, shared by every preview source, kept alive for the
/// process lifetime. The SDK destroy is process-GLOBAL, so a mid-flight release (e.g. one
/// camera's reconnect while others stream) must be structurally impossible.
static SHARED_NDI: SharedRuntime<NdiLib> = SharedRuntime::new();

impl NdiLib {
    /// The process-shared runtime: the first call loads (dlopen + SDK initialize), later
    /// calls return the SAME handle; a failed load is not cached, so the worker's backoff
    /// retry loads again.
    fn shared() -> Result<Arc<Self>> {
        SHARED_NDI.acquire(|| Self::load_uncached().map(Arc::new))
    }

    /// Load + initialize a FRESH runtime. Callers go through [`NdiLib::shared`] — a fresh
    /// per-source runtime is exactly the reconnect-destroy hazard the shared slot exists
    /// to prevent.
    fn load_uncached() -> Result<Self> {
        // Cross-platform ordered candidate library paths (env dirs, then per-OS well-known dirs,
        // then bare names for the dynamic-linker fallback). The DECISION lives in the pure,
        // CI-unit-tested `ndi_paths` module (issue 1157): the bkshading service ships to the
        // strih PC (Windows), where the runtime is Processing.NDI.Lib.x64.dll — never a `.so`.
        let candidates = ndi_search_candidates(current_ndi_os(), |k| std::env::var(k).ok());
        for path in &candidates {
            // A dir-joined candidate is only worth a load attempt if the file exists; a bare-name
            // candidate (empty parent) is handed straight to the loader (LD_LIBRARY_PATH /
            // Windows PATH / dyld search).
            let is_bare = path.parent().is_none_or(|p| p.as_os_str().is_empty());
            if is_bare || path.exists() {
                if let Ok(lib) = unsafe { Library::new(path) } {
                    return Self::init(lib);
                }
            }
        }
        anyhow::bail!(
            "NDI runtime not found (install the NDI SDK / NDI Tools, or set NDI_RUNTIME_DIR_V6); \
             tried {} candidate paths",
            candidates.len()
        )
    }

    fn init(lib: Library) -> Result<Self> {
        unsafe {
            let initialize = *lib
                .get::<FnInitialize>(b"NDIlib_initialize")
                .context("symbol NDIlib_initialize")?;
            let destroy = *lib
                .get::<FnDestroy>(b"NDIlib_destroy")
                .context("NDIlib_destroy")?;
            let find_create_v2 = *lib
                .get::<FnFindCreateV2>(b"NDIlib_find_create_v2")
                .context("NDIlib_find_create_v2")?;
            let find_destroy = *lib
                .get::<FnFindDestroy>(b"NDIlib_find_destroy")
                .context("NDIlib_find_destroy")?;
            let find_wait_for_sources = *lib
                .get::<FnFindWaitForSources>(b"NDIlib_find_wait_for_sources")
                .context("NDIlib_find_wait_for_sources")?;
            let find_get_current_sources = *lib
                .get::<FnFindGetCurrentSources>(b"NDIlib_find_get_current_sources")
                .context("NDIlib_find_get_current_sources")?;
            let recv_create_v3 = *lib
                .get::<FnRecvCreateV3>(b"NDIlib_recv_create_v3")
                .context("NDIlib_recv_create_v3")?;
            let recv_destroy = *lib
                .get::<FnRecvDestroy>(b"NDIlib_recv_destroy")
                .context("NDIlib_recv_destroy")?;
            let recv_capture_v3 = *lib
                .get::<FnRecvCaptureV3>(b"NDIlib_recv_capture_v3")
                .context("NDIlib_recv_capture_v3")?;
            let recv_free_video_v2 = *lib
                .get::<FnRecvFreeVideoV2>(b"NDIlib_recv_free_video_v2")
                .context("NDIlib_recv_free_video_v2")?;

            // fn pointers are Copy and now live in their own bindings (each `?` temporary
            // borrow of `lib` ended at its statement), so `lib` moves into `_library` with no
            // outstanding borrow (E0505).
            if !initialize() {
                anyhow::bail!("NDIlib_initialize returned false");
            }
            Ok(Self {
                _library: lib,
                destroy,
                find_create_v2,
                find_destroy,
                find_wait_for_sources,
                find_get_current_sources,
                recv_create_v3,
                recv_destroy,
                recv_capture_v3,
                recv_free_video_v2,
            })
        }
    }
}

impl Drop for NdiLib {
    // With the keep-alive SHARED_NDI slot holding an Arc for the process lifetime, this
    // never fires mid-flight (the SDK destroy is application-exit territory); it stays
    // correct for any future non-cached use.
    fn drop(&mut self) {
        unsafe { (self.destroy)() }
    }
}

// --- The preview source -------------------------------------------------------------------

/// A low-bandwidth NDI receiver presented as a [`PreviewSource`], in snapshot mode (shading#44):
/// a receiver exists only from a preview tick until it brought one kept frame.
pub struct NdiPreviewSource {
    lib: Arc<NdiLib>,
    /// The live receiver, null between snapshot ticks.
    receiver: *mut c_void,
    /// The found source's name and URL, owned (the finder that held them is gone), for the
    /// receiver created at every tick.
    source_name: CString,
    source_url: Option<CString>,
    recv_name: CString,
    gate: SnapshotGate,
    /// Name, lost-link window and its clock (shading#3).
    state: RecvState,
}

/// Unusable frame shapes already warned about, per source, for the life of the process: a
/// 60 fps feed of bad frames, reconnecting or not, warns once per shape (shading#3).
static WARNED_UNUSABLE: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::LazyLock::new(Default::default);

/// The [`WARNED_UNUSABLE`] key of one source's unusable frame shape.
fn unusable_key(
    name: &str,
    fourcc: u32,
    width: usize,
    height: usize,
    stride: usize,
    has_data: bool,
) -> String {
    format!("{name}|{fourcc}|{width}x{height}|{stride}|{has_data}")
}

/// True the first time this source sends this unusable frame shape.
fn first_unusable(key: String) -> bool {
    // A poisoned lock only means another preview thread panicked mid-insert; the set is still
    // a valid set, so keep using it.
    let mut seen = WARNED_UNUSABLE.lock().unwrap_or_else(|e| e.into_inner());
    seen.insert(key)
}

/// The clock every source's ticks run on, so their phases ([`stagger_phase`]) are relative to
/// one another (shading#44).
static PROCESS_EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);
/// Each NDI source name's stagger slot, in first-build order: a camera keeps its phase across
/// rebuilds, so the first cameras stay spread ([`stagger_phase`]).
static STAGGER_SLOTS: LazyLock<std::sync::Mutex<std::collections::HashMap<String, u64>>> =
    LazyLock::new(Default::default);

/// The stagger slot of `source_name`: its index in first-build order.
fn stagger_slot(source_name: &str) -> u64 {
    // A poisoned lock only means another preview thread panicked mid-insert; the map is valid.
    let mut slots = STAGGER_SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    let next = slots.len() as u64;
    *slots.entry(source_name.to_string()).or_insert(next)
}

// SAFETY: the receiver handle is only touched from the single worker thread that owns it, and
// the NDI SDK is thread-safe; `NdiLib` is `Send`/`Sync`.
unsafe impl Send for NdiPreviewSource {}

impl NdiPreviewSource {
    /// Find `source_name` (substring match, e.g. `"CAM1 (usb)"`) and connect a LOWEST-bandwidth
    /// receiver. Bounded find (~5 s) so a missing source becomes an error the worker retries.
    pub fn connect(source_name: &str, fps: f64, snapshot: bool) -> Result<Self> {
        // Process-shared runtime (never a fresh per-connect load — see the module doc).
        let lib = NdiLib::shared()?;

        let find_create = NDIlibFindCreateT {
            show_local_sources: true,
            p_groups: ptr::null(),
            p_extra_ips: ptr::null(),
        };
        let finder = unsafe { (lib.find_create_v2)(&find_create) };
        if finder.is_null() {
            anyhow::bail!("NDIlib_find_create_v2 returned null");
        }

        let start = std::time::Instant::now();
        let mut found: Option<NDIlibSourceT> = None;
        while start.elapsed() < Duration::from_secs(5) {
            unsafe { (lib.find_wait_for_sources)(finder, 1000) };
            let mut n: u32 = 0;
            let sources = unsafe { (lib.find_get_current_sources)(finder, &mut n) };
            if !sources.is_null() {
                for i in 0..n {
                    let src = unsafe { *sources.add(i as usize) };
                    if src.p_ndi_name.is_null() {
                        continue;
                    }
                    let name = unsafe { CStr::from_ptr(src.p_ndi_name) }.to_string_lossy();
                    if name.contains(source_name) {
                        found = Some(src);
                        break;
                    }
                }
            }
            if found.is_some() {
                break;
            }
        }

        let Some(source) = found else {
            unsafe { (lib.find_destroy)(finder) };
            anyhow::bail!("NDI source '{source_name}' not found within 5s");
        };

        // Owned copies for the reconnects at every snapshot tick (shading#44).
        let owned =
            |p: *const c_char| (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_owned());
        let source_name_c = owned(source.p_ndi_name).context("NDI source without a name")?;
        let source_url = owned(source.p_url_address);
        let recv_name = CString::new("bkshading-preview").context("recv name")?;
        // The descriptor is owned now; the receivers are created per tick (or once, continuous).
        unsafe { (lib.find_destroy)(finder) };

        let gate = if snapshot {
            let period = SnapshotGate::new(fps, 0).period_ms();
            let phase = stagger_phase(stagger_slot(source_name), period);
            SnapshotGate::new(fps, phase)
        } else {
            SnapshotGate::continuous()
        };
        if snapshot {
            tracing::info!(
                source = %source_name, fps, period_ms = gate.period_ms(), phase_ms = gate.phase_ms(),
                "NDI preview source found, snapshot mode: a receiver is created per tick for one frame, then destroyed"
            );
        } else {
            tracing::info!(source = %source_name, "NDI preview source found, continuous receiver ([preview] snapshot = false)");
        }
        Ok(Self {
            lib,
            receiver: ptr::null_mut(),
            source_name: source_name_c,
            source_url,
            recv_name,
            gate,
            state: RecvState::new(
                source_name,
                Box::new(|| PROCESS_EPOCH.elapsed().as_millis() as u64),
            ),
        })
    }
}

impl PreviewSource for NdiPreviewSource {
    fn name(&self) -> &str {
        &self.state.name
    }

    fn next_frame(
        &mut self,
        timeout: Duration,
        keep: &mut dyn FnMut() -> bool,
    ) -> Result<Option<RawFrame>> {
        let timeout_ms = timeout.as_millis().min(u32::MAX as u128) as u32;
        let source = NDIlibSourceT {
            p_ndi_name: self.source_name.as_ptr(),
            p_url_address: self.source_url.as_ref().map_or(ptr::null(), |u| u.as_ptr()),
        };
        let mut sdk = SdkRecv {
            lib: &self.lib,
            receiver: &mut self.receiver,
            source,
            recv_name: self.recv_name.as_ptr(),
        };
        snapshot_frame(&mut sdk, &mut self.state, &mut self.gate, timeout_ms, keep)
    }
}

/// The SDK calls the capture glue makes (shading#3). [`SdkRecv`] wraps libndi; the tests drive
/// [`capture_frame`] with a fake, so the order of copy and free is checked without libndi.
trait NdiRecv {
    /// `NDIlib_recv_capture_v3` for video only (audio and metadata pointers null).
    fn capture(&mut self, vf: &mut NDIlibVideoFrameV2RecvT, timeout_ms: u32) -> c_int;
    /// `NDIlib_recv_free_video_v2`.
    fn free(&mut self, vf: &NDIlibVideoFrameV2RecvT);
    /// The pause after a lost-link error, or until the next snapshot tick.
    fn wait(&mut self, d: Duration);
    /// `NDIlib_recv_create_v3` for the found source (shading#44: at every snapshot tick, once
    /// for the continuous receiver). An error when the SDK returns null.
    fn open(&mut self) -> Result<()>;
    /// `NDIlib_recv_destroy` of the live receiver, if any: the sender stops sending to it.
    fn close(&mut self);
}

struct SdkRecv<'a> {
    lib: &'a NdiLib,
    /// The owning [`NdiPreviewSource`]'s handle, null while no receiver exists.
    receiver: &'a mut *mut c_void,
    /// Points into the owning [`NdiPreviewSource`]'s strings, valid for this borrow.
    source: NDIlibSourceT,
    recv_name: *const c_char,
}

impl NdiRecv for SdkRecv<'_> {
    fn capture(&mut self, vf: &mut NDIlibVideoFrameV2RecvT, timeout_ms: u32) -> c_int {
        if self.receiver.is_null() {
            // Never reached: the gate captures only after a successful `open`. A null instance
            // must not reach the SDK.
            return FRAME_TYPE_NONE;
        }
        unsafe {
            (self.lib.recv_capture_v3)(
                *self.receiver,
                vf,
                ptr::null_mut(),
                ptr::null_mut(),
                timeout_ms,
            )
        }
    }

    fn free(&mut self, vf: &NDIlibVideoFrameV2RecvT) {
        unsafe { (self.lib.recv_free_video_v2)(*self.receiver, vf) }
    }

    fn wait(&mut self, d: Duration) {
        std::thread::sleep(d);
    }

    fn open(&mut self) -> Result<()> {
        if !self.receiver.is_null() {
            return Ok(());
        }
        let create = NDIlibRecvCreateV3T {
            source_to_connect_to: self.source,
            color_format: REQUESTED_COLOR_FORMAT,
            bandwidth: BANDWIDTH_LOWEST,
            allow_video_fields: false,
            p_ndi_recv_name: self.recv_name,
        };
        let receiver = unsafe { (self.lib.recv_create_v3)(&create) };
        if receiver.is_null() {
            anyhow::bail!("NDIlib_recv_create_v3 returned null");
        }
        *self.receiver = receiver;
        Ok(())
    }

    fn close(&mut self) {
        let receiver = std::mem::replace(self.receiver, ptr::null_mut());
        if !receiver.is_null() {
            unsafe { (self.lib.recv_destroy)(receiver) }
        }
    }
}

/// Per-receiver capture state: its name, the lost-link window and the clock that times it.
struct RecvState {
    name: String,
    lost: LostLink,
    /// Monotonic milliseconds since the receiver opened (injected for tests).
    clock: Box<dyn FnMut() -> u64 + Send>,
    /// The first snapshot of this source after a tick's create was logged at info (the live
    /// create latency).
    snapshot_logged: bool,
    /// Receivers created and frames kept, reported once a minute (shading#44).
    minute: MinuteStats,
}

impl RecvState {
    fn new(name: &str, clock: Box<dyn FnMut() -> u64 + Send>) -> Self {
        Self {
            name: name.to_string(),
            lost: LostLink::default(),
            clock,
            snapshot_logged: false,
            minute: MinuteStats::default(),
        }
    }
}

/// One capture: ask the SDK, decide with [`capture_step`] / [`after_nothing`], and carry it out
/// with [`finish_capture`] (copy before free, one free per video frame) (shading#3).
fn capture_frame(
    recv: &mut dyn NdiRecv,
    st: &mut RecvState,
    timeout_ms: u32,
    keep: &mut dyn FnMut() -> bool,
) -> Result<Option<RawFrame>> {
    let mut vf: NDIlibVideoFrameV2RecvT = unsafe { std::mem::zeroed() };
    let frame_type = recv.capture(&mut vf, timeout_ms);
    let width = vf.xres.max(0) as usize;
    let height = vf.yres.max(0) as usize;
    let stride = vf.line_stride_in_bytes.max(0) as usize;
    let fourcc = vf.fourcc;
    let has_data = !vf.p_data.is_null();
    let bpp = frame_usable(has_data, width, height, stride, fourcc);
    if frame_type == FRAME_TYPE_VIDEO {
        st.lost.on_video();
        if bpp.is_none() {
            let key = unusable_key(&st.name, fourcc, width, height, stride, has_data);
            if first_unusable(key) {
                tracing::warn!(
                    source = %st.name, fourcc, width, height, stride, has_data,
                    "NDI preview frame unusable (unknown FourCC, odd-width UYVY, no data or short stride); skipping"
                );
            }
        }
    }

    let step = capture_step(frame_type, bpp.is_some(), keep);
    match step {
        CaptureStep::Lost => {
            let now_ms = (st.clock)();
            match st.lost.on_lost(now_ms) {
                LostStep::Rebuild => anyhow::bail!(
                    "NDI connection to '{}' lost for {LOST_REBUILD_AFTER_MS} ms",
                    st.name
                ),
                // debug: if it does not come back, the rebuild error reaches the worker's
                // warning gate, which warns once per streak, not once per reconnect.
                LostStep::Opened => tracing::debug!(
                    source = %st.name,
                    "NDI connection lost; waiting up to {LOST_REBUILD_AFTER_MS} ms for it to come back"
                ),
                LostStep::Waiting => {
                    tracing::debug!(source = %st.name, "NDI connection still lost")
                }
            }
            recv.wait(LOST_RETRY_WAIT);
            return Ok(None);
        }
        CaptureStep::Nothing => {
            let now_ms = (st.clock)();
            match after_nothing(&st.lost, frame_type, now_ms) {
                NothingAction::Rebuild => anyhow::bail!(
                    "NDI connection to '{}' lost for {LOST_REBUILD_AFTER_MS} ms",
                    st.name
                ),
                NothingAction::Event => {
                    tracing::debug!(source = %st.name, frame_type, "NDI non-video frame")
                }
                NothingAction::Quiet => {}
            }
            return Ok(None);
        }
        CaptureStep::Build | CaptureStep::Free => {}
    }

    // Build happens only for a usable frame, so bpp is Some there; no panic path between the
    // copy and the free.
    let bpp = bpp.unwrap_or(1);
    let rgb = finish_capture(
        step,
        || {
            // At most ONE copy: the converters read the SDK buffer straight when the rows are
            // tight, and a padded buffer is packed once.
            let data = unsafe { std::slice::from_raw_parts(vf.p_data, stride * height) };
            let row_bytes = width * bpp;
            let tight = if stride == row_bytes {
                std::borrow::Cow::Borrowed(data)
            } else {
                std::borrow::Cow::Owned(tight_rows(data, stride, row_bytes, height))
            };
            match fourcc {
                FOURCC_UYVY => uyvy_to_rgb(&tight, width, height),
                FOURCC_BGRA | FOURCC_BGRX => bgra_to_rgb(&tight, width, height),
                _ => rgba_to_rgb(&tight, width, height),
            }
        },
        || recv.free(&vf),
    );
    Ok(rgb.map(|rgb| RawFrame::new(width as u32, height as u32, rgb)))
}

/// One snapshot-mode capture (shading#44): the gate says whether to wait for the next tick,
/// create the receiver, or capture; a kept frame destroys the receiver (snapshot mode only).
fn snapshot_frame(
    recv: &mut dyn NdiRecv,
    st: &mut RecvState,
    gate: &mut SnapshotGate,
    timeout_ms: u32,
    keep: &mut dyn FnMut() -> bool,
) -> Result<Option<RawFrame>> {
    let now_ms = (st.clock)();
    if gate.enabled() {
        if let Some((created, kept)) = st.minute.tick(now_ms) {
            tracing::info!(
                source = %st.name, receivers_created = created, frames_kept = kept,
                period_ms = gate.period_ms(),
                "NDI preview snapshot minute: one receiver per kept frame, none alive between ticks"
            );
        }
    }
    match gate.next(now_ms, u64::from(timeout_ms)) {
        SnapStep::Wait(ms) => {
            // Back to the worker after it: it checks its viewer between calls (shading#19).
            recv.wait(Duration::from_millis(ms));
            return Ok(None);
        }
        SnapStep::Connect => {
            if let Err(e) = recv.open() {
                gate.closed();
                return Err(e.context(format!("NDI preview receiver for '{}'", st.name)));
            }
            st.minute.created();
        }
        SnapStep::Capture => {}
    }
    // Snapshot mode: the tick grid is the cadence. keep() is still asked (the worker stamps the
    // frame's arrival) but its answer is ignored: the worker's decimator measures from ARRIVAL,
    // so a tick whose receiver answered a few ms faster than the last one's reads "not due" and
    // would keep this receiver (and the full stream) alive for another frame.
    let snapshot = gate.enabled();
    let mut tick_keep = || {
        let due = keep();
        snapshot || due
    };
    let got = match capture_frame(recv, st, timeout_ms, &mut tick_keep) {
        Ok(got) => got,
        Err(e) => {
            recv.close();
            gate.closed();
            return Err(e);
        }
    };
    let now_ms = (st.clock)();
    if got.is_none() {
        // A receiver that brings no video: rebuild (a fresh find), never wait forever.
        if gate.enabled() && gate.stalled(now_ms, LOST_REBUILD_AFTER_MS) {
            recv.close();
            gate.closed();
            anyhow::bail!(
                "NDI preview snapshot: no video from '{}' {LOST_REBUILD_AFTER_MS} ms after creating the receiver",
                st.name
            );
        }
        return Ok(None);
    }
    let reconnect = gate.reconnected();
    if let Some(ms) = gate.kept(now_ms) {
        // Frees the SDK frame first (capture_frame did), then ends the receiver: the sender
        // stops sending to it until the next tick.
        recv.close();
        st.minute.kept();
        // The first snapshot of a later tick at INFO: the live check of the cadence (the very
        // first frame also paid the source's find).
        if reconnect && !std::mem::replace(&mut st.snapshot_logged, true) {
            tracing::info!(source = %st.name, connect_to_frame_ms = ms, period_ms = gate.period_ms(), "first NDI preview snapshot after a reconnect (receiver created at the tick)");
        } else {
            tracing::debug!(source = %st.name, connect_to_frame_ms = ms, "NDI preview snapshot");
        }
    }
    Ok(got)
}

impl Drop for NdiPreviewSource {
    fn drop(&mut self) {
        if !self.receiver.is_null() {
            unsafe { (self.lib.recv_destroy)(self.receiver) }
        }
    }
}

/// Copy `height` rows of `row_bytes` each out of a `stride`-padded buffer into a tight buffer.
fn tight_rows(data: &[u8], stride: usize, row_bytes: usize, height: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(row_bytes * height);
    for row in 0..height {
        let start = row * stride;
        let end = start + row_bytes;
        if end <= data.len() {
            out.extend_from_slice(&data[start..end]);
        }
    }
    out
}

#[cfg(test)]
#[path = "ndi_source_tests.rs"]
mod tests;

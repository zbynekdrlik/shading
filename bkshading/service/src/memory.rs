//! How the program gives memory back (shading#114).

/// A block from this size on is its own mapping, which goes back to the system when it is freed.
/// The pictures of the switcher (16.6 MB) are above it, what is made and freed all the time is below.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const OWN_MAPPING: std::ffi::c_int = 1 << 20;

/// To call first in `main`. By itself glibc raises this size to that of the biggest block that was
/// freed, up to 32 MB. The next pictures then lie in the heaps of the threads, which keep them: with
/// 24 threads that were hundreds of MB.
pub fn give_back_big_blocks() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: sets a number in the allocator, under its own lock.
    if unsafe { libc::mallopt(libc::M_MMAP_THRESHOLD, OWN_MAPPING) } == 0 {
        tracing::warn!("memory: the allocator refused the size for blocks of their own");
    }
}

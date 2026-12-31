//! Lowering a background thread's scheduling priority, so work that only
//! fills a cache yields the cores to playback and the interface.
//!
//! On Linux a thread has its own nice value; on Windows its own priority.
//! Other systems keep the default: there `setpriority` would renice the
//! whole process.
#![expect(unsafe_code, reason = "the scheduler calls are FFI")]

#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST,
};

/// The nice value of a background thread on Linux: the lowest priority
/// short of the idle class, so the thread still runs on any free core.
#[cfg(target_os = "linux")]
const NICE: libc::c_int = 19;

/// Give the calling thread the lowest priority short of idle; a failure
/// is logged and otherwise ignored.
pub fn lower_current() {
    if let Err(error) = lower() {
        log::warn!("could not lower the thread's priority: {error}");
    }
}

#[cfg(target_os = "linux")]
fn lower() -> std::io::Result<()> {
    // SAFETY: gettid has no preconditions.
    let tid = unsafe { libc::gettid() };
    let who = libc::id_t::try_from(tid).map_err(std::io::Error::other)?;
    // SAFETY: setpriority only reads its arguments; on Linux PRIO_PROCESS
    // with a thread id changes that thread alone.
    if unsafe { libc::setpriority(libc::PRIO_PROCESS, who, NICE) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(windows)]
fn lower() -> std::io::Result<()> {
    // SAFETY: GetCurrentThread returns a pseudo handle that needs no
    // closing, valid for the calling thread.
    if unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) } == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
#[allow(
    clippy::unnecessary_wraps,
    reason = "the same shape as the others; not built on Linux, so not checked"
)]
const fn lower() -> std::io::Result<()> {
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_lowered_thread_runs_at_the_lowest_nice_value() {
        let nice = std::thread::spawn(|| {
            lower_current();
            // SAFETY: as in `lower`.
            let tid = libc::id_t::try_from(unsafe { libc::gettid() }).unwrap();
            // SAFETY: getpriority only reads its arguments.
            unsafe { libc::getpriority(libc::PRIO_PROCESS, tid) }
        })
        .join()
        .unwrap();
        assert_eq!(nice, NICE);
    }
}

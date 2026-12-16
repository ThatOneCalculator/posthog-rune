//! Trigger a real abort in the disposable test child only.

#[cfg(not(windows))]
pub use std::process::abort;

#[cfg(windows)]
pub fn abort() -> ! {
    // Rust's Windows process::abort uses fast-fail, which bypasses both
    // SEH and SIGABRT. Exercise the CRT signal handler registered by the
    // crash monitor instead.
    // SAFETY: C abort takes no arguments and terminates this child process.
    unsafe { libc::abort() }
}

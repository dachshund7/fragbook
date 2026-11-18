//! Threads that do background work at a lowered scheduling priority

use std::{
    io,
    thread::{self, JoinHandle},
};

/// Spawns a thread named `name` that runs `work` at a lowered priority, so that the UI, and other
/// programs such as TF2, get the CPU first.
///
/// The thread is created for this, since an unprivileged thread on Linux can lower its priority
/// but usually not raise it again (`RLIMIT_NICE` defaults to 0): a pooled thread would keep it for
/// whatever runs on it later.
pub fn spawn_background<T: Send + 'static>(
    name: String,
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<JoinHandle<T>> {
    thread::Builder::new().name(name).spawn(move || {
        lower_priority();
        work()
    })
}

fn lower_priority() {
    #[cfg(target_os = "linux")]
    {
        // Linux keeps a nice value per thread, and `who` 0 is the calling thread. On macOS and the
        // BSDs the same call would renice the whole process.
        //
        // SAFETY: `setpriority` takes only integers and touches no memory of ours.
        let result = unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 10) };

        if result != 0 {
            // For example when the app already runs at a nice value above 10
            log::debug!(
                "Could not lower the thread's priority: {}",
                io::Error::last_os_error()
            );
        }
    }

    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };

        // SAFETY: `GetCurrentThread` returns a pseudo handle for the calling thread, which is
        // always valid and needs no closing.
        let succeeded =
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };

        if succeeded == 0 {
            log::debug!(
                "Could not lower the thread's priority: {}",
                io::Error::last_os_error()
            );
        }
    }
}

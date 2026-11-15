//! Worker-thread priority for background extraction ("后台解压"): the
//! extraction runs at a below-normal priority so the interactive
//! workload keeps the CPU. The setting is the thread's — it ends when
//! the guard drops (i.e. when the job's closure returns).
//!
/// Windows-only today (D16); other platforms get an inert guard.

/// Runs the current thread at below-normal priority until dropped.
pub struct BackgroundGuard {
    /// Set when the OS call failed; the guard then restores nothing.
    #[cfg(target_os = "windows")]
    applied: bool,
    #[cfg(not(target_os = "windows"))]
    _private: (),
}

#[cfg(target_os = "windows")]
mod win {
    // Minimal raw bindings: the `windows` crate is not a workspace
    // dependency, and the two calls needed here are stable constants.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetCurrentThread() -> *mut std::ffi::c_void;
        pub fn SetThreadPriority(thread: *mut std::ffi::c_void, priority: i32) -> i32;
    }

    pub const THREAD_MODE_BACKGROUND_BEGIN: i32 = 0x0001_0000;
    pub const THREAD_MODE_BACKGROUND_END: i32 = 0x0002_0000;
}

impl BackgroundGuard {
    /// Lowers the current thread's priority. The caller holds the guard
    /// for the duration of the background work.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Default for BackgroundGuard {
    fn default() -> Self {
        #[cfg(target_os = "windows")]
        {
            let applied = unsafe {
                win::SetThreadPriority(
                    win::GetCurrentThread(),
                    win::THREAD_MODE_BACKGROUND_BEGIN,
                ) != 0
            };
            Self { applied }
        }
        #[cfg(not(target_os = "windows"))]
        Self { _private: () }
    }
}

#[cfg(target_os = "windows")]
impl Drop for BackgroundGuard {
    fn drop(&mut self) {
        if self.applied {
            unsafe {
                win::SetThreadPriority(win::GetCurrentThread(), win::THREAD_MODE_BACKGROUND_END);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_creates_and_drops() {
        // The guard is inert on failure and restores on drop; running it
        // in a test must not poison the thread.
        let guard = BackgroundGuard::new();
        drop(guard);
    }
}

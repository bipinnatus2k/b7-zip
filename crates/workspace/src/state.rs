//! Session-level window policy. The windowing mode is a startup snapshot
//! (CONTEXT.md 窗口模式): the binary reads `settings` once during init,
//! installs the policy here, and the open flow ([`crate::open`]) consults it
//! from then on. Changing the setting mid-session never affects the running
//! session — it takes effect on the next launch.

use gpui::{App, Global, WindowOptions};

use crate::keys::general::WindowingMode;

/// The process-wide windowing decisions, installed before any window opens.
pub struct WindowingPolicy {
    /// Startup snapshot of `settings.windowing_mode`; decides where newly
    /// opened archives go (a tab in the main window vs. one document window
    /// per archive). Deliberately never re-read from settings mid-session.
    pub windowing_mode: WindowingMode,
    /// Builds the platform `WindowOptions` for new windows. Zed also passes
    /// the restored display id here once window-bounds persistence exists.
    pub build_window_options: fn(&mut App) -> WindowOptions,
}

impl Global for WindowingPolicy {}

impl WindowingPolicy {
    /// Installs the process-wide policy. Call once at startup, before any
    /// window is opened.
    pub fn set_global(policy: Self, cx: &mut App) {
        cx.set_global(policy);
    }

    /// The process-wide policy; panics if it was never installed.
    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }
}

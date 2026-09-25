//! Shared application state handed to every workspace operation — the Zed
//! [`AppState`](https://github.com/zed-industries/zed) shape installed as a
//! global before any window opens and read everywhere else through
//! [`AppState::global`].
//!
//! Zed's struct additionally carries `fs`, `languages`, `client`,
//! `user_store`, `node_runtime`, and `session`; those join as their owning
//! subsystems come up (the archive document layer and session persistence
//! are the upcoming contributors).

use std::sync::Arc;

use gpui::{App, Entity, Global, WindowOptions};

use crate::workspace_store::WorkspaceStore;

pub struct AppState {
    /// Registry of every live workspace container across all windows.
    pub workspace_store: Entity<WorkspaceStore>,
    /// Builds the platform `WindowOptions` for new windows. Zed also passes
    /// the restored display id here once window bounds persistence exists.
    pub build_window_options: fn(&mut App) -> WindowOptions,
}

struct GlobalAppState(Arc<AppState>);

impl Global for GlobalAppState {}

impl AppState {
    /// The process-wide state; panics if it was never installed.
    pub fn global(cx: &mut App) -> Arc<AppState> {
        cx.global::<GlobalAppState>().0.clone()
    }

    /// The process-wide state, if it is installed.
    pub fn try_global(cx: &App) -> Option<Arc<AppState>> {
        cx.try_global::<GlobalAppState>()
            .map(|state| state.0.clone())
    }

    /// Installs the process-wide state. Call once at startup, before any
    /// window is opened.
    pub fn set_global(state: AppState, cx: &mut App) {
        cx.set_global(GlobalAppState(Arc::new(state)));
    }
}

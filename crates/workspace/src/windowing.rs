//! Window-level helpers over the container store: enumerating and
//! activating the windows that host workspace containers.
//!
//! These are the ports of Zed's `workspace_windows_for_location`
//! (`workspace.rs:10811`) and `activate_any_workspace_window`
//! (`workspace.rs:10787`). Zed enumerates `cx.windows()` and downcasts to
//! its root view; our windows are rooted at the `gpui-kit` `Root` shell, so
//! enumeration goes through [`AppState`]'s [`WorkspaceStore`] instead —
//! which is exactly the registry Zed keeps alongside that downcast.

use gpui::{AnyWindowHandle, App, AsyncApp, Window};

use crate::multi_workspace::MultiWorkspace;
use crate::state::AppState;

/// Every window that hosts a workspace container, in unspecified order.
pub fn workspace_windows(cx: &App) -> Vec<AnyWindowHandle> {
    AppState::try_global(cx)
        .map(|state| {
            state
                .workspace_store
                .read(cx)
                .containers_with_windows()
                .map(|(window, _)| window)
                .collect()
        })
        .unwrap_or_default()
}

/// The workspace container hosting `window`, if there is one.
pub fn workspace_for_window(
    window: &AnyWindowHandle,
    cx: &App,
) -> Option<gpui::Entity<MultiWorkspace>> {
    let state = AppState::try_global(cx)?;
    state
        .workspace_store
        .read(cx)
        .containers_with_windows()
        .find(|(row_window, _)| row_window == window)
        .and_then(|(_, container)| container.upgrade())
}

/// Brings a window that hosts a workspace container to the front: the active
/// window if it is one, otherwise the first container window found. Returns
/// the activated window. (Port of `activate_any_workspace_window`.)
pub fn activate_any_workspace_window(cx: &mut App) -> Option<AnyWindowHandle> {
    let active = cx
        .active_window()
        .filter(|window| workspace_for_window(window, cx).is_some());

    let window = active.or_else(|| {
        let state = AppState::try_global(cx)?;
        state
            .workspace_store
            .read(cx)
            .containers_with_windows()
            .map(|(window, _)| window)
            .next()
    })?;

    window
        .update(cx, |_, window: &mut Window, _: &mut App| {
            window.activate_window()
        })
        .ok()?;
    Some(window)
}

/// The async flavor used by startup/restore paths (Zed's signature shape).
pub fn activate_any_workspace_window_async(cx: &mut AsyncApp) -> Option<AnyWindowHandle> {
    cx.update(activate_any_workspace_window)
}

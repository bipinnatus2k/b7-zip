//! Startup window restoration. The Zed-shaped entry point stays; the
//! persistence-backed restore (`WorkspaceDb`/KVP, `restore_on_startup`)
//! lands with the session-persistence task. For now: when no window is open
//! (fresh launch, or the dock re-open gesture), open a fresh Home window.

use std::sync::Arc;

use gpui::AsyncApp;

use workspace::{self, placeholder, AppState};

pub(crate) async fn restore_or_create_workspace(
    app_state: Arc<AppState>,
    cx: &mut AsyncApp,
) -> anyhow::Result<()> {
    let needs_window = cx.update(|cx| cx.windows().is_empty());
    if needs_window {
        let task = cx.update(|cx| {
            workspace::open_new(
                Default::default(),
                app_state,
                cx,
                |workspace, window, cx| placeholder::add_home(workspace, window, cx),
            )
        });
        task.await?;
    }
    Ok(())
}

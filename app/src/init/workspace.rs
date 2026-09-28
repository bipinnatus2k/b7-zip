//! Startup window restoration. The persistence-backed restore (`WorkspaceDb`/
//! KVP, `restore_on_startup`) lands with the session-persistence task. For
//! now: when no window is open (fresh launch, or the dock re-open gesture),
//! open the startup shell for the snapshotted windowing mode — the main
//! window (welcome tab) in single-window mode, an empty document window in
//! multi-window mode (it shows the welcome content and takes the first
//! opened archive, CONTEXT.md 空态).

use gpui::AsyncApp;

use workspace;

pub(crate) async fn restore_or_create_workspace(cx: &mut AsyncApp) -> anyhow::Result<()> {
    let needs_window = cx.update(|cx| cx.windows().is_empty());
    if needs_window {
        cx.update(|cx| workspace::open_startup_window(cx))?;
    }
    Ok(())
}

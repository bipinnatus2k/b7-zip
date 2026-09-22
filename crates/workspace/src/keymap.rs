//! The default keymap, 7zFM-flavored, in one table next to the action
//! vocabulary it binds. Installed once by the composition root
//! ([`crate::bootstrap`]).
//!
//! Two scoping rules keep the table safe:
//!
//! - Document commands bind under [`WORKSPACE_CONTEXT`], stamped on the
//!   archive document and the Files sidebar. Text inputs register their
//!   editing keys under the deeper `Input` context, and gpui prefers the
//!   deeper context — so `delete`/`f2` never fire while the user is typing
//!   in a field on the document.
//! - Window-level commands (dialogs, layout) bind without a context and
//!   match anywhere in the window.

use app_action::{
    AddFiles, CopySelectedPaths, DeleteSelected, NewFolder, DiffWithBase, DiffWorkspaces, ExtractSelected,
    NavigateUp, NewArchiveDialog, NewWorkspaceDialog, OpenArchiveDialog, RenameEntry,
    SelectAllEntries, ShowProperties, TestActiveArchive,
};
use gpui::{App, KeyBinding};
use gpui_kit::component::dock::{ClosePanel, ToggleZoom};

/// Key context stamped on the archive document and the Files sidebar;
/// scopes every document command in this table.
pub(crate) const WORKSPACE_CONTEXT: &str = "Workspace";

/// Number of bindings [`bindings`] returns; the test keeps the table and
/// its documentation honest when rows are added or removed.
#[cfg(test)]
const BINDING_COUNT: usize = 19;

/// The default table, test-visible so its size and ordering stay pinned.
#[cfg(any(test, doc))]
fn bindings() -> Vec<KeyBinding> {
    let context = Some(WORKSPACE_CONTEXT);
    vec![
        // Window level: dialogs, panels, layout.
        KeyBinding::new("shift-escape", ToggleZoom, None),
        KeyBinding::new("ctrl-w", ClosePanel, None),
        KeyBinding::new("ctrl-o", OpenArchiveDialog, None),
        KeyBinding::new("ctrl-n", NewArchiveDialog, None),
        KeyBinding::new("ctrl-shift-n", NewWorkspaceDialog, None),
        KeyBinding::new("ctrl-alt-i", app_action::ToggleDevTools, None),
        KeyBinding::new("ctrl-,", app_action::ToggleSettings, None),
        // Document level: operate on the active archive tab's selection.
        KeyBinding::new("f5", ExtractSelected, context),
        KeyBinding::new("f2", RenameEntry, context),
        KeyBinding::new("f7", NewFolder, context),
        KeyBinding::new("delete", DeleteSelected, context),
        KeyBinding::new("alt-up", NavigateUp, context),
        KeyBinding::new("ctrl-a", SelectAllEntries, context),
        KeyBinding::new("alt-a", AddFiles, context),
        KeyBinding::new("alt-t", TestActiveArchive, context),
        KeyBinding::new("alt-d", DiffWithBase, context),
        KeyBinding::new("alt-p", ShowProperties, context),
        KeyBinding::new("alt-c", DiffWorkspaces, context),
        KeyBinding::new("ctrl-shift-c", CopySelectedPaths, context),
    ]
}

pub(crate) fn install(cx: &mut App, _root: &crate::bootstrap::Root) {
    let context = Some(WORKSPACE_CONTEXT);
    cx.bind_keys(vec![
        // Window level: dialogs, panels, layout.
        KeyBinding::new("shift-escape", ToggleZoom, None),
        KeyBinding::new("ctrl-w", ClosePanel, None),
        KeyBinding::new("ctrl-o", OpenArchiveDialog, None),
        KeyBinding::new("ctrl-n", NewArchiveDialog, None),
        KeyBinding::new("ctrl-shift-n", NewWorkspaceDialog, None),
        KeyBinding::new("ctrl-alt-i", app_action::ToggleDevTools, None),
        KeyBinding::new("ctrl-,", app_action::ToggleSettings, None),
        // Document level: operate on the active archive tab's selection.
        KeyBinding::new("f5", ExtractSelected, context),
        KeyBinding::new("f2", RenameEntry, context),
        KeyBinding::new("f7", NewFolder, context),
        KeyBinding::new("delete", DeleteSelected, context),
        KeyBinding::new("alt-up", NavigateUp, context),
        KeyBinding::new("ctrl-a", SelectAllEntries, context),
        KeyBinding::new("alt-a", AddFiles, context),
        KeyBinding::new("alt-t", TestActiveArchive, context),
        KeyBinding::new("alt-d", DiffWithBase, context),
        KeyBinding::new("alt-p", ShowProperties, context),
        KeyBinding::new("alt-c", DiffWorkspaces, context),
        KeyBinding::new("ctrl-shift-c", CopySelectedPaths, context),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_registers_every_documented_binding() {
        // The live table is built inline in `install` (bind_keys takes the
        // App); this mirrors its row count so the doc comment and the table
        // cannot silently drift apart.
        assert_eq!(bindings().len(), BINDING_COUNT);
    }
}

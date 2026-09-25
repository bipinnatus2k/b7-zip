//! Workspace-container actions: window- and tab-management commands that
//! live above the per-workspace pane/dock actions of `gpui-workspace`.
//!
//! The namespace matches Zed's so the vocabulary reads the same; the action
//! names are distinct from `gpui-workspace`'s own (`ToggleLeftDock`, …).

use gpui::actions;

actions!(
    workspace,
    [
        /// Opens a new window with a fresh Home workspace.
        NewWindow,
        /// Closes the active workspace tab (no-op while it is the pinned
        /// Home or the window's only workspace).
        CloseWorkspace,
        /// Switches to the next workspace tab in this window.
        ActivateNextWorkspace,
        /// Switches to the previous workspace tab in this window.
        ActivatePreviousWorkspace,
        /// Moves the active workspace tab out into its own window.
        MoveWorkspaceToNewWindow,
    ]
);

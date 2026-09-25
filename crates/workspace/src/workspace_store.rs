//! Registry of the workspace containers alive across all windows — Zed's
//! `WorkspaceStore` (its `workspace.rs:1364` struct and `:10064` impl) with
//! the collaboration request handlers stripped and the row type adapted: Zed
//! keys windows by their inner `Workspace`, we key them by the hosting
//! [`MultiWorkspace`] container because the platform window's root view stays
//! the `gpui-kit` `Root` shell (dialogs, notifications), so window handles
//! cannot be downcast to the container.
//!
//! The store is the only enumeration path over open containers: window
//! lookup, "activate any window", and the open-flow's existing-workspace
//! search all read it.

use std::collections::HashSet;
use gpui::{AnyWindowHandle, App, Context, WeakEntity};
use gpui_workspace::Workspace;

use crate::multi_workspace::MultiWorkspace;

/// One row per open container: the platform window it lives in plus the
/// container entity itself.
type StoreRow = (AnyWindowHandle, WeakEntity<MultiWorkspace>);

pub struct WorkspaceStore {
    workspaces: HashSet<StoreRow>,
}

impl WorkspaceStore {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        // Rows are removed by `MultiWorkspace`, both eagerly (detach) and on
        // its own release (`cx.on_release`), so no release sweep lives here.
        Self {
            workspaces: HashSet::default(),
        }
    }

    /// Registers a container under its hosting window. Multi-workspaces
    /// self-register in [`MultiWorkspace::new`].
    pub fn insert(&mut self, window: AnyWindowHandle, container: WeakEntity<MultiWorkspace>) {
        self.workspaces.insert((window, container));
    }

    /// Drops every row for `window`, plus any row whose container died.
    pub fn remove_window(&mut self, window: &AnyWindowHandle) {
        self.workspaces.retain(|(row_window, container)| {
            row_window != window && container.upgrade().is_some()
        });
    }

    /// Drops every row pointing at `workspace`, plus any row whose container
    /// died.
    pub fn remove_workspace(&mut self, workspace: &WeakEntity<MultiWorkspace>) {
        self.workspaces.retain(|(_, container)| {
            container != workspace && container.upgrade().is_some()
        });
    }

    /// Every live container, in unspecified order.
    pub fn containers(&self) -> impl Iterator<Item = &WeakEntity<MultiWorkspace>> {
        self.workspaces.iter().map(|(_, container)| container)
    }

    /// Every live container with its hosting window, in unspecified order.
    /// Mirrors Zed's `WorkspaceStore::workspaces_with_windows`.
    pub fn containers_with_windows(
        &self,
    ) -> impl Iterator<Item = (AnyWindowHandle, WeakEntity<MultiWorkspace>)> + '_ {
        self.workspaces
            .iter()
            .map(|(window, container)| (*window, container.clone()))
    }

    /// Every live workspace across every window, in unspecified order.
    /// Mirrors Zed's `WorkspaceStore::workspaces`.
    pub fn workspaces(&self, cx: &App) -> Vec<gpui::Entity<Workspace>> {
        self.containers()
            .filter_map(|container| container.upgrade())
            .flat_map(|container| container.read(cx).workspaces().cloned().collect::<Vec<_>>())
            .collect()
    }
}

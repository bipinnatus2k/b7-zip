//! The single registry of archive-workspace tabs. One map — dock panel id
//! → workspace handle + container group key — serves every reader:
//!
//! - the tab bar asks whether a panel is dirty before closing it,
//! - the shell resolves the active center tab back to its entity,
//! - the cross-workspace compare picker enumerates open archives,
//! - the framework-agnostic [`Core`](multi_workspace_core::Core) reads
//!   group keys through `WorkspaceAdapter`, which has no `App` access and
//!   therefore shares this map by clone (it is main-thread-only, so the
//!   `RefCell` is as safe here as the entities it mirrors).
//!
//! Registration happens once per tab through
//! [`register_workspace`](crate::globals::register_workspace) and removal
//! once through `unregister_workspace`; nothing else may keep parallel
//! bookkeeping.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{App, Global, WeakEntity};

use crate::document::ArchiveWorkspace;

/// One registered tab: its entity and the group key the container core
/// groups by ("" for the retained home tab, the lowercased canonical path
/// for archive tabs, a unique key for workspace-mode documents).
#[derive(Clone)]
pub(crate) struct WorkspaceEntry {
    pub(crate) workspace: WeakEntity<ArchiveWorkspace>,
    pub(crate) group_key: String,
}

/// The global registry. Clone shares the same backing map.
#[derive(Default, Clone)]
pub struct WorkspaceRegistry {
    entries: Rc<RefCell<HashMap<u64, WorkspaceEntry>>>,
}

impl Global for WorkspaceRegistry {}

impl WorkspaceRegistry {
    fn insert(&mut self, panel_id: u64, workspace: WeakEntity<ArchiveWorkspace>, group_key: String) {
        self.entries
            .borrow_mut()
            .insert(panel_id, WorkspaceEntry { workspace, group_key });
    }

    fn remove(&mut self, panel_id: u64) {
        self.entries.borrow_mut().remove(&panel_id);
    }

    /// The workspace behind a dock panel id, if it is an archive tab.
    pub fn get(&self, panel_id: u64) -> Option<WeakEntity<ArchiveWorkspace>> {
        self.entries.borrow().get(&panel_id).map(|e| e.workspace.clone())
    }

    fn group_key(&self, panel_id: u64) -> Option<String> {
        self.entries.borrow().get(&panel_id).map(|e| e.group_key.clone())
    }

    /// The tab whose group key equals `key`, if any — the duplicate-open
    /// check (an archive already open in some tab).
    fn find_by_group_key(&self, key: &str) -> Option<gpui::EntityId> {
        self.entries
            .borrow()
            .values()
            .find(|entry| entry.group_key == key)
            .map(|entry| entry.workspace.entity_id())
    }

    /// Handles for every registered tab, in registration order.
    fn all(&self) -> Vec<WeakEntity<ArchiveWorkspace>> {
        self.entries.borrow().values().map(|e| e.workspace.clone()).collect()
    }
}

/// Registers a workspace tab. Called exactly once per tab, at attach time.
pub(crate) fn register_workspace(
    cx: &mut App,
    panel_id: u64,
    workspace: WeakEntity<ArchiveWorkspace>,
    group_key: String,
) {
    cx.global_mut::<WorkspaceRegistry>()
        .insert(panel_id, workspace, group_key);
}

/// Forgets a tab whose panel the dock removed. Called exactly once per tab,
/// from `MultiWorkspace::prune`.
pub(crate) fn unregister_workspace(cx: &mut App, panel_id: u64) {
    cx.global_mut::<WorkspaceRegistry>().remove(panel_id);
}

/// The container adapter's view of the registry: the core asks for group
/// keys without an `App`, so the adapter shares the registry's map.
pub(crate) struct WorkspaceAdapter {
    registry: WorkspaceRegistry,
}

impl WorkspaceAdapter {
    pub(crate) fn new(registry: WorkspaceRegistry) -> Self {
        Self { registry }
    }
}

impl multi_workspace_core::Adapter for WorkspaceAdapter {
    type Workspace = gpui::EntityId;
    type Key = String;

    fn group_key(&self, workspace: &gpui::EntityId) -> String {
        self.registry
            .group_key(workspace.as_u64())
            .unwrap_or_default()
    }

    fn is_available(&self, _workspace: &gpui::EntityId) -> bool {
        true
    }
}

/// Lookups used by the shell and panels, re-exported through the global
/// for readers that hold only `&App`.
pub(crate) fn find_by_group_key(cx: &App, key: &str) -> Option<gpui::EntityId> {
    cx.try_global::<WorkspaceRegistry>()
        .and_then(|registry| registry.find_by_group_key(key))
}

pub(crate) fn all_workspaces(cx: &App) -> Vec<WeakEntity<ArchiveWorkspace>> {
    cx.try_global::<WorkspaceRegistry>()
        .map(|registry| registry.all())
        .unwrap_or_default()
}

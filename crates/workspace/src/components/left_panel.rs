//! The left dock's files panel: a mirror of the active archive document's
//! working tree — structure, empty folders, and a letter on every entry
//! with a pending change — with the tree's selections driving the
//! document's file table (a folder row opens into it, a file opened with
//! Enter or a double press shows its folder). Name-and-folder filter on
//! top, like the placeholder had.
//!
//! Data comes through the document's tree snapshot; the panel follows the
//! active tab the way the status summary does (active-item downcast) and
//! rides observers on both the document (transitions, edits) and the
//! explorer (row refreshes, which the document's poll never notifies it
//! for). No context menu yet — the file table owns the row menu.

use ely_core::data_display::Tone;
use ely_core::feedback::EmptyState;
use ely_core::forms::{SearchInput, TextInput};
use ely_core::lists::{Tree, TreeNode};
use ely_core::primitives::{IconName, IconTheme, icon_theme};
use ely_core::theme::ControlSize;
use gpui::{
    Action, AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement, Pixels, Render, SharedString, Styled, Subscription, WeakEntity, Window, div,
    px,
};
use vfs::DirtyState;
use workspace_core::panel::{DockPosition, Panel, PanelEvent};
use workspace_core::workspace::{Event as WorkspaceEvent, Workspace};

use archive_document::{ArchiveDocument, ArchiveTreeNode, ArchiveTreeSnapshot};

pub struct FilesPanel {
    focus_handle: FocusHandle,
    position: DockPosition,
    zoomed: bool,
    /// The workspace, re-read every render for the active pane's item; the
    /// workspace's own events (panes re-arranged, items opened, closed,
    /// activated) end in a repaint where the source re-resolves.
    workspace: WeakEntity<Workspace>,
    /// The active pane's archive document — the mirror's source; its
    /// identity is what the observers and the tree's per-document state
    /// hang off.
    tracked: Option<Entity<ArchiveDocument>>,
    tracked_document: Option<gpui::EntityId>,
    tracked_explorer: Option<gpui::EntityId>,
    _workspace_subscription: Subscription,
    _document_observer: Option<Subscription>,
    _explorer_observer: Option<Subscription>,
    /// The tree rows picked in the last on_select, given back to the tree
    /// so its highlight survives re-renders.
    picked: Vec<SharedString>,
    /// The last built snapshot, keyed by (document id, overlay revision)
    /// so a revision-quiet series of frames reuses one walk.
    cache: Option<(gpui::EntityId, u64, ArchiveTreeSnapshot)>,
}

impl FilesPanel {
    pub(crate) fn new(workspace: Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            position: DockPosition::Left,
            zoomed: false,
            workspace: workspace.downgrade(),
            tracked: None,
            tracked_document: None,
            tracked_explorer: None,
            _workspace_subscription: cx.subscribe(&workspace, FilesPanel::on_workspace_event),
            _document_observer: None,
            _explorer_observer: None,
            picked: vec![],
            cache: None,
        }
    }

    fn on_workspace_event(
        &mut self,
        _workspace: Entity<Workspace>,
        _event: &WorkspaceEvent,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
    }

    /// Re-resolves the tracked document and its observers. Cheap per
    /// frame: one downcast and a pair of entity-id comparisons until the
    /// active item actually changes.
    fn track_active(&mut self, cx: &mut Context<Self>) {
        let document = self.workspace.upgrade().and_then(|workspace| {
            workspace
                .read(cx)
                .active_pane()
                .read(cx)
                .active_item()
                .and_then(|item| item.to_any().downcast::<ArchiveDocument>().ok())
        });
        let document_id = document.as_ref().map(|document| document.entity_id());
        if self.tracked_document != document_id {
            self.tracked = document.clone();
            self.tracked_document = document_id;
            // A different document is a different tree: its pick state and
            // snapshot reset; the observer (which dies with the entity it
            // observed) re-attaches.
            self.picked = vec![];
            self.cache = None;
            self._document_observer = document
                .as_ref()
                .map(|document| cx.observe(document, |_, _, cx| cx.notify()));
            self.tracked_explorer = None;
            self._explorer_observer = None;
            cx.notify();
        }
        // The explorer swaps on an open retry; watch it so watcher-driven
        // refreshes — the document's poll routes those to the table only —
        // repaint the tree as well.
        let explorer = document
            .as_ref()
            .and_then(|document| document.read(cx).explorer().cloned());
        let explorer_id = explorer.as_ref().map(|explorer| explorer.entity_id());
        if self.tracked_explorer != explorer_id {
            self.tracked_explorer = explorer_id;
            self._explorer_observer = explorer
                .as_ref()
                .map(|explorer| cx.observe(explorer, |_, _, cx| cx.notify()));
            cx.notify();
        }
    }

    /// The snapshot for `document`, rebuilt only when its revision moved:
    /// the O(1) revision read guards the whole-walk rebuild per change.
    fn snapshot(
        &mut self,
        document: &Entity<ArchiveDocument>,
        cx: &App,
    ) -> Option<&ArchiveTreeSnapshot> {
        let revision = document.read(cx).tree_revision()?;
        let document_id = document.entity_id();
        let current = match &self.cache {
            Some((id, cached, _)) => *id == document_id && *cached == revision,
            None => false,
        };
        if !current {
            let fresh = document.read(cx).tree_snapshot()?;
            self.cache = Some((document_id, revision, fresh));
        }
        self.cache.as_ref().map(|(_, _, snapshot)| snapshot)
    }
}

/// Whether a name matches the filter query; empty matches everything.
fn matches(name: &str, query: &str) -> bool {
    query.is_empty() || name.to_lowercase().contains(&query.to_lowercase())
}

/// Builds ely tree nodes from the snapshot with the query applied: rows
/// whose name matches, plus the folders that hold them, which the tree
/// then opens. With an empty query the tree's open list is just the
/// top-level folders — ely reseeds its fold state only on a different
/// list, so the user's folds survive content edits under unchanged
/// top-level folders.
fn rows(
    entries: &[ArchiveTreeNode],
    query: &str,
    icons: &IconTheme,
) -> (Vec<TreeNode>, Vec<SharedString>) {
    fn walk(
        entry: &ArchiveTreeNode,
        query: &str,
        icons: &IconTheme,
        open: &mut Vec<SharedString>,
    ) -> Option<TreeNode> {
        if entry.is_directory {
            let children: Vec<TreeNode> = entry
                .children
                .iter()
                .filter_map(|child| walk(child, query, icons, open))
                .collect();
            if children.is_empty() && !matches(&entry.name, query) {
                return None;
            }
            // Under a filter ely reseeds the fold state anyway; the folders
            // that hold matches all open.
            if !query.is_empty() {
                open.push(entry.path.clone().into());
            }
            let node = TreeNode::new(entry.path.clone(), entry.name.clone())
                .icon(IconName::Folder)
                .children(children);
            // The dot: the folder itself, or something under it, is pending.
            if entry.has_changes() {
                Some(node.note("•").tone(Tone::Warning))
            } else {
                Some(node)
            }
        } else {
            if !matches(&entry.name, query) {
                return None;
            }
            let node = TreeNode::new(entry.path.clone(), entry.name.clone())
                .icon(icons.file(&entry.name));
            match entry.dirty {
                None => Some(node),
                Some(dirty_state) => Some(match dirty_state {
                    DirtyState::Added => node.note("A").tone(Tone::Success),
                    DirtyState::Modified => node.note("M").tone(Tone::Warning),
                    DirtyState::Renamed => node.note("R").tone(Tone::Info),
                    // Deleted entries have left the working view; the map
                    // keeps the letter for completeness.
                    DirtyState::Deleted => node.note("D").tone(Tone::Danger),
                }),
            }
        }
    }
    let mut open = Vec::new();
    let nodes: Vec<TreeNode> = entries
        .iter()
        .filter_map(|entry| walk(entry, query, icons, &mut open))
        .collect();
    let opened = if query.is_empty() {
        // Top-level folders start open; deeper ones the user expands.
        entries
            .iter()
            .filter(|entry| entry.is_directory)
            .map(|entry| entry.path.clone().into())
            .collect::<Vec<SharedString>>()
    } else {
        open
    };
    (nodes, opened)
}

/// Recursively looks `path` up in the snapshot (folders own their subtree
/// only at `/` boundaries).
fn node_at<'a>(entries: &'a [ArchiveTreeNode], path: &str) -> Option<&'a ArchiveTreeNode> {
    entries.iter().find_map(|entry| {
        if entry.path == path {
            Some(entry)
        } else if entry.is_directory
            && path.starts_with(entry.path.as_str())
            && path.as_bytes().get(entry.path.len()) == Some(&b'/')
        {
            node_at(&entry.children, path)
        } else {
            None
        }
    })
}

/// The nothing-to-mirror body: no document, or one still opening or failed
/// (its own tab carries the loading and failure reasons).
fn placeholder() -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .child(
            EmptyState::new("files-panel-empty", IconName::Folder, "文件树")
                .body("打开压缩包或新建工作区后，这里显示它的条目树。"),
        )
        .into_any_element()
}

impl Focusable for FilesPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
impl EventEmitter<PanelEvent> for FilesPanel {}

impl Render for FilesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.track_active(cx);
        let Some(document) = self.tracked.clone() else {
            return placeholder();
        };
        let Some(snapshot) = self.snapshot(&document, cx) else {
            return placeholder();
        };
        if snapshot.entries.is_empty() {
            // A real archive with no entries (or a fresh workspace): the
            // tree exists, the rows do not yet.
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(
                    EmptyState::new("files-panel-none", IconName::Folder, "暂无条目")
                        .body("添加条目后，这里显示条目树。"),
                )
                .into_any_element();
        }
        // Per-document element ids: the tree's fold state, nav cursor and
        // rename editor all key off it — switching documents switches keys,
        // and nothing carries over by accident.
        let panel_id: gpui::ElementId = ("files-tree", document.entity_id()).into();
        let filter = window.use_keyed_state((panel_id.clone(), "filter"), cx, |window, cx| {
            TextInput::new(window, cx).label_key("lists.filter_files")
        });
        let query = filter.read(cx).text().trim().to_string();
        let icons = icon_theme(cx);
        let (nodes, opened) = rows(&snapshot.entries, &query, icons);
        let picked = self.picked.clone();
        let tree = Tree::new((panel_id.clone(), "tree"), nodes)
            .open(opened)
            .selected(picked)
            .flex_1()
            .min_h_0()
            .on_select({
                let this = cx.weak_entity();
                move |keys, _window, cx| {
                    let Some(panel) = this.upgrade() else {
                        return;
                    };
                    panel.update(cx, |panel, cx| {
                        panel.picked = keys.to_vec();
                        // A single folder pick opens it in the table (one
                        // click — no double press, like the breadcrumb).
                        if let [path] = keys {
                            let is_folder = panel
                                .cache
                                .as_ref()
                                .and_then(|(_, _, snapshot)| node_at(&snapshot.entries, path))
                                .is_some_and(|node| node.is_directory);
                            if is_folder && let Some(document) = panel.tracked.clone() {
                                document.update(cx, |document, cx| {
                                    document.navigate_explorer(path, cx);
                                });
                            }
                        }
                        cx.notify();
                    });
                }
            })
            .on_activate({
                let this = cx.weak_entity();
                move |key, _window, cx| {
                    let Some(panel) = this.upgrade() else {
                        return;
                    };
                    panel.update(cx, |panel, cx| {
                        // Files activate with Enter or a double press: show
                        // the file's folder in the table.
                        let parent = key
                            .rfind('/')
                            .map(|index| &key[..index])
                            .unwrap_or_default();
                        if let Some(document) = panel.tracked.clone() {
                            document.update(cx, |document, cx| {
                                document.navigate_explorer(parent, cx);
                            });
                        }
                    });
                }
            });
        // The dock renders the panel as a cached subtree rooted at the
        // dock's own bounds, so the root fixes its own size; flex_1 alone
        // would collapse to content height.
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(SearchInput::new((panel_id, "search"), &filter).size(ControlSize::Sm))
            .child(tree)
            .into_any_element()
    }
}

impl Panel for FilesPanel {
    fn persistent_name() -> &'static str {
        "files"
    }
    fn panel_key() -> &'static str {
        "files"
    }
    fn position(&self, _window: &Window, _cx: &App) -> DockPosition {
        self.position
    }
    fn position_is_valid(&self, _position: DockPosition) -> bool {
        true
    }
    fn set_position(
        &mut self,
        position: DockPosition,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.position = position;
    }
    fn default_size(&self, _window: &Window, _cx: &App) -> Pixels {
        px(200.)
    }
    fn icon(&self, _window: &Window, _cx: &App) -> Option<AnyElement> {
        None
    }
    fn icon_tooltip(&self, _window: &Window, _cx: &App) -> Option<&'static str> {
        Some("left panel")
    }
    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(workspace_core::dock::ToggleLeftDock)
    }
    fn is_zoomed(&self, _window: &Window, _cx: &App) -> bool {
        self.zoomed
    }
    fn set_zoomed(&mut self, zoomed: bool, _window: &mut Window, _cx: &mut Context<Self>) {
        self.zoomed = zoomed;
    }
    fn activation_priority(&self) -> u32 {
        1
    }
}

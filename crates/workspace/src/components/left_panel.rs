//! The left dock's folder tree for the active archive document:
//! directory-only navigation (the file table carries the files), collapsed
//! until the user opens a folder — the first expand asks for its children
//! through ely's `on_load`, and the panel materializes that subtree from
//! the revision-keyed snapshot it already holds. Pending-change letters
//! fold up from the hidden files, so a folder still shows the change dot.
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
use ely_core::primitives::IconName;
use ely_core::theme::ControlSize;
use gpui::{
    Action, AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement, Pixels, Render, SharedString, Styled, Subscription, WeakEntity, Window, div,
    px,
};
use std::collections::HashSet;
use workspace_core::item::Item as _;
use workspace_core::panel::{DockPosition, Panel, PanelEvent};
use workspace_core::workspace::{Event as WorkspaceEvent, Workspace};

use archive_document::{ArchiveDocument, ArchiveTreeNode, ArchiveTreeSnapshot};

/// The root row's key, standing for the archive itself: paths cannot
/// contain U+0000, and an empty key would be dropped by the tree's pick
/// guard (it ignores empty keys, which are its Loading-row placeholders).
const ARCHIVE_ROOT_KEY: &str = "\u{0}root";

/// A tree row's key as the explorer's path: the root row maps to the root
/// path, anything else names itself.
fn archive_path_of(key: &str) -> &str {
    if key == ARCHIVE_ROOT_KEY {
        ""
    } else {
        key
    }
}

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
    /// Folders whose children have been materialized after the user first
    /// opened them (ely asks once per pending node, panel supplies the rows
    /// from its snapshot). Cleared on a document switch with the rest.
    expanded: HashSet<SharedString>,
    /// The last built snapshot, keyed by (document id, overlay revision)
    /// so a revision-quiet series of frames reuses one walk.
    cache: Option<(gpui::EntityId, u64, std::sync::Arc<ArchiveTreeSnapshot>)>,
}

impl FilesPanel {
    pub(crate) fn new(workspace: Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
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
            expanded: HashSet::new(),
            cache: None,
        };
        // The panel may be constructed with a document already active; the
        // workspace events cover later switches.
        this.track_active(cx);
        this
    }

    fn on_workspace_event(
        &mut self,
        _workspace: Entity<Workspace>,
        event: &WorkspaceEvent,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            event,
            WorkspaceEvent::ActivePaneChanged | WorkspaceEvent::ActiveItemChanged
        ) {
            self.track_active(cx);
        }
        cx.notify();
    }

    /// Re-resolves the tracked document and its observers. Cheap per event:
    /// one downcast and a pair of entity-id comparisons until the active item
    /// actually changes.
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
            // A different document is a different tree: its pick state,
            // expansion and snapshot reset; the observer (which dies with
            // the entity it observed) re-attaches.
            self.picked = vec![];
            self.expanded = HashSet::new();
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
            if let Some(fresh) = document.read(cx).tree_snapshot() {
                // Use the snapshot's own revision as the key: the two readers
                // are lock-free/one-shot and a session change may land between
                // them.
                let fresh_revision = fresh.revision;
                self.cache = Some((document_id, fresh_revision, fresh));
            }
            // A busy session lock keeps the previous snapshot instead of
            // flashing the placeholder; the next document event retries.
        }
        self.cache.as_ref().map(|(_, _, snapshot)| snapshot.as_ref())
    }
}

/// What the tree has to draw in this frame, as owned values (the cached
/// snapshot must not outlive the frame).
enum TreeRows {
    /// No document snapshot to mirror (opening or failed).
    NoMirror,
    Rows(Vec<TreeNode>, Vec<SharedString>),
}

impl FilesPanel {
    /// Builds the tree's rows and open list for `query`, refreshing the
    /// cached snapshot when its revision moved. The expansion set rides
    /// along as a copy — the snapshot borrow must not reach back into the
    /// panel.
    fn tree_rows(
        &mut self,
        document: &Entity<ArchiveDocument>,
        query: &str,
        cx: &App,
    ) -> TreeRows {
        let expanded = self.expanded.clone();
        let Some(snapshot) = self.snapshot(document, cx) else {
            return TreeRows::NoMirror;
        };
        let mut open = Vec::new();
        let root_label = document.read(cx).tab_content_text(0, cx);
        let root = root_row(&snapshot.entries, root_label, query, &expanded, &mut open);
        let opened = if query.is_empty() { vec![] } else { open };
        TreeRows::Rows(vec![root], opened)
    }
}

/// Whether a name matches the filter query; empty matches everything.
fn matches(name: &str, query: &str) -> bool {
    query.is_empty() || name.to_lowercase().contains(&query.to_lowercase())
}

/// Quiet text at the row's end when the folder (or anything under it) is
/// pending.
fn with_change_dot(node: TreeNode, changed: bool) -> TreeNode {
    if changed {
        node.note("•").tone(Tone::Warning)
    } else {
        node
    }
}

/// The archive's own row, standing above every top-level folder. Its label
/// is the document's (the tab name), its key the sentinel, and its dot
/// rolls up over the whole archive — collapsed and pending like any other
/// folder, expanding reveals the top level.
fn root_row(
    entries: &[ArchiveTreeNode],
    label: SharedString,
    query: &str,
    expanded: &HashSet<SharedString>,
    open: &mut Vec<SharedString>,
) -> TreeNode {
    let changed = entries.iter().any(ArchiveTreeNode::has_changes);
    let loaded = expanded.contains(ARCHIVE_ROOT_KEY) || !query.is_empty();
    let base = TreeNode::new(ARCHIVE_ROOT_KEY, label).icon(IconName::Folder);
    if !loaded {
        // No load needed to prove the archive folder-less.
        if entries.is_empty() {
            return with_change_dot(base, changed);
        }
        return with_change_dot(base.pending(), changed);
    }
    if !query.is_empty() {
        open.push(ARCHIVE_ROOT_KEY.into());
    }
    let children: Vec<TreeNode> = entries
        .iter()
        .filter_map(|entry| rows_walk(entry, query, expanded, open))
        .collect();
    if children.is_empty() {
        return with_change_dot(base, changed);
    }
    with_change_dot(base.children(children), changed)
}

/// Builds one node's row with the query applied: directories only — files
/// never render (the file table carries them) — and folders whose children
/// are not yet loaded come out [`TreeNode::pending`], so ely asks for them
/// (`on_load`) the first time the user opens the row. The panel
/// materializes them from the revision-keyed snapshot; the source tree is
/// already in memory, "loading" is only deferring row construction.
///
/// With an empty query the open list is empty (everything collapsed at
/// first) and — because ely reseeds its fold state only on a different
/// list — the user's own folds survive afterwards. A folder that would
/// render nothing under it (no sub-directories) is a terminal row without
/// a chevron instead of a pending one. Filtering materializes everything:
/// matched folders (and the ones holding them) open through the open list.
fn rows_walk(
    entry: &ArchiveTreeNode,
    query: &str,
    expanded: &HashSet<SharedString>,
    open: &mut Vec<SharedString>,
) -> Option<TreeNode> {
    let changed = entry.has_changes();

    if !entry.is_directory {
        // Files never render — the table carries them.
        return None;
    }
    // No load needed to prove a folder empty: it has no sub-directories.
    let has_subdirectories = entry.children.iter().any(|child| child.is_directory);
    let loaded = expanded.contains(entry.path.as_str()) || !query.is_empty();
    if !loaded {
        if !matches(&entry.name, query) {
            return None;
        }
        let node = TreeNode::new(entry.path.clone(), entry.name.clone())
            .icon(IconName::Folder);
        return Some(if has_subdirectories {
            with_change_dot(node.pending(), changed)
        } else {
            with_change_dot(node, changed)
        });
    }
    let children: Vec<TreeNode> = entry
        .children
        .iter()
        .filter_map(|child| rows_walk(child, query, expanded, open))
        .collect();
    if children.is_empty() && !matches(&entry.name, query) {
        return None;
    }
    // Under a filter ely reseeds the fold state anyway; the folders
    // that hold matches all open.
    if !query.is_empty() {
        open.push(entry.path.clone().into());
    }
    let node = TreeNode::new(entry.path.clone(), entry.name.clone()).icon(IconName::Folder);
    Some(if children.is_empty() {
        with_change_dot(node, changed)
    } else {
        with_change_dot(node.children(children), changed)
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
        let Some(document) = self.tracked.clone() else {
            return placeholder();
        };
        // Per-document element ids: the tree's fold state, nav cursor and
        // rename editor all key off it — switching documents switches keys,
        // and nothing carries over by accident.
        let panel_id: gpui::ElementId = ("files-tree", document.entity_id()).into();
        let filter = window.use_keyed_state((panel_id.clone(), "filter"), cx, |window, cx| {
            TextInput::new(window, cx).label_key("lists.filter_files")
        });
        let query = filter.read(cx).text().trim().to_string();
        match self.tree_rows(&document, &query, cx) {
            TreeRows::NoMirror => placeholder(),
            TreeRows::Rows(nodes, opened) => {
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
                                // A single folder pick opens it in the table
                                // (one click — no double press, like the
                                // breadcrumb).
                                // The root row maps to the root path.
                                if let [key] = keys
                                    && let Some(document) = panel.tracked.clone()
                                {
                                    let path = archive_path_of(key);
                                    document.update(cx, |document, cx| {
                                        document.navigate_explorer(path, cx);
                                    });
                                }
                                cx.notify();
                            });
                        }
                    })
                    .on_load({
                        let this = cx.weak_entity();
                        move |key, _window, cx| {
                            let Some(panel) = this.upgrade() else {
                                return;
                            };
                            panel.update(cx, |panel, cx| {
                                // First expand of a pending folder: the
                                // snapshot has its rows already — mark it
                                // materialized and repaint.
                                panel.expanded.insert(key.clone());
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
                                // Enter / double press opens the folder row in
                                // the table (there are no file rows).
                                if let Some(document) = panel.tracked.clone() {
                                    let path = archive_path_of(key);
                                    document.update(cx, |document, cx| {
                                        document.navigate_explorer(path, cx);
                                    });
                                }
                            });
                        }
                    });
                // The dock renders the panel as a cached subtree rooted at the
                // dock's own bounds, so the root fixes its own size; flex_1
                // alone would collapse to content height.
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

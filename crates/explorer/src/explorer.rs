//! Archive explorer view: the file table bound to the session's rows signal.
//! The table component is the `ui` crate's [`TableView`] (ported from the
//! original guise project): column widths (drag a header's edge), column
//! order (drag headers onto each other), column visibility (header
//! right-click), and sorting (header clicks) all live there. This view binds
//! it to the session, wraps it in the horizontal scroll container with its
//! custom scrollbar, and handles external file drops, the shift-wheel pan,
//! file-manager keys, and the row context menu.

use std::fs::read;
use std::ops::Deref;
use crate::model::{
    self, ColumnKind, EntryRow, attr_string, natural_cmp, collect_indices, crc_string,
    format_size, rows_for_path, total_table_width,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Action as _, AnyElement, App, AppContext, Context, DragMoveEvent, Entity, EventEmitter,
    ExternalPaths, FocusHandle, Focusable, Hsla, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, ScrollEvent, ScrollHandle, StatefulInteractiveElement,
    Styled, WeakEntity, Window, div, hsla, point, px,
};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::{ActiveTheme, IconName};
use reactive_signals::reactive::Signal;
use session::ArchiveSession;
use std::sync::{Arc, Mutex};
use gpui_kit::assets::IconName::Proportions;
use ui::components::Responsive;
use ui::data::table_view::{
    Align, Column as TableColumn, SelectionMode, SortDir, TableView, TableViewEvent,
};

gpui::actions!(
    explorer,
    [
        ClearSelection,
    ]
);

/// Toggles one data column's visibility (the header's show/hide menu). The
/// payload picks the column; re-shown columns return to their canonical slot.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = explorer, no_json)]
pub struct ToggleColumn(pub ColumnKind);

#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = explorer, no_json)]
pub struct SortBy(pub ColumnKind);

/// Events forwarded to the host.
#[derive(Debug, Clone)]
pub enum ExplorerEvent {
    /// A file entry was activated (double click / Enter).
    Activated(usize),
    SelectionChanged(Vec<usize>),
    /// The current directory changed (navigate / navigate up / new session).
    /// The host must repaint surfaces that read explorer state (breadcrumb,
    /// status bar): explorer's own `cx.notify` only reaches its own entity.
    /// Emitted unconditionally, even when the selection was empty before.
    Navigated(String),
    /// Keyboard commands the host must perform (they need the engine).
    Command(ExplorerCommand),
}

/// Keyboard commands the host must perform (they need the engine).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplorerCommand {
    Delete,
    Rename,
}

/// A browsable archive explorer view.
pub struct ArchiveExplorer {
    session: Option<Arc<Mutex<ArchiveSession>>>,
    current_path: String,
    /// The table's data: rows already in `rows_for_path` order (directories
    /// first, natural names). The `TableView` binds to this signal and does
    /// its own sorting on top.
    rows: Signal<Vec<EntryRow>>,
    table: Entity<TableView<EntryRow>>,
    /// Visible data columns in display order. The Name column is implicit —
    /// always first; `None` while it flexes over the leftover width, or the
    /// fixed width the user dragged its grip to.
    columns: Vec<model::Column>,
    name_width: Option<f32>,
    /// Horizontal pan of the table viewport, shared with the custom
    /// scrollbar strip under the table.
    x_scroll: ScrollHandle,
    /// Grab point inside the horizontal scrollbar thumb while a drag is in
    /// flight; `None` until the first move of a drag anchors it.
    thumb_anchor: Option<f32>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<gpui::Subscription>,
}

impl EventEmitter<ExplorerEvent> for ArchiveExplorer {}

impl Focusable for ArchiveExplorer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Column identity in the `TableView`: the Name column is 0, data columns
/// follow the canonical [`ColumnKind`] order (`model::column_rank`), so
/// identity and display order both derive from the enum.
const NAME_COLUMN_ID: u64 = 0;

fn column_id(kind: ColumnKind) -> u64 {
    model::column_rank(kind) as u64 + 1
}

fn column_kind_by_id(id: u64) -> Option<ColumnKind> {
    model::ALL_COLUMN_KINDS.get(id.checked_sub(1)? as usize).copied()
}

/// The `TableView` column definitions for a visible-column state.
fn build_table_columns(
    columns: &[model::Column],
    name_width: Option<f32>,
) -> Vec<TableColumn<EntryRow>> {
    // The Name column always sorts first and starts out flexing over the
    // leftover width; dragging its grip fixes it at the chosen width (the
    // table's `resized` map mirrors this on its side), and the width feeds
    // `total_table_width` so the scroll math stays honest.
    let mut name = TableColumn::<EntryRow>::new("Name")
        .id(NAME_COLUMN_ID)
        .flex(1.0)
        .min_width(model::NAME_MIN_WIDTH)
        .text(|row: &EntryRow| row.name.clone().into());
    if let Some(width) = name_width {
        name = name.width(width);
    }
    let mut out = vec![name.sortable_by(model::dirs_first(
        |a: &EntryRow, b: &EntryRow| natural_cmp(&a.name, &b.name),
    ))];
    for state in columns {
        let kind = state.kind;
        let base = TableColumn::<EntryRow>::new(kind.title())
            .id(column_id(kind))
            .width(state.width)
            .min_width(model::COLUMN_MIN_WIDTH);
        // Every comparator goes through `dirs_first`, so sorting never
        // mixes directories into the files (the model's own order keeps
        // them separated when no sort is active).
        let column = match kind {
            ColumnKind::Size => base
                .align(Align::End)
                .text(|row| format_size(row.size).into())
                .sortable_by(model::dirs_first(|a, b| a.size.cmp(&b.size))),
            ColumnKind::Packed => base
                .align(Align::End)
                .text(|row| format_size(row.packed).into())
                .sortable_by(model::dirs_first(|a, b| a.packed.cmp(&b.packed))),
            ColumnKind::Modified => base
                .text(|row| row.modified.clone().into())
                .sortable_by(model::dirs_first(|a, b| a.modified.cmp(&b.modified))),
            ColumnKind::Attributes => base.text(|row| attr_string(row).into()),
            ColumnKind::Crc => base
                .align(Align::End)
                .text(|row| crc_string(row).into())
                .sortable_by(model::dirs_first(|a, b| a.crc.cmp(&b.crc))),
            ColumnKind::Method => base.text(|row| row.method.clone().into()),
            ColumnKind::Created => base
                .text(|row| row.created.clone().into())
                .sortable_by(model::dirs_first(|a, b| a.created.cmp(&b.created))),
            ColumnKind::Accessed => base
                .text(|row| row.accessed.clone().into())
                .sortable_by(model::dirs_first(|a, b| a.accessed.cmp(&b.accessed))),
            ColumnKind::HostOs => base
                .text(|row| row.host_os.clone().into())
                .sortable_by(model::dirs_first(|a, b| a.host_os.cmp(&b.host_os))),
            ColumnKind::User => base
                .text(|row| row.user.clone().into())
                .sortable_by(model::dirs_first(|a, b| a.user.cmp(&b.user))),
            ColumnKind::Group => base
                .text(|row| row.group.clone().into())
                .sortable_by(model::dirs_first(|a, b| a.group.cmp(&b.group))),
            ColumnKind::PosixMode => base
                .text(|row| row.posix_mode.clone().into())
                .sortable_by(model::dirs_first(|a, b| a.posix_mode.cmp(&b.posix_mode))),
            ColumnKind::Hardlink => base
                .text(|row| row.hardlink.clone().into())
                .sortable_by(model::dirs_first(|a, b| a.hardlink.cmp(&b.hardlink))),
            ColumnKind::Comment => base
                .text(|row| row.comment.clone().into())
                .sortable_by(model::dirs_first(|a, b| a.comment.cmp(&b.comment))),
            ColumnKind::Extension => base
                .text(|row| model::extension_label(row).into())
                .sortable_by(model::dirs_first(|a, b| a.type_key.cmp(&b.type_key))),
        };
        out.push(column);
    }
    out
}

impl ArchiveExplorer {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let rows: Signal<Vec<EntryRow>> = Signal::new(cx, Vec::new());
        let x_scroll = ScrollHandle::new();
        let columns = model::default_columns();
        let table = {
            let rows = rows.clone();
            let initial = columns.clone();
            cx.new(|cx| {
                TableView::new(cx)
                    .columns(build_table_columns(&initial, None))
                    .bind_rows(&rows, cx)
                    .selection_mode(SelectionMode::Multi)
                    .highlight_on_hover(true)
                    .fill(true)
                    .reorderable(true)
                    .empty(|_window, cx| {
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)

                    })
                    .row_menu({
                        let rows = rows.clone();
                        move |menu, source, window, cx| {
                            let is_directory = rows
                                .read(cx)
                                .get(source)
                                .is_some_and(|row| row.is_directory);
                            menu.menu("Open", Box::new(app_action::OpenSelected))
                                .separator()
                                .menu("Rename", Box::new(app_action::RenameEntry))
                                .menu("Delete", Box::new(app_action::DeleteSelected))
                                .separator()
                                .menu("Extract", Box::new(app_action::ExtractSelected))
                                .menu("Copy full paths", Box::new(app_action::CopySelectedPaths))
                                .when(!is_directory, |menu| {
                                    menu.menu("Checksum", Box::new(app_action::ChecksumSelected))
                                })
                                .separator()
                                .submenu("Sort", window, cx, |menu, _window, cx| {
                                    menu
                                        .menu("Type",Box::new(SortBy(ColumnKind::Extension)))
                                        .menu("Size",Box::new(SortBy(ColumnKind::Size)))
                                        .menu("Modified Date",Box::new(SortBy(ColumnKind::Modified)))
                                        .menu("Created Date",Box::new(SortBy(ColumnKind::Created)))
                                })
                                .menu("Clear selection", Box::new(ClearSelection))
                                .separator()
                                .menu_with_icon("Properties", IconName::Info, Box::new(app_action::ShowProperties))
                        }
                    })
                    .header_menu({
                        let weak = cx.weak_entity();
                        move |popup, _window, app| {
                            let Some(table) = weak.upgrade() else {
                                return popup;
                            };
                            column_menu(table.read(app).column_defs(), popup)
                        }
                    })
            })
        };
        let subscription = cx.subscribe(&table, Self::on_table_event);

        Self {
            session: None,
            current_path: String::new(),
            rows,
            table,
            columns,
            name_width: None,
            x_scroll,
            thumb_anchor: None,
            focus_handle: cx.focus_handle(),
            _subscriptions: vec![subscription],
        }
    }

    pub fn set_session(&mut self, session: Arc<Mutex<ArchiveSession>>, cx: &mut Context<Self>) {
        self.session = Some(session);
        self.current_path.clear();
        self.clear_table_selection(cx);
        self.refresh(cx);
        cx.emit(ExplorerEvent::Navigated(self.current_path.clone()));
    }

    pub fn session(&self) -> Option<&Arc<Mutex<ArchiveSession>>> {
        self.session.as_ref()
    }

    pub fn navigate(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let exists = {
            let session = session.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            session.overlay().working().resolve_path(path).is_some()
        };
        if exists {
            self.current_path = path.to_string();
            self.clear_table_selection(cx);
            self.refresh(cx);
            cx.emit(ExplorerEvent::Navigated(self.current_path.clone()));
        }
    }

    pub fn navigate_up(&mut self, cx: &mut Context<Self>) {
        if self.current_path.is_empty() {
            return;
        }
        let trimmed = self.current_path.trim_end_matches('/');
        self.current_path = match trimmed.rfind('/') {
            Some(idx) => trimmed[..idx].to_string(),
            None => String::new(),
        };
        self.clear_table_selection(cx);
        self.refresh(cx);
        cx.emit(ExplorerEvent::Navigated(self.current_path.clone()));
    }

    pub fn current_path(&self) -> &str {
        &self.current_path
    }

    pub fn rows<'a>(&self, cx: &'a App) -> &'a [EntryRow] {
        self.rows.read(cx).as_slice()
    }

    pub fn selected_rows(&self, cx: &App) -> Vec<EntryRow> {
        self.table
            .read(cx)
            .selected()
            .iter()
            .filter_map(|ix| self.rows.read(cx).get(*ix).cloned())
            .collect()
    }

    /// Archive entry indices the host should operate on: the recursive
    /// expansion of the selection, or of every visible row when the selection
    /// is empty (7zFM semantics).
    pub fn target_indices(&self, cx: &App) -> Vec<u32> {
        let Some(session) = &self.session else {
            return Vec::new();
        };
        let rows = self.rows.read(cx);
        let selected: Vec<&EntryRow> = if self.table.read(cx).selected().is_empty() {
            rows.iter().collect()
        } else {
            self.table
                .read(cx)
                .selected()
                .iter()
                .filter_map(|ix| rows.get(*ix))
                .collect()
        };
        let session = session.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let tree = session.overlay().working();
        let mut indices = Vec::new();
        for row in selected {
            collect_indices(tree, row.id, &mut indices);
        }
        indices.sort_unstable();
        indices.dedup();
        indices
    }

    pub fn focused_row(&self, cx: &App) -> Option<EntryRow> {
        let selected = self.table.read(cx).selected();
        if selected.len() != 1 {
            return None;
        }
        self.rows.read(cx).get(selected[0]).cloned()
    }

    /// The most recently selected row index (the "active" entry, e.g. the one
    /// Enter/Open acts on).
    pub fn active_index(&self, cx: &App) -> Option<usize> {
        self.table.read(cx).selected().into_iter().last()
    }

    /// Selects every visible row (the Select-all command).
    pub fn select_all_rows(&mut self, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| table.select_all(cx));
    }

    /// Drops the table's selection. Navigation and session changes replace
    /// the row set, so source indices would otherwise keep pointing at
    /// whatever rows now occupy the same positions.
    fn clear_table_selection(&mut self, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            table.clear_selection(cx);
        });
    }

    /// Copies dropped external files into the current directory as unstaged
    /// additions. The copies run on the background executor (same shape as
    /// the workspace's Add-files flow): a large drop must neither block the
    /// UI thread nor hold the session mutex on it.
    fn ingest_dropped(&mut self, paths: &[std::path::PathBuf], cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let current = self.current_path.clone();
        let files: Vec<std::path::PathBuf> = paths
            .iter()
            .filter(|path| !path.is_dir()) // directory recursion lands with the Add-folder flow
            .cloned()
            .collect();
        if files.is_empty() {
            return;
        }
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let added = cx
                .background_executor()
                .spawn(async move {
                    let work_dir = {
                        let session = session
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        session.work_dir().to_path_buf()
                    };
                    let mut added = 0usize;
                    for file in files {
                        let Some(name) = file.file_name() else {
                            continue;
                        };
                        let rel = if current.is_empty() {
                            name.to_string_lossy().to_string()
                        } else {
                            format!("{current}/{}", name.to_string_lossy())
                        };
                        // Copy outside the session lock; only the overlay
                        // update takes it.
                        let Ok(staged) = session::stage_ingest(&work_dir, &file, &rel) else {
                            continue;
                        };
                        let applied = {
                            let mut session = session
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            session.ingest_staged(staged).is_ok()
                        };
                        if applied {
                            added += 1;
                        }
                    }
                    added
                })
                .await;
            if added > 0 {
                let _ = weak.update(cx, |this, cx| this.refresh(cx));
            }
        })
        .detach();
    }

    /// Rebuilds the rows from the session (directories first, natural names)
    /// and publishes them to the table's signal, which repaints the table.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let next = match &self.session {
            Some(session) => rows_for_path(session, &self.current_path),
            None => Vec::new(),
        };
        // Remap the selection onto the new row set by path identity. Row
        // indices shift when a refresh inserts or removes rows, and actions
        // (delete/extract/checksum) resolve through those indices — leaving
        // them stale would make the next action hit different entries.
        let selected_paths: std::collections::HashSet<&str> = {
            let rows = self.rows.read(cx);
            self.table
                .read(cx)
                .selected()
                .into_iter()
                .filter_map(|i| rows.get(i).map(|r| r.path.as_str()))
                .collect()
        };
        let remapped: Vec<usize> = if selected_paths.is_empty() {
            Vec::new()
        } else {
            next.iter()
                .enumerate()
                .filter(|(_, row)| selected_paths.contains(row.path.as_str()))
                .map(|(i, _)| i)
                .collect()
        };
        self.rows.set_if_changed(cx, next);
        self.table
            .update(cx, |table, cx| table.set_selected(remapped, cx));
        cx.notify();
    }

    fn on_table_event(
        &mut self,
        _table: Entity<TableView<EntryRow>>,
        event: &TableViewEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            TableViewEvent::SelectionChanged(indices) => {
                cx.emit(ExplorerEvent::SelectionChanged(indices.clone()));
                cx.notify();
            }
            TableViewEvent::Activated(source) => cx.emit(ExplorerEvent::Activated(*source)),
            TableViewEvent::Resized(id, width) => {
                // The horizontal scroll container and the scrollbar strip are
                // built from this view's render, which snapshots the columns'
                // total width. Every resize — including the Name column's —
                // must refresh it, or the strip hides while the content
                // overflows and its drag range stops short of the tail.
                if *id == NAME_COLUMN_ID {
                    self.name_width = Some(*width);
                } else if let Some(kind) = column_kind_by_id(*id) {
                    if let Some(column) =
                        self.columns.iter_mut().find(|column| column.kind == kind)
                    {
                        column.width = *width;
                    }
                }
                cx.notify();
            }
            TableViewEvent::ColumnsReordered => {
                // Adopt the table's display order (and carried widths) so a
                // later show/hide rebuild keeps the user's arrangement.
                let layout = self.table.read(cx).column_layout();
                self.columns = layout
                    .iter()
                    .filter_map(|(id, width)| {
                        column_kind_by_id(*id)
                            .map(|kind| model::Column {
                                kind,
                                width: *width,
                            })
                    })
                    .collect();
                cx.notify();
            }
            TableViewEvent::Sorted(_) => {}
        }
    }

    /// Shows a hidden column or hides a visible one, rebuilding the table's
    /// columns. A re-shown column returns to its canonical slot
    /// (`model::column_rank` order, right behind the Name column).
    fn toggle_column(&mut self, kind: ColumnKind, cx: &mut Context<Self>) {
        if let Some(at) = self.columns.iter().position(|column| column.kind == kind) {
            self.columns.remove(at);
        } else {
            self.show_column(kind);
        }
        let defs = build_table_columns(&self.columns, self.name_width);
        self.table.update(cx, |table, cx| table.set_columns(defs, cx));
        cx.notify();
    }

    /// Makes a hidden column visible at its canonical slot. No-op when it is
    /// already visible.
    fn show_column(&mut self, kind: ColumnKind) {
        if self
            .columns
            .iter()
            .any(|column| column.kind == kind)
        {
            return;
        }
        let rank = model::column_rank(kind);
        let at = self
            .columns
            .iter()
            .position(|column| model::column_rank(column.kind) > rank);
        let column = model::Column {
            kind,
            width: kind.default_width(),
        };
        match at {
            Some(at) => self.columns.insert(at, column),
            None => self.columns.push(column),
        }
    }

    fn on_toggle_column(
        &mut self,
        action: &ToggleColumn,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_column(action.0, cx);
    }

    /// "Sort by type": surfaces the Type column (at its canonical slot right
    /// behind Name) when hidden, then sorts by it ascending — header clicks
    /// cycle direction from there.
    fn on_sort(&mut self, action: &SortBy, _: &mut Window, cx: &mut Context<Self>) {
        self.show_column(action.0);
        let defs = build_table_columns(&self.columns, self.name_width);
        self.table.update(cx, |table, cx| table.set_columns(defs, cx));
        self.table.update(cx, |table, cx| {
            table.set_sorted(column_id(action.0), SortDir::Asc, cx);
        });
        cx.notify();
    }

    fn on_clear_selection(&mut self, _: &ClearSelection, _: &mut Window, cx: &mut Context<Self>) {
        self.clear_table_selection(cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        match key {
            "backspace" => self.navigate_up(cx),
            "delete" => cx.emit(ExplorerEvent::Command(ExplorerCommand::Delete)),
            "f2" => cx.emit(ExplorerEvent::Command(ExplorerCommand::Rename)),
            // The table owns the cursor. These forward to it for the case
            // where focus sits on this view rather than on the table itself
            // (e.g. right after tab activation); when the table is focused
            // it consumes the keys first and stops propagation.
            "up" => self
                .table
                .update(cx, |table, cx| table.move_cursor(-1, modifiers.shift, cx)),
            "down" => self
                .table
                .update(cx, |table, cx| table.move_cursor(1, modifiers.shift, cx)),
            "enter" => {
                let activated = self.table.update(cx, |table, cx| table.activate_cursor(cx));
                if !activated {
                    return;
                }
            }
            "a" if modifiers.control => self.select_all_rows(cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for ArchiveExplorer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (fg, muted) = {
            let theme = cx.theme();
            (theme.foreground, theme.muted_foreground)
        };
        let columns = self.columns.clone();
        let name_width = self.name_width;
        let total = total_table_width(&columns, name_width);
        let data_view = self.table.clone();
        let x_scroll = self.x_scroll.clone();
        let weak = cx.weak_entity();

        // Drag&drop: external file drops arrive as `ExternalPaths` drags (the
        // platform layer translates them); the whole view is the drop target.
        div()
            .id("archive-explorer")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(Self::on_toggle_column))
            .on_action(cx.listener(Self::on_sort))
            .on_action(cx.listener(Self::on_clear_selection))
            .drag_over::<ExternalPaths>(|el, _, _, cx| {
                el.border_color(cx.theme().primary)
            })
            .on_drop(cx.listener(
                move |this, paths: &ExternalPaths, _window, cx| {
                    this.ingest_dropped(paths.paths(), cx);
                },
            ))
            // Shift + wheel pans the table horizontally (Windows mice have no
            // horizontal wheel).
            .on_scroll({
                let x_scroll = x_scroll.clone();
                let weak = weak.clone();
                move |event: &ScrollEvent, window, cx| {
                    if !event.modifiers.shift {
                        return;
                    }
                    // gpui: `max_offset` is the positive scrollable range and
                    // the offset lives in [-max, 0].
                    let max = x_scroll.max_offset().x;
                    if max <= px(0.0) {
                        return; // the table fits; nothing to pan
                    }
                    let delta = event.delta.pixel_delta(window.line_height());
                    if delta.x == px(0.0) && delta.y == px(0.0) {
                        return;
                    }
                    let cur = x_scroll.offset();
                    let wanted = (cur.x + delta.x + delta.y).clamp(-max, px(0.0));
                    x_scroll.set_offset(point(wanted, cur.y));
                    cx.stop_propagation();
                    let _ = weak.update(cx, |_, cx| cx.notify());
                }
            })
            .size_full()
            .flex()
            .flex_col()
            .text_color(fg)
            .bg(cx.theme().background)
            .child(div().flex_1().min_h_0().child(Responsive::new(
                "explorer-table",
                move |size, _window, _cx| {
                    // The table's own measured width decides whether the strip
                    // exists and how wide the thumb is; unmeasured (first
                    // frame) counts as fitting.
                    let viewport = size.width().unwrap_or(total);
                    let overflow = viewport + 0.5 < total;
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .id("table-xscroll")
                                .flex_1()
                                .min_h_0()
                                .overflow_x_scroll()
                                .restrict_scroll_to_axis()
                                .track_scroll(&x_scroll)
                                .child(
                                    div()
                                        .h_full()
                                        .w_full()
                                        .min_w(px(total))
                                        .flex()
                                        .flex_col()
                                        .child(data_view.clone()),
                                ),
                        )
                        .child(x_scrollbar_strip(
                            &x_scroll, viewport, overflow, total, muted, &weak,
                        ))
                        .into_any_element()
                },
            )))
    }
}

/// The header context menu: every data column with a check mark, toggling
/// its visibility. Reads the table's live column list, so it always reflects
/// the current arrangement.
fn column_menu(columns: &[TableColumn<EntryRow>], menu: PopupMenu) -> PopupMenu {
    let mut menu = menu;
    for kind in model::ALL_COLUMN_KINDS {
        let id = column_id(kind);
        let visible = columns.iter().any(|column| column.identity() == id);
        menu = menu.menu_with_check(kind.title(), visible, ToggleColumn(kind).boxed_clone());
    }
    menu
}

/// Drag payload for the horizontal scrollbar thumb.
#[derive(Clone, Copy)]
struct XThumbDrag;

/// Invisible ghost for the thumb drag (gpui requires a rendered preview).
struct ThumbGhost;

impl Render for ThumbGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// The thin horizontal scrollbar under the table: shown only when the
/// container is narrower than the columns' total width. The thumb drags
/// relatively — the grab point inside it is preserved, like a native
/// scrollbar; touchpad horizontal gestures work on the scroller directly.
fn x_scrollbar_strip(
    handle: &ScrollHandle,
    viewport: f32,
    overflow: bool,
    total: f32,
    muted: Hsla,
    weak: &WeakEntity<ArchiveExplorer>,
) -> AnyElement {
    if !overflow {
        return div().into_any_element();
    }
    // gpui conventions: `max_offset` is the positive scrollable range and
    // `offset` lives in [-max, 0], so progress = -offset / max.
    let max = f32::from(handle.max_offset().x);
    let offset = f32::from(handle.offset().x);
    let frac = if max > 0.0 {
        (-offset / max).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let thumb_w = (viewport * viewport / total).max(24.0).min(viewport);
    let thumb_x = frac * (viewport - thumb_w);

    div()
        .id("x-scrollbar")
        .relative()
        .w_full()
        .h(px(10.0))
        .flex_shrink_0()
        .bg(hsla(muted.h, muted.s, muted.l, 0.08))
        .on_drag_move({
            let weak = weak.clone();
            move |ev: &DragMoveEvent<XThumbDrag>, _window, cx| {
                let vw = f32::from(ev.bounds.size.width);
                if vw <= 0.0 {
                    return;
                }
                let pointer = f32::from(ev.event.position.x) - f32::from(ev.bounds.origin.x);
                let thumb_w = (viewport * viewport / total).max(24.0).min(viewport);
                let track = vw - thumb_w;
                let _ = weak.update(cx, |this, cx| {
                    // `max_offset` is the positive scrollable range.
                    let max = f32::from(this.x_scroll.max_offset().x);
                    if max <= 0.0 {
                        return;
                    }
                    match this.thumb_anchor {
                        // First move of a drag: the pointer is still where the
                        // press landed, so it anchors the grab point inside the
                        // thumb while the thumb stays put.
                        None => {
                            let offset = f32::from(this.x_scroll.offset().x);
                            let frac = (-offset / max).clamp(0.0, 1.0);
                            this.thumb_anchor = Some((pointer - frac * track).clamp(0.0, thumb_w));
                        }
                        // Later moves: the thumb tracks the pointer minus the
                        // preserved grab point.
                        Some(anchor) if track > 0.0 => {
                            let frac = ((pointer - anchor) / track).clamp(0.0, 1.0);
                            this.x_scroll.set_offset(point(px(-frac * max), px(0.0)));
                            cx.notify();
                        }
                        Some(_) => {}
                    }
                });
            }
        })
        .child(
            div()
                .id("x-thumb")
                .absolute()
                .left(px(thumb_x))
                .top(px(2.0))
                .h(px(6.0))
                .w(px(thumb_w))
                .rounded_full()
                .bg(hsla(muted.h, muted.s, muted.l, 0.5))
                .cursor_pointer()
                .on_drag(XThumbDrag, {
                    let weak = weak.clone();
                    move |_, _, _, app| {
                        // A new drag re-anchors the grab point on first move.
                        let _ = weak.update(app, |this, _| this.thumb_anchor = None);
                        app.new(|_| ThumbGhost)
                    }
                }),
        )
        .into_any_element()
}

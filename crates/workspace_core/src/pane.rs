//! Core pane state machine, ported from `crates/workspace/src/pane.rs`.
//!
//! Deliberate deviations from the original in this first cut, each tracked
//! for the Phase-5 parity harness:
//! - No settings globals: the values the original read from
//!   `WorkspaceSettings`/`ItemSettings`/`PreviewTabsSettings` arrive through
//!   [`PaneConfig`]; the assembly layer calls [`Pane::update_config`] on
//!   change (mirroring `Pane::settings_changed`). Tab-bar values
//!   (`TabBarSettings`) belong to the render surface and are not ported yet.
//! - No telemetry: the original `add_item`/`open_item` emitted
//!   `telemetry::event!` from the item's `telemetry_event_text`; the
//!   assembly subscribes to [`Event::AddItem`] and reports via
//!   [`crate::item::ItemHandle::analytics_event_text`] instead.
//! - `open_item`/`InvalidItemView` dedup, diagnostics, welcome page, status
//!   bar, drag-and-drop predicates, and the `SaveAs` path prompt
//!   (needs the OpenProtocol interface) are not ported yet.
//! - The [`Toolbar`] is owned by the pane but rendered by the assembly layer
//!   at window level (sourced from the active pane via [`Pane::toolbar`], so
//!   the row follows focus across splits); core registers no
//!   [`workspace_ui::toolbar::ToolbarItemView`]s into it (the search bar is a
//!   project+language concern), the assembly layer adds concrete views.
//! - `skip_save_on_close` approximates the original's per-project-item
//!   dirty analysis with singleton path equality.

use anyhow::{Result, anyhow};
use ely_core::buttons::IconButton;
use ely_core::primitives::IconName as ElyIconName;
use ely_core::theme::{ActiveTheme as ElyActiveTheme, ControlSize};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Action as _, AnyElement, App, AppContext as _, AsyncWindowContext, Context, Entity, EntityId,
    EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement,
    PromptLevel, Render, SharedString, Styled, Subscription, Task, TaskExt, WeakEntity, Window,
    div,
};
use ui::components::{EditorTab, EditorTabs};
use std::cmp;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use util::{ResultExt, markdown::MarkdownInlineCode, maybe, truncate_and_remove_front};

use crate::item::{
    ItemBufferKind, ItemCapability, ItemHandle, SaveIntent, SaveOptions, WeakItemHandle,
};
use crate::nav_history::{ActivationHistoryEntry, ItemNavHistory, NavHistory, NavigationMode};
use crate::settings::{ActivateOnClose, PaneConfig};
use crate::split::{SplitDirection, SplitMode};
use crate::toolbar::Toolbar;
use crate::workspace::{CloseWindow, Workspace, move_item};
use crate::{ModelEntryId, ModelHandle, WorkspacePath};

gpui::actions!(
    pane,
    [
        /// Activates the next tab in the focused pane (wraps around).
        ActivateNextItem,
        /// Activates the previous tab in the focused pane (wraps around).
        ActivatePrevItem,
        /// Closes the focused pane's active tab (Ctrl-W).
        CloseActiveItem,
    ]
);

pub enum Event {
    /// The tab strip's "+" button was clicked. Core does not decide what a
    /// new tab is — the assembly answers (a welcome tab in main windows).
    NewTabRequested,
    AddItem {
        item: Box<dyn ItemHandle>,
    },
    ActivateItem {
        local: bool,
        focus_changed: bool,
    },
    Remove {
        focus_on_pane: Option<Entity<Pane>>,
    },
    RemovedItem {
        item: Box<dyn ItemHandle>,
    },
    Split {
        direction: SplitDirection,
        mode: SplitMode,
    },
    ItemPinned,
    ItemUnpinned,
    JoinAll,
    JoinIntoNext,
    ChangeItemTitle,
    Focus,
    ZoomIn,
    ZoomOut,
    UserSavedItem {
        item: Box<dyn WeakItemHandle>,
        save_intent: SaveIntent,
    },
}

impl std::fmt::Debug for Event {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Event::NewTabRequested => f.write_str("NewTabRequested"),
            Event::AddItem { item } => f
                .debug_struct("AddItem")
                .field("item", &item.item_id())
                .finish(),
            Event::ActivateItem { local, .. } => f
                .debug_struct("ActivateItem")
                .field("local", local)
                .finish(),
            Event::Remove { .. } => f.write_str("Remove"),
            Event::RemovedItem { item } => f
                .debug_struct("RemovedItem")
                .field("item", &item.item_id())
                .finish(),
            Event::Split { direction, mode } => f
                .debug_struct("Split")
                .field("direction", direction)
                .field("mode", mode)
                .finish(),
            Event::JoinAll => f.write_str("JoinAll"),
            Event::JoinIntoNext => f.write_str("JoinIntoNext"),
            Event::ChangeItemTitle => f.write_str("ChangeItemTitle"),
            Event::Focus => f.write_str("Focus"),
            Event::ZoomIn => f.write_str("ZoomIn"),
            Event::ZoomOut => f.write_str("ZoomOut"),
            Event::UserSavedItem { item, save_intent } => f
                .debug_struct("UserSavedItem")
                .field("item", &item.item_id())
                .field("save_intent", save_intent)
                .finish(),
            Event::ItemPinned => f.write_str("ItemPinned"),
            Event::ItemUnpinned => f.write_str("ItemUnpinned"),
        }
    }
}

/// A container for 0 to many items, ported from the original
/// `workspace::Pane`. Layout (the pane group tree), rendering (tab bar), and
/// the collaboration/follow layer are not part of this cut.
pub struct Pane {
    alternate_file_items: (
        Option<Arc<dyn WeakItemHandle>>,
        Option<Arc<dyn WeakItemHandle>>,
    ),
    focus_handle: FocusHandle,
    items: Vec<Box<dyn ItemHandle>>,
    activation_history: Vec<ActivationHistoryEntry>,
    next_activation_timestamp: Arc<AtomicUsize>,
    zoomed: bool,
    was_focused: bool,
    active_item_index: usize,
    preview_item_id: Option<EntityId>,
    last_focus_handle_by_item: HashMap<EntityId, gpui::WeakFocusHandle>,
    nav_history: NavHistory,
    workspace: WeakEntity<Workspace>,
    model: Option<Box<dyn ModelHandle>>,
    config: PaneConfig,
    pub drag_split_direction: Option<SplitDirection>,
    /// Whether this pane belongs to the workspace's center [`PaneGroup`]
    /// rather than a dock. Set by `Member::mark_positions` on every tree
    /// mutation; read by downstream crates that style center vs dock panes.
    pub in_center_group: bool,
    can_toggle_zoom: bool,
    _subscriptions: Vec<Subscription>,
    /// Document-window panes hide the strip entirely: one window carries one
    /// archive, so a one-tab strip is only chrome. Main-window panes keep it.
    should_display_tab_bar: bool,
    /// True when a user scroll occurred more recently than a system scroll;
    /// certain system scrolls are suppressed while set.
    suppress_scroll: bool,
    save_modals_spawned: HashSet<EntityId>,
    close_pane_if_empty: bool,
    pinned_tab_count: usize,
    zoom_out_on_close: bool,
    /// The pane's toolbar: an item-view collection that tracks this pane's
    /// active item so registered [`workspace_ui::toolbar::ToolbarItemView`]s can
    /// decide their slot. Core owns the container; concrete views come from the
    /// assembly layer via [`Pane::toolbar`].
    toolbar: Entity<Toolbar>,
}

impl Focusable for Pane {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<Event> for Pane {}

pub enum Side {
    Left,
    Right,
}

#[derive(Copy, Clone)]
pub(crate) enum PinOperation {
    Pin,
    Unpin,
}

impl Pane {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        model: Option<Box<dyn ModelHandle>>,
        config: PaneConfig,
        next_timestamp: Arc<AtomicUsize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();

        let subscriptions = vec![
            cx.on_focus(&focus_handle, window, Pane::focus_in),
            cx.on_focus_in(&focus_handle, window, Pane::focus_in),
            cx.on_focus_out(&focus_handle, window, Pane::focus_out),
        ];

        Self {
            alternate_file_items: (None, None),
            focus_handle,
            items: Vec::new(),
            activation_history: Vec::new(),
            next_activation_timestamp: next_timestamp.clone(),
            zoomed: false,
            was_focused: false,
            active_item_index: 0,
            preview_item_id: None,
            last_focus_handle_by_item: Default::default(),
            nav_history: NavHistory::new(next_timestamp),
            workspace,
            model,
            config,
            drag_split_direction: None,
            in_center_group: false,
            can_toggle_zoom: true,
            _subscriptions: subscriptions,
            should_display_tab_bar: true,
            suppress_scroll: false,
            save_modals_spawned: HashSet::default(),
            close_pane_if_empty: true,
            pinned_tab_count: 0,
            zoom_out_on_close: true,
            toolbar: cx.new(|_cx| Toolbar::new()),
        }
    }

    pub fn workspace(&self) -> WeakEntity<Workspace> {
        self.workspace.clone()
    }

    pub fn model(&self) -> Option<Box<dyn ModelHandle>> {
        self.model.as_ref().map(|model| model.clone_boxed())
    }

    pub fn config(&self) -> &PaneConfig {
        &self.config
    }

    /// Port of the original `Pane::settings_changed`, limited to the values
    /// that exist in [`PaneConfig`].
    pub fn update_config(
        &mut self,
        config: PaneConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let max_tabs_changed = config.max_tabs != self.config.max_tabs;
        self.config = config;

        if !self.config.preview_tabs_enabled {
            self.preview_item_id = None;
            self.nav_history.set_preview_item(None);
        }

        if max_tabs_changed {
            self.close_items_on_settings_change(window, cx);
        }

        cx.notify();
    }

    pub fn set_nav_history(&mut self, history: NavHistory) {
        self.nav_history = history;
    }

    pub fn fork_nav_history(&self) -> NavHistory {
        self.nav_history.fork()
    }

    pub fn nav_history(&self) -> &NavHistory {
        &self.nav_history
    }

    pub fn nav_history_mut(&mut self) -> &mut NavHistory {
        &mut self.nav_history
    }

    pub fn nav_history_for_item<T: crate::item::Item>(&self, item: &Entity<T>) -> ItemNavHistory {
        ItemNavHistory::new(self.nav_history.clone(), Arc::new(item.downgrade()))
    }

    pub fn disable_history(&mut self) {
        self.nav_history.disable();
    }

    pub fn enable_history(&mut self) {
        self.nav_history.enable();
    }

    pub fn can_navigate_backward(&self) -> bool {
        self.nav_history.can_navigate_backward()
    }

    pub fn can_navigate_forward(&self) -> bool {
        self.nav_history.can_navigate_forward()
    }

    pub fn alternate_file(&mut self, window: &mut Window, cx: &mut Context<Pane>) {
        let (_, alternative) = &self.alternate_file_items;
        if let Some(alternative) = alternative {
            let existing = self
                .items
                .iter()
                .position(|item| item.item_id() == alternative.item_id());
            if let Some(ix) = existing {
                self.activate_item(ix, true, true, window, cx);
            } else if let Some(upgraded) = alternative.upgrade_to_item_handle() {
                self.add_item(upgraded, true, true, None, window, cx);
            }
        }
    }

    pub fn track_alternate_file_items(&mut self) {
        if let Some(item) = self.active_item().map(|item| item.downgrade_item()) {
            let (current, _) = &self.alternate_file_items;
            match current {
                Some(current) => {
                    if current.item_id() != item.item_id() {
                        self.alternate_file_items =
                            (Some(Arc::from(item)), self.alternate_file_items.0.take());
                    }
                }
                None => {
                    self.alternate_file_items = (Some(Arc::from(item)), None);
                }
            }
        }
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        // Check both the pane handle and the active item handle: focus may
        // have moved to a just-activated item that hasn't rendered yet, in
        // which case `contains_focused` on the pane handle is false.
        self.focus_handle.contains_focused(window, cx)
            || self
                .active_item()
                .is_some_and(|item| item.item_focus_handle(cx).contains_focused(window, cx))
    }

    fn focus_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.was_focused {
            self.was_focused = true;
            self.update_history(self.active_item_index);
            cx.emit(Event::Focus);
            cx.notify();
        }

        self.toolbar.update(cx, |toolbar, cx| {
            toolbar.focus_changed(true, window, cx);
        });

        if let Some(active_item) = self.active_item() {
            if self.focus_handle.is_focused(window) {
                // Schedule a redraw next frame so the focus changes below take effect
                cx.on_next_frame(window, |_, _, cx| {
                    cx.notify();
                });

                // The pane was focused directly: focus a handle inside the
                // active item, or the active item itself.
                if let Some(weak_last_focus_handle) =
                    self.last_focus_handle_by_item.get(&active_item.item_id())
                    && let Some(focus_handle) = weak_last_focus_handle.upgrade()
                {
                    focus_handle.focus(window, cx);
                    return;
                }

                active_item.item_focus_handle(cx).focus(window, cx);
            } else if let Some(focused) = window.focused(cx) {
                self.last_focus_handle_by_item
                    .insert(active_item.item_id(), focused.downgrade());
            }
        }
    }

    fn focus_out(
        &mut self,
        _event: gpui::FocusOutEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.was_focused = false;
        self.toolbar.update(cx, |toolbar, cx| {
            toolbar.focus_changed(false, window, cx);
        });
        cx.notify();
    }

    pub fn active_item_index(&self) -> usize {
        self.active_item_index
    }

    /// This pane's toolbar. The container is core-owned, but core registers no
    /// toolbar item views into it — the assembly layer adds concrete
    /// [`workspace_ui::toolbar::ToolbarItemView`]s (nav buttons, the search bar) here.
    ///
    /// The assembly also renders it: the toolbar row lives at window level
    /// (below the title bar, above this pane's tab strip), sourced from the
    /// active pane so it follows focus across splits.
    pub fn toolbar(&self) -> &Entity<Toolbar> {
        &self.toolbar
    }

    /// Hides the pane's tab strip for the lifetime of the pane (document
    /// windows). Hiding is structural: the strip is not rendered at all.
    pub fn set_should_display_tab_bar(&mut self, should_display: bool, cx: &mut Context<Self>) {
        if self.should_display_tab_bar != should_display {
            self.should_display_tab_bar = should_display;
            cx.notify();
        }
    }

    /// Pushes the current active item into the toolbar so each registered view
    /// can recompute its slot. Mirrors the original, which calls this only when
    /// activation changes (not on every add).
    fn update_toolbar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active_item = self
            .items
            .get(self.active_item_index)
            .map(|item| item.as_ref());
        self.toolbar.update(cx, |toolbar, cx| {
            toolbar.set_active_item(active_item, window, cx);
        });
    }

    pub fn is_active_item_pinned(&self) -> bool {
        self.is_tab_pinned(self.active_item_index)
    }

    pub fn activation_history(&self) -> &[ActivationHistoryEntry] {
        &self.activation_history
    }

    pub fn set_can_toggle_zoom(&mut self, can_toggle_zoom: bool, cx: &mut Context<Self>) {
        self.can_toggle_zoom = can_toggle_zoom;
        cx.notify();
    }

    pub fn set_close_pane_if_empty(&mut self, close_pane_if_empty: bool, cx: &mut Context<Self>) {
        self.close_pane_if_empty = close_pane_if_empty;
        cx.notify();
    }

    pub fn set_zoom_out_on_close(&mut self, zoom_out_on_close: bool) {
        self.zoom_out_on_close = zoom_out_on_close;
    }

    pub fn drag_split_direction(&self) -> Option<SplitDirection> {
        self.drag_split_direction
    }

    pub fn set_drag_split_direction(&mut self, direction: Option<SplitDirection>) {
        self.drag_split_direction = direction;
    }

    pub fn set_zoomed(&mut self, zoomed: bool, cx: &mut Context<Self>) {
        self.zoomed = zoomed;
        cx.notify();
    }

    pub fn is_zoomed(&self) -> bool {
        self.zoomed
    }

    pub fn preview_item_id(&self) -> Option<EntityId> {
        self.preview_item_id
    }

    pub fn preview_item(&self) -> Option<Box<dyn ItemHandle>> {
        self.preview_item_id
            .and_then(|id| self.items.iter().find(|item| item.item_id() == id))
            .map(|item| item.boxed_clone())
    }

    pub fn preview_item_idx(&self) -> Option<usize> {
        self.preview_item_id
            .and_then(|id| self.items.iter().position(|item| item.item_id() == id))
    }

    pub fn is_active_preview_item(&self, item_id: EntityId) -> bool {
        self.preview_item_id == Some(item_id)
    }

    /// Promotes the item with the given ID to not be a preview item.
    /// This does nothing if it wasn't already a preview item.
    pub fn unpreview_item_if_preview(&mut self, item_id: EntityId) {
        if self.is_active_preview_item(item_id) {
            self.preview_item_id = None;
            self.nav_history.set_preview_item(None);
        }
    }

    /// Marks the item with the given ID as the preview item.
    /// This will be ignored if the `preview_tabs` config value is disabled.
    ///
    /// The old preview item (if there was one) is closed and its index is returned.
    pub fn replace_preview_item_id(
        &mut self,
        item_id: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let idx = self.close_current_preview_item(window, cx);
        self.set_preview_item_id(Some(item_id));
        idx
    }

    /// Marks the item with the given ID as the preview item.
    /// This will be ignored if the `preview_tabs` config value is disabled.
    ///
    /// This is a low-level method. Prefer `unpreview_item_if_preview()` or
    /// `replace_preview_item_id()`.
    pub fn set_preview_item_id(&mut self, item_id: Option<EntityId>) {
        if item_id.is_none() || self.config.preview_tabs_enabled {
            self.preview_item_id = item_id;
            self.nav_history.set_preview_item(item_id);
        }
    }

    /// Should only be used when deserializing a pane.
    pub fn set_pinned_count(&mut self, count: usize) {
        self.pinned_tab_count = count;
    }

    pub fn pinned_count(&self) -> usize {
        self.pinned_tab_count
    }

    pub fn handle_item_edit(&mut self, item_id: EntityId, cx: &App) {
        if let Some(preview_item) = self.preview_item()
            && preview_item.item_id() == item_id
            && !preview_item.preserve_preview(cx)
        {
            self.unpreview_item_if_preview(item_id);
        }
    }

    pub fn close_current_preview_item(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let item_idx = self.preview_item_idx()?;
        let id = self.preview_item_id()?;
        self.preview_item_id = None;

        let prev_active_item_index = self.active_item_index;
        self.remove_item(id, false, false, window, cx);
        self.active_item_index = prev_active_item_index;
        if item_idx < prev_active_item_index {
            self.active_item_index -= 1;
        }
        self.nav_history.set_preview_item(None);

        if item_idx < self.items.len() {
            Some(item_idx)
        } else {
            None
        }
    }

    pub fn add_item_inner(
        &mut self,
        item: Box<dyn ItemHandle>,
        activate_pane: bool,
        focus_item: bool,
        activate: bool,
        destination_index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let item_already_exists = self
            .items
            .iter()
            .any(|existing_item| existing_item.item_id() == item.item_id());

        if !item_already_exists {
            self.close_items_on_item_open(window, cx);
        }

        if item.buffer_kind(cx) == ItemBufferKind::Singleton
            && let Some(&entry_id) = item.entry_ids(cx).first()
        {
            if let Some(model) = self.model.as_ref() {
                let path = model.path_for_entry(entry_id, cx);
                if let Some(path) = path {
                    let abs_path = model.absolute_path(&path, cx);
                    self.nav_history
                        .insert_path_for_item(item.item_id(), path, abs_path);
                }
            }
        }
        // If no destination index is specified, add or move the item after the
        // active item (or at the start of tab bar, if the active item is pinned)
        let mut insertion_index = {
            cmp::min(
                if let Some(destination_index) = destination_index {
                    destination_index
                } else {
                    cmp::max(self.active_item_index + 1, self.pinned_count())
                },
                self.items.len(),
            )
        };

        // Does the item already exist?
        let project_entry_id = if item.buffer_kind(cx) == ItemBufferKind::Singleton {
            item.entry_ids(cx).first().copied()
        } else {
            None
        };

        let existing_item_index = self.items.iter().position(|existing_item| {
            if existing_item.item_id() == item.item_id() {
                true
            } else if existing_item.buffer_kind(cx) == ItemBufferKind::Singleton {
                existing_item
                    .entry_ids(cx)
                    .first()
                    .is_some_and(|existing_entry_id| {
                        Some(existing_entry_id) == project_entry_id.as_ref()
                    })
            } else {
                false
            }
        });
        if let Some(existing_item_index) = existing_item_index {
            // If the item already exists, move it to the desired destination and activate it

            if existing_item_index != insertion_index {
                let existing_item_is_active = existing_item_index == self.active_item_index;

                // If the caller didn't specify a destination and the added item is already
                // the active one, don't move it
                if existing_item_is_active && destination_index.is_none() {
                    insertion_index = existing_item_index;
                } else {
                    self.items.remove(existing_item_index);
                    if existing_item_index < self.active_item_index {
                        self.active_item_index -= 1;
                    }
                    insertion_index = insertion_index.min(self.items.len());

                    self.items.insert(insertion_index, item.boxed_clone());

                    if existing_item_is_active {
                        self.active_item_index = insertion_index;
                    } else if insertion_index <= self.active_item_index {
                        self.active_item_index += 1;
                    }
                }

                cx.notify();
            }

            if activate {
                self.activate_item(insertion_index, activate_pane, focus_item, window, cx);
            }
        } else {
            self.items.insert(insertion_index, item.boxed_clone());
            cx.notify();

            if activate {
                if insertion_index <= self.active_item_index
                    && self.preview_item_idx() != Some(self.active_item_index)
                {
                    self.active_item_index += 1;
                }

                self.activate_item(insertion_index, activate_pane, focus_item, window, cx);
            }
        }

        cx.emit(Event::AddItem { item });
    }

    pub fn add_item(
        &mut self,
        item: Box<dyn ItemHandle>,
        activate_pane: bool,
        focus_item: bool,
        destination_index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_item_inner(
            item,
            activate_pane,
            focus_item,
            true,
            destination_index,
            window,
            cx,
        )
    }

    pub fn items_len(&self) -> usize {
        self.items.len()
    }

    pub fn items(&self) -> impl DoubleEndedIterator<Item = &Box<dyn ItemHandle>> {
        self.items.iter()
    }

    pub fn items_of_type<T: Render>(&self) -> impl '_ + Iterator<Item = Entity<T>> {
        self.items
            .iter()
            .filter_map(|item| item.to_any().downcast().ok())
    }

    pub fn active_item(&self) -> Option<Box<dyn ItemHandle>> {
        self.items
            .get(self.active_item_index)
            .map(|item| item.boxed_clone())
    }

    fn active_item_id(&self) -> EntityId {
        self.items[self.active_item_index].item_id()
    }

    pub fn pixel_position_of_cursor(&self, cx: &App) -> Option<gpui::Point<gpui::Pixels>> {
        self.items
            .get(self.active_item_index)?
            .pixel_position_of_cursor(cx)
    }

    pub fn item_for_entry(&self, entry_id: ModelEntryId, cx: &App) -> Option<Box<dyn ItemHandle>> {
        self.items.iter().find_map(|item| {
            if item.buffer_kind(cx) == ItemBufferKind::Singleton
                && item.entry_ids(cx).as_slice() == [entry_id]
            {
                Some(item.boxed_clone())
            } else {
                None
            }
        })
    }

    pub fn item_for_path(&self, path: &WorkspacePath, cx: &App) -> Option<Box<dyn ItemHandle>> {
        self.items.iter().find_map(|item| {
            if item.buffer_kind(cx) == ItemBufferKind::Singleton
                && item.workspace_path(cx).as_ref() == Some(path)
            {
                Some(item.boxed_clone())
            } else {
                None
            }
        })
    }

    pub fn index_for_item(&self, item: &dyn ItemHandle) -> Option<usize> {
        self.index_for_item_id(item.item_id())
    }

    pub fn index_for_item_id(&self, item_id: EntityId) -> Option<usize> {
        self.items.iter().position(|i| i.item_id() == item_id)
    }

    pub fn item_for_index(&self, ix: usize) -> Option<&dyn ItemHandle> {
        self.items.get(ix).map(|i| i.as_ref())
    }

    pub fn toggle_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_toggle_zoom {
            return;
        }
        if self.zoomed {
            cx.emit(Event::ZoomOut);
        } else if !self.items.is_empty() {
            if !self.focus_handle.contains_focused(window, cx) {
                cx.focus_self(window);
            }
            cx.emit(Event::ZoomIn);
        }
    }

    pub fn zoom_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_toggle_zoom {
            return;
        }
        if !self.zoomed && !self.items.is_empty() {
            if !self.focus_handle.contains_focused(window, cx) {
                cx.focus_self(window);
            }
            cx.emit(Event::ZoomIn);
        }
    }

    pub fn zoom_out(&mut self, cx: &mut Context<Self>) {
        if !self.can_toggle_zoom {
            return;
        }
        if self.zoomed {
            cx.emit(Event::ZoomOut);
        }
    }

    pub fn activate_item(
        &mut self,
        index: usize,
        activate_pane: bool,
        focus_item: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use NavigationMode::{GoingBack, GoingForward};
        if index < self.items.len() {
            let prev_active_item_ix = std::mem::replace(&mut self.active_item_index, index);
            if (prev_active_item_ix != self.active_item_index
                || matches!(self.nav_history.mode(), GoingBack | GoingForward))
                && let Some(prev_item) = self.items.get(prev_active_item_ix)
            {
                prev_item.deactivated(window, cx);
            }
            self.update_history(index);
            self.update_toolbar(window, cx);

            if focus_item {
                self.focus_active_item(window, cx);
            }

            cx.emit(Event::ActivateItem {
                local: activate_pane,
                focus_changed: focus_item,
            });

            cx.notify();
        }
    }

    fn update_history(&mut self, index: usize) {
        if let Some(newly_active_item) = self.items.get(index) {
            self.activation_history
                .retain(|entry| entry.entity_id != newly_active_item.item_id());
            self.activation_history.push(ActivationHistoryEntry {
                entity_id: newly_active_item.item_id(),
                timestamp: self
                    .next_activation_timestamp
                    .fetch_add(1, Ordering::SeqCst),
            });
        }
    }

    pub fn activate_previous_item(
        &mut self,
        wrap_around: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut index = self.active_item_index;
        if index > 0 {
            index -= 1;
        } else if wrap_around && !self.items.is_empty() {
            index = self.items.len() - 1;
        }
        self.activate_item(index, true, true, window, cx);
    }

    pub fn activate_next_item(
        &mut self,
        wrap_around: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut index = self.active_item_index;
        if index + 1 < self.items.len() {
            index += 1;
        } else if wrap_around {
            index = 0;
        }
        self.activate_item(index, true, true, window, cx);
    }

    pub fn swap_item_left(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.active_item_index;
        if index == 0 {
            return;
        }

        self.items.swap(index, index - 1);
        self.activate_item(index - 1, true, true, window, cx);
    }

    pub fn swap_item_right(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.active_item_index;
        if index + 1 >= self.items.len() {
            return;
        }

        self.items.swap(index, index + 1);
        self.activate_item(index + 1, true, true, window, cx);
    }

    pub fn activate_last_item(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.items.len().saturating_sub(1);
        self.activate_item(index, true, true, window, cx);
    }

    pub fn close_active_item(
        &mut self,
        save_intent: Option<SaveIntent>,
        close_pinned: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        if self.items.is_empty() {
            // Close the window when there's no active items to close, if configured
            if self.config.close_window_when_no_items.should_close() {
                window.dispatch_action(CloseWindow.boxed_clone(), cx);
            }

            return Task::ready(Ok(()));
        }
        if self.is_tab_pinned(self.active_item_index) && !close_pinned {
            // Activate any non-pinned tab in same pane
            let non_pinned_tab_index = self
                .items()
                .enumerate()
                .find(|(index, _item)| !self.is_tab_pinned(*index))
                .map(|(index, _item)| index);
            if let Some(index) = non_pinned_tab_index {
                self.activate_item(index, false, false, window, cx);
                return Task::ready(Ok(()));
            }

            // Activate any non-pinned tab in different pane
            let current_pane = cx.entity();
            cx.defer_in(window, move |this, window, cx| {
                this.workspace
                    .update(cx, |workspace, cx| {
                        let panes = workspace.panes();
                        let pane_with_unpinned_tab = panes.iter().find(|pane| {
                            if **pane == current_pane {
                                return false;
                            }
                            pane.read(cx).has_unpinned_tabs()
                        });
                        if let Some(pane) = pane_with_unpinned_tab {
                            pane.update(cx, |pane, cx| pane.activate_unpinned_tab(window, cx));
                        }
                    })
                    .ok();
            });

            return Task::ready(Ok(()));
        };

        let active_item_id = self.active_item_id();

        self.close_item_by_id(
            active_item_id,
            save_intent.unwrap_or(SaveIntent::Close),
            window,
            cx,
        )
    }

    pub fn close_item_by_id(
        &mut self,
        item_id_to_close: EntityId,
        save_intent: SaveIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.close_items(window, cx, save_intent, &move |view_id| {
            view_id == item_id_to_close
        })
    }

    pub fn close_items_for_workspace_path(
        &mut self,
        path: &WorkspacePath,
        save_intent: SaveIntent,
        close_pinned: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let pinned_item_ids = self.pinned_item_ids();
        let path = path.clone();
        let matching_item_ids: Vec<_> = self
            .items()
            .filter(|item| item.workspace_path(cx).as_ref() == Some(&path))
            .map(|item| item.item_id())
            .collect();
        self.close_items(window, cx, save_intent, &move |item_id| {
            matching_item_ids.contains(&item_id)
                && (close_pinned || !pinned_item_ids.contains(&item_id))
        })
    }

    pub fn close_other_items(
        &mut self,
        target_item_id: Option<EntityId>,
        save_intent: Option<SaveIntent>,
        close_pinned: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        if self.items.is_empty() {
            return Task::ready(Ok(()));
        }

        let active_item_id = match target_item_id {
            Some(result) => result,
            None => self.active_item_id(),
        };

        self.unpreview_item_if_preview(active_item_id);

        let pinned_item_ids = self.pinned_item_ids();

        self.close_items(
            window,
            cx,
            save_intent.unwrap_or(SaveIntent::Close),
            &move |item_id| {
                item_id != active_item_id && (close_pinned || !pinned_item_ids.contains(&item_id))
            },
        )
    }

    pub fn close_multibuffer_items(
        &mut self,
        save_intent: Option<SaveIntent>,
        close_pinned: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        if self.items.is_empty() {
            return Task::ready(Ok(()));
        }

        let pinned_item_ids = self.pinned_item_ids();
        let multibuffer_items = self.multibuffer_item_ids(cx);

        self.close_items(
            window,
            cx,
            save_intent.unwrap_or(SaveIntent::Close),
            &move |item_id| {
                (close_pinned || !pinned_item_ids.contains(&item_id))
                    && multibuffer_items.contains(&item_id)
            },
        )
    }

    pub fn close_clean_items(
        &mut self,
        close_pinned: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        if self.items.is_empty() {
            return Task::ready(Ok(()));
        }

        let clean_item_ids = self.clean_item_ids(cx);
        let pinned_item_ids = self.pinned_item_ids();

        self.close_items(window, cx, SaveIntent::Close, &move |item_id| {
            clean_item_ids.contains(&item_id)
                && (close_pinned || !pinned_item_ids.contains(&item_id))
        })
    }

    pub fn close_items_to_the_left_by_id(
        &mut self,
        item_id: Option<EntityId>,
        close_pinned: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.close_items_to_the_side_by_id(item_id, Side::Left, close_pinned, window, cx)
    }

    pub fn close_items_to_the_right_by_id(
        &mut self,
        item_id: Option<EntityId>,
        close_pinned: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.close_items_to_the_side_by_id(item_id, Side::Right, close_pinned, window, cx)
    }

    pub fn close_items_to_the_side_by_id(
        &mut self,
        item_id: Option<EntityId>,
        side: Side,
        close_pinned: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        if self.items.is_empty() {
            return Task::ready(Ok(()));
        }

        let item_id = item_id.unwrap_or_else(|| self.active_item_id());
        let to_the_side_item_ids = self.to_the_side_item_ids(item_id, side);
        let pinned_item_ids = self.pinned_item_ids();

        self.close_items(window, cx, SaveIntent::Close, &move |item_id| {
            to_the_side_item_ids.contains(&item_id)
                && (close_pinned || !pinned_item_ids.contains(&item_id))
        })
    }

    pub fn close_all_items(
        &mut self,
        save_intent: Option<SaveIntent>,
        close_pinned: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        if self.items.is_empty() {
            return Task::ready(Ok(()));
        }

        let pinned_item_ids = self.pinned_item_ids();

        self.close_items(
            window,
            cx,
            save_intent.unwrap_or(SaveIntent::Close),
            &|item_id| close_pinned || !pinned_item_ids.contains(&item_id),
        )
    }

    fn close_items_on_item_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.config.max_tabs.map(|m| m.get());
        let protect_active_item = false;
        self.close_items_to_target_count(target, protect_active_item, window, cx);
    }

    fn close_items_on_settings_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.config.max_tabs.map(|m| m.get() + 1);
        // The active item in this case is the settings file being edited,
        // which should be protected from being closed
        let protect_active_item = true;
        self.close_items_to_target_count(target, protect_active_item, window, cx);
    }

    fn close_items_to_target_count(
        &mut self,
        target_count: Option<usize>,
        protect_active_item: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target_count) = target_count else {
            return;
        };

        let mut index_list = Vec::new();
        let mut items_len = self.items_len();
        let mut indexes: HashMap<EntityId, usize> = HashMap::default();
        let active_ix = self.active_item_index();

        for (index, item) in self.items.iter().enumerate() {
            indexes.insert(item.item_id(), index);
        }

        // Close least recently used items to reach target count.
        // The target count is allowed to be exceeded, as we protect pinned
        // items, dirty items, and sometimes, the active item.
        for entry in self.activation_history.iter() {
            if items_len < target_count {
                break;
            }

            let Some(&index) = indexes.get(&entry.entity_id) else {
                continue;
            };

            if protect_active_item && index == active_ix {
                continue;
            }

            if let Some(true) = self.items.get(index).map(|item| item.is_dirty(cx)) {
                continue;
            }

            if self.is_tab_pinned(index) {
                continue;
            }

            index_list.push(index);
            items_len -= 1;
        }
        // The sort and reverse is necessary since we remove items
        // using their index position, hence removing from the end
        // of the list first to avoid changing indexes.
        index_list.sort_unstable();
        index_list
            .iter()
            .rev()
            .for_each(|&index| self._remove_item(index, false, false, None, window, cx));
    }

    // Usually when you close an item that has unsaved changes, we prompt you
    // to save it. That said, if you still have the buffer open in a different
    // pane we can close this one without fear of losing data.
    //
    // The original inspected per-project-item dirty flags; core has no
    // project-item granularity yet, so it approximates "the same singleton
    // path is open elsewhere" as "no data will be lost".
    pub fn skip_save_on_close(item: &dyn ItemHandle, workspace: &Workspace, cx: &App) -> bool {
        if !item.is_dirty(cx) {
            return true;
        }
        if item.buffer_kind(cx) != ItemBufferKind::Singleton {
            return false;
        }
        let Some(path) = item.workspace_path(cx) else {
            return false;
        };
        workspace.items(cx).any(|other| {
            other.item_id() != item.item_id()
                && other.buffer_kind(cx) == ItemBufferKind::Singleton
                && other.workspace_path(cx).as_ref() == Some(&path)
        })
    }

    pub fn file_names_for_prompt(
        items: &mut dyn Iterator<Item = &Box<dyn ItemHandle>>,
        cx: &App,
    ) -> String {
        let mut file_names = std::collections::BTreeSet::default();
        for item in items {
            if !item.is_dirty(cx) {
                continue;
            }
            let name = match item.workspace_path(cx) {
                Some(path) => path
                    .path
                    .file_name()
                    .map(|name| name.to_string())
                    .unwrap_or_else(|| path.path.to_string()),
                None => item.suggested_filename(cx).to_string(),
            };
            file_names.insert(name);
        }
        if file_names.len() > 6 {
            format!(
                "{}\n.. and {} more",
                file_names
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n"),
                file_names.len() - 5
            )
        } else {
            file_names.into_iter().collect::<Vec<_>>().join("\n")
        }
    }

    pub fn close_items(
        &self,
        window: &mut Window,
        cx: &mut Context<Pane>,
        mut save_intent: SaveIntent,
        should_close: &dyn Fn(EntityId) -> bool,
    ) -> Task<Result<()>> {
        // Find the items to close.
        let mut items_to_close = Vec::new();
        for item in &self.items {
            if should_close(item.item_id()) {
                items_to_close.push(item.boxed_clone());
            }
        }

        let active_item_id = self.active_item().map(|item| item.item_id());

        items_to_close.sort_by_key(|item| {
            let path = item.workspace_path(cx);
            // Put the currently active item at the end, because if the currently active item is not closed last
            // closing the currently active item will cause the focus to switch to another item
            // This will cause Zed to expand the content of the currently active item
            //
            // Beyond that sort in order of workspace path, with untitled items coming last.
            (active_item_id == Some(item.item_id()), path.is_none(), path)
        });

        let workspace = self.workspace.clone();
        let model = self.model.as_ref().map(|model| model.clone_boxed());
        cx.spawn_in(window, async move |pane, cx| {
            let dirty_items = workspace.update(cx, |workspace, cx| {
                items_to_close
                    .iter()
                    .filter(|item| {
                        item.is_dirty(cx) && !Self::skip_save_on_close(item.as_ref(), workspace, cx)
                    })
                    .map(|item| item.boxed_clone())
                    .collect::<Vec<_>>()
            })?;

            if save_intent == SaveIntent::Close && dirty_items.len() > 1 {
                let answer = pane.update_in(cx, |_pane, window, cx| {
                    let detail = Self::file_names_for_prompt(&mut dirty_items.iter(), cx);
                    window.prompt(
                        PromptLevel::Warning,
                        "Do you want to save changes to the following files?",
                        Some(&detail),
                        &["Save all", "Discard all", "Cancel"],
                        cx,
                    )
                })?;
                match answer.await {
                    Ok(0) => save_intent = SaveIntent::SaveAll,
                    Ok(1) => save_intent = SaveIntent::Skip,
                    Ok(2) => return Ok(()),
                    _ => {}
                }
            }

            for item_to_close in items_to_close {
                let mut should_close = true;
                let mut should_save = true;
                if save_intent == SaveIntent::Close {
                    workspace.update(cx, |workspace, cx| {
                        if Self::skip_save_on_close(item_to_close.as_ref(), workspace, cx) {
                            should_save = false;
                        }
                    })?;
                }

                if should_save {
                    let Some(pane_handle) = pane.upgrade() else {
                        return Ok(());
                    };
                    match Self::save_item(
                        model.as_ref().map(|model| model.clone_boxed()),
                        pane_handle,
                        &*item_to_close,
                        save_intent,
                        cx,
                    )
                    .await
                    {
                        Ok(success) => {
                            if !success {
                                should_close = false;
                            }
                        }
                        Err(err) => {
                            let answer = pane.update_in(cx, |_pane, window, cx| {
                                let detail = Self::file_names_for_prompt(
                                    &mut [&item_to_close].into_iter(),
                                    cx,
                                );
                                window.prompt(
                                    PromptLevel::Warning,
                                    &format!("Unable to save file: {err}"),
                                    Some(&detail),
                                    &["Close Without Saving", "Cancel"],
                                    cx,
                                )
                            })?;
                            match answer.await {
                                Ok(0) => {}
                                Ok(1..) | Err(_) => should_close = false,
                            }
                        }
                    }
                }

                // Remove the item from the pane.
                if should_close {
                    pane.update_in(cx, |pane, window, cx| {
                        pane.remove_item(
                            item_to_close.item_id(),
                            false,
                            pane.close_pane_if_empty,
                            window,
                            cx,
                        );
                    })
                    .ok();
                }
            }

            pane.update(cx, |_, cx| cx.notify()).ok();
            Ok(())
        })
    }

    pub fn take_active_item(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Box<dyn ItemHandle>> {
        let item = self.active_item()?;
        self.remove_item(item.item_id(), false, false, window, cx);
        Some(item)
    }

    pub fn remove_item(
        &mut self,
        item_id: EntityId,
        activate_pane: bool,
        close_pane_if_empty: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item_index) = self.index_for_item_id(item_id) else {
            return;
        };
        self._remove_item(
            item_index,
            activate_pane,
            close_pane_if_empty,
            None,
            window,
            cx,
        )
    }

    pub fn remove_item_and_focus_on_pane(
        &mut self,
        item_index: usize,
        activate_pane: bool,
        focus_on_pane_if_closed: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self._remove_item(
            item_index,
            activate_pane,
            true,
            Some(focus_on_pane_if_closed),
            window,
            cx,
        )
    }

    fn _remove_item(
        &mut self,
        item_index: usize,
        activate_pane: bool,
        close_pane_if_empty: bool,
        focus_on_pane_if_closed: Option<Entity<Pane>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let activate_on_close = self.config.activate_on_close;
        self.activation_history
            .retain(|entry| entry.entity_id != self.items[item_index].item_id());

        if self.is_tab_pinned(item_index) {
            self.pinned_tab_count -= 1;
        }
        if item_index == self.active_item_index {
            let left_neighbour_index = || item_index.min(self.items.len()).saturating_sub(1);
            let index_to_activate = match activate_on_close {
                ActivateOnClose::History => self
                    .activation_history
                    .pop()
                    .and_then(|last_activated_item| {
                        self.items.iter().enumerate().find_map(|(index, item)| {
                            (item.item_id() == last_activated_item.entity_id).then_some(index)
                        })
                    })
                    // We didn't have a valid activation history entry, so fallback
                    // to activating the item to the left
                    .unwrap_or_else(left_neighbour_index),
                ActivateOnClose::Neighbour => {
                    self.activation_history.pop();
                    if item_index + 1 < self.items.len() {
                        item_index + 1
                    } else {
                        item_index.saturating_sub(1)
                    }
                }
                ActivateOnClose::LeftNeighbour => {
                    self.activation_history.pop();
                    left_neighbour_index()
                }
            };

            let should_activate = activate_pane || self.has_focus(window, cx);
            if self.items.len() == 1 && should_activate {
                self.focus_handle.focus(window, cx);
            } else {
                self.activate_item(
                    index_to_activate,
                    should_activate,
                    should_activate,
                    window,
                    cx,
                );
            }
        }

        let item = self.items.remove(item_index);

        cx.emit(Event::RemovedItem {
            item: item.boxed_clone(),
        });
        if self.items.is_empty() {
            item.deactivated(window, cx);
            if close_pane_if_empty {
                cx.emit(Event::Remove {
                    focus_on_pane: focus_on_pane_if_closed,
                });
            }
        }

        if item_index < self.active_item_index {
            self.active_item_index -= 1;
        }

        let mode = self.nav_history.mode();
        self.nav_history.set_mode(NavigationMode::ClosingItem);
        item.deactivated(window, cx);
        item.on_removed(cx);
        self.nav_history.set_mode(mode);
        self.unpreview_item_if_preview(item.item_id());

        if let Some(path) = item.workspace_path(cx) {
            let abs_path = self
                .nav_history
                .path_for_item(item.item_id())
                .and_then(|(_, abs_path)| abs_path);
            self.nav_history
                .insert_path_for_item(item.item_id(), path, abs_path);
        } else {
            self.nav_history.remove_item(item.item_id());
        }

        if self.zoom_out_on_close && self.items.is_empty() && close_pane_if_empty && self.zoomed {
            cx.emit(Event::ZoomOut);
        }

        // Reflect the post-removal active item (or `None` when the pane emptied)
        // in the toolbar; the activate path above ran before the item was removed.
        self.update_toolbar(window, cx);

        cx.notify();
    }

    pub async fn save_item(
        model: Option<Box<dyn ModelHandle>>,
        pane: Entity<Pane>,
        item: &dyn ItemHandle,
        save_intent: SaveIntent,
        cx: &mut AsyncWindowContext,
    ) -> Result<bool> {
        const CONFLICT_MESSAGE: &str = "This file has changed on disk since you started editing it. Do you want to overwrite it?";

        const DELETED_MESSAGE: &str = "This file has been deleted on disk since you started editing it. Do you want to recreate it?";

        if save_intent == SaveIntent::Skip {
            let is_saveable_singleton = cx.update(|_window, cx| {
                item.can_save(cx) && item.buffer_kind(cx) == ItemBufferKind::Singleton
            })?;
            if is_saveable_singleton {
                let model = model.ok_or_else(no_model_error)?;
                pane.update_in(cx, |_, window, cx| item.reload(model, window, cx))?
                    .await
                    .log_err();
            }
            return Ok(true);
        };
        let Some(item_ix) = pane.read_with(cx, |pane, _| pane.index_for_item(item)) else {
            return Ok(true);
        };

        if (save_intent == SaveIntent::Save
            || save_intent == SaveIntent::FormatAndSave
            || save_intent == SaveIntent::SaveWithoutFormat)
            && cx.update(|_window, cx| item.capability(cx) != ItemCapability::ReadWrite)?
        {
            return Ok(true);
        }

        let (
            mut has_conflict,
            mut is_dirty,
            mut can_save,
            can_save_as,
            is_singleton,
            has_deleted_file,
        ) = cx.update(|_window, cx| {
            (
                item.has_conflict(cx),
                item.is_dirty(cx),
                item.can_save(cx),
                item.can_save_as(cx),
                item.buffer_kind(cx) == ItemBufferKind::Singleton,
                item.has_deleted_file(cx),
            )
        })?;

        // when saving a single buffer, we ignore whether or not it's dirty.
        if save_intent == SaveIntent::Save
            || save_intent == SaveIntent::FormatAndSave
            || save_intent == SaveIntent::SaveWithoutFormat
        {
            is_dirty = true;
        }

        if save_intent == SaveIntent::SaveAs {
            is_dirty = true;
            has_conflict = false;
            can_save = false;
        }

        if save_intent == SaveIntent::Overwrite {
            has_conflict = false;
        }

        let should_format = save_intent != SaveIntent::SaveWithoutFormat;
        let force_format = save_intent == SaveIntent::FormatAndSave;

        if has_conflict && can_save {
            if has_deleted_file && is_singleton {
                let answer = pane.update_in(cx, |pane, window, cx| {
                    pane.activate_item(item_ix, true, true, window, cx);
                    window.prompt(
                        PromptLevel::Warning,
                        DELETED_MESSAGE,
                        None,
                        &["Save", "Close", "Cancel"],
                        cx,
                    )
                })?;
                match answer.await {
                    Ok(0) => {
                        let model = model
                            .as_ref()
                            .map(|model| model.clone_boxed())
                            .ok_or_else(no_model_error)?;
                        pane.update_in(cx, |_, window, cx| {
                            item.save(
                                model,
                                SaveOptions {
                                    format: should_format,
                                    force_format,
                                    autosave: false,
                                },
                                window,
                                cx,
                            )
                        })?
                        .await?
                    }
                    Ok(1) => {
                        pane.update_in(cx, |pane, window, cx| {
                            pane.remove_item(item.item_id(), false, true, window, cx)
                        })?;
                    }
                    _ => return Ok(false),
                }
                return Ok(true);
            } else {
                let answer = pane.update_in(cx, |pane, window, cx| {
                    pane.activate_item(item_ix, true, true, window, cx);
                    window.prompt(
                        PromptLevel::Warning,
                        CONFLICT_MESSAGE,
                        None,
                        &["Overwrite", "Discard Edits", "Cancel"],
                        cx,
                    )
                })?;
                match answer.await {
                    Ok(0) => {
                        let model = model
                            .as_ref()
                            .map(|model| model.clone_boxed())
                            .ok_or_else(no_model_error)?;
                        pane.update_in(cx, |_, window, cx| {
                            item.save(
                                model,
                                SaveOptions {
                                    format: should_format,
                                    force_format,
                                    autosave: false,
                                },
                                window,
                                cx,
                            )
                        })?
                        .await?
                    }
                    Ok(1) => {
                        let model = model
                            .as_ref()
                            .map(|model| model.clone_boxed())
                            .ok_or_else(no_model_error)?;
                        pane.update_in(cx, |_, window, cx| item.reload(model, window, cx))?
                            .await?
                    }
                    _ => return Ok(false),
                }
            }
        } else if is_dirty && (can_save || can_save_as) {
            if save_intent == SaveIntent::Close {
                let will_autosave = cx.update(|_window, cx| {
                    item.can_autosave(cx)
                        && pane.read_with(cx, |pane, _| pane.config.autosave_should_save_on_close)
                })?;
                if !will_autosave {
                    let item_id = item.item_id();
                    let answer_task = pane.update_in(cx, |pane, window, cx| {
                        if pane.save_modals_spawned.insert(item_id) {
                            pane.activate_item(item_ix, true, true, window, cx);
                            let prompt = dirty_message_for(item.workspace_path(cx), item, cx);
                            Some(window.prompt(
                                PromptLevel::Warning,
                                &prompt,
                                None,
                                &["Save", "Don't Save", "Cancel"],
                                cx,
                            ))
                        } else {
                            None
                        }
                    })?;
                    if let Some(answer_task) = answer_task {
                        let answer = answer_task.await;
                        pane.update(cx, |pane, _| {
                            if !pane.save_modals_spawned.remove(&item_id) {
                                log::error!(
                                    "save modal was not present in spawned modals after awaiting for its answer"
                                )
                            }
                        });
                        match answer {
                            Ok(0) => {}
                            Ok(1) => {
                                // Don't save this file - reload from disk to discard changes
                                pane.update_in(cx, |pane, _window, cx| {
                                    if pane.is_tab_pinned(item_ix) && !item.can_save(cx) {
                                        pane.pinned_tab_count -= 1;
                                    }
                                })
                                .log_err();
                                if can_save && is_singleton {
                                    let Some(model) =
                                        model.as_ref().map(|model| model.clone_boxed())
                                    else {
                                        return Err(no_model_error());
                                    };
                                    pane.update_in(cx, |_, window, cx| {
                                        item.reload(model, window, cx)
                                    })?
                                    .await
                                    .log_err();
                                }
                                return Ok(true);
                            }
                            _ => return Ok(false), // Cancel
                        }
                    } else {
                        return Ok(false);
                    }
                }
            }

            if can_save {
                let Some(model) = model.as_ref().map(|model| model.clone_boxed()) else {
                    return Err(no_model_error());
                };
                pane.update_in(cx, |pane, window, cx| {
                    pane.unpreview_item_if_preview(item.item_id());
                    item.save(
                        model,
                        SaveOptions {
                            format: should_format,
                            force_format,
                            autosave: false,
                        },
                        window,
                        cx,
                    )
                })?
                .await?;
            } else if can_save_as && is_singleton {
                // Choosing a new path needs the OpenProtocol interface
                // (Phase 3): the original asked the workspace to prompt for a
                // new path via DirectoryLister. Until that seam lands, a
                // save-as-close is treated as "Cancel" rather than losing the
                // dirty buffer silently.
                return Ok(false);
            }
        }

        Ok(pane.update(cx, |_, cx| {
            cx.emit(Event::UserSavedItem {
                item: item.downgrade_item(),
                save_intent,
            });
            true
        }))
    }

    pub fn autosave_item(
        item: &dyn ItemHandle,
        model: Box<dyn ModelHandle>,
        autosave_should_save_on_close: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        // The original derived `format` from the autosave setting being
        // immediate (not AfterDelay); core receives the resolved boolean.
        let format = autosave_should_save_on_close;
        if item.can_autosave(cx) {
            item.save(
                model,
                SaveOptions {
                    format,
                    force_format: false,
                    autosave: true,
                },
                window,
                cx,
            )
        } else {
            Task::ready(Ok(()))
        }
    }

    pub fn focus_active_item(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(active_item) = self.active_item() {
            let focus_handle = active_item.item_focus_handle(cx);
            window.focus(&focus_handle, cx);
        }
    }

    pub fn split(
        &mut self,
        direction: SplitDirection,
        mode: SplitMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.items.len() <= 1 && mode == SplitMode::MovePane {
            // MovePane with only one pane present behaves like a SplitEmpty in the opposite direction
            let active_item = self.active_item();
            cx.emit(Event::Split {
                direction: direction.opposite(),
                mode: SplitMode::EmptyPane,
            });
            // ensure that we focus the moved pane
            // in this case we know that the window is the same as the active_item
            if let Some(active_item) = active_item {
                cx.defer_in(window, move |_, window, cx| {
                    let focus_handle = active_item.item_focus_handle(cx);
                    window.focus(&focus_handle, cx);
                });
            }
        } else {
            cx.emit(Event::Split { direction, mode });
        }
    }

    pub fn handle_deleted_model_entry(
        &mut self,
        entry_id: ModelEntryId,
        window: &mut Window,
        cx: &mut Context<Pane>,
    ) -> Option<()> {
        let item_id = self.items.iter().find_map(|item| {
            if item.buffer_kind(cx) == ItemBufferKind::Singleton
                && item.entry_ids(cx).as_slice() == [entry_id]
            {
                Some(item.item_id())
            } else {
                None
            }
        })?;

        self.remove_item(item_id, false, true, window, cx);
        self.nav_history.remove_item(item_id);

        Some(())
    }

    pub fn toggle_pin_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return;
        }
        let active_tab_ix = self.active_item_index();
        if self.is_tab_pinned(active_tab_ix) {
            self.unpin_tab_at(active_tab_ix, window, cx);
        } else {
            self.pin_tab_at(active_tab_ix, window, cx);
        }
    }

    pub fn unpin_all_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return;
        }

        let pinned_item_ids = self.pinned_item_ids().into_iter().rev();

        for pinned_item_id in pinned_item_ids {
            if let Some(ix) = self.index_for_item_id(pinned_item_id) {
                self.unpin_tab_at(ix, window, cx);
            }
        }
    }

    pub fn pin_tab_at(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.change_tab_pin_state(ix, PinOperation::Pin, window, cx);
    }

    pub fn unpin_tab_at(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.change_tab_pin_state(ix, PinOperation::Unpin, window, cx);
    }

    pub(crate) fn change_tab_pin_state(
        &mut self,
        ix: usize,
        operation: PinOperation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        maybe!({
            let pane = cx.entity();

            let destination_index = match operation {
                PinOperation::Pin => self.pinned_tab_count.min(ix),
                PinOperation::Unpin => self.pinned_tab_count.checked_sub(1)?,
            };

            let id = self.item_for_index(ix)?.item_id();
            let should_activate = ix == self.active_item_index;

            if matches!(operation, PinOperation::Pin) {
                self.unpreview_item_if_preview(id);
            }

            match operation {
                PinOperation::Pin => self.pinned_tab_count += 1,
                PinOperation::Unpin => self.pinned_tab_count -= 1,
            }

            if ix == destination_index {
                cx.notify();
            } else {
                // Defer the reorder to the next cycle via the window so the
                // `move_item` below runs with no entity locked: it reads and
                // updates this pane and re-enters the workspace through pane
                // events. Deferring on the pane's own context would re-enter
                // this update, and on the workspace's would re-enter there.
                window.defer(cx, move |window, cx| {
                    move_item(
                        &pane,
                        &pane,
                        id,
                        destination_index,
                        should_activate,
                        window,
                        cx,
                    );
                });
            }

            let event = match operation {
                PinOperation::Pin => Event::ItemPinned,
                PinOperation::Unpin => Event::ItemUnpinned,
            };

            cx.emit(event);

            Some(())
        });
    }

    pub fn is_tab_pinned(&self, ix: usize) -> bool {
        self.pinned_tab_count > ix
    }

    fn has_unpinned_tabs(&self) -> bool {
        self.pinned_tab_count < self.items.len()
    }

    fn activate_unpinned_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return;
        }
        let Some(index) = self
            .items()
            .enumerate()
            .find_map(|(index, _item)| (!self.is_tab_pinned(index)).then_some(index))
        else {
            return;
        };
        self.activate_item(index, true, true, window, cx);
    }

    fn pinned_item_ids(&self) -> Vec<EntityId> {
        self.items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                if self.is_tab_pinned(index) {
                    return Some(item.item_id());
                }

                None
            })
            .collect()
    }

    fn clean_item_ids(&self, cx: &App) -> Vec<EntityId> {
        self.items()
            .filter_map(|item| {
                if !item.is_dirty(cx) {
                    return Some(item.item_id());
                }

                None
            })
            .collect()
    }

    fn to_the_side_item_ids(&self, item_id: EntityId, side: Side) -> Vec<EntityId> {
        match side {
            Side::Left => self
                .items()
                .take_while(|item| item.item_id() != item_id)
                .map(|item| item.item_id())
                .collect(),
            Side::Right => self
                .items()
                .rev()
                .take_while(|item| item.item_id() != item_id)
                .map(|item| item.item_id())
                .collect(),
        }
    }

    fn multibuffer_item_ids(&self, cx: &App) -> Vec<EntityId> {
        self.items()
            .filter(|item| item.buffer_kind(cx) == ItemBufferKind::Multibuffer)
            .map(|item| item.item_id())
            .collect()
    }
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus_handle = self.focus_handle(cx);

        let tab_bar = self.render_tab_bar(window, cx);

        let content = match self.active_item() {
            Some(item) => item.to_any_view().into_any_element(),
            None => div().child("No item open").into_any_element(),
        };

        div()
            .id("pane-root")
            .track_focus(&focus_handle)
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .on_action(cx.listener(|this, _: &ActivateNextItem, window, cx| {
                this.cycle_active_item(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ActivatePrevItem, window, cx| {
                this.cycle_active_item(-1, window, cx);
            }))
            .on_action(cx.listener(Self::handle_close_active_item))
            .children(tab_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(content),
            )
    }
}

impl Pane {
    /// Moves the active tab by `delta` positions, wrapping around both ends.
    fn cycle_active_item(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.items_len();
        if count < 2 {
            return;
        }
        let count = count as isize;
        let next = (self.active_item_index as isize + delta).rem_euclid(count) as usize;
        self.activate_item(next, true, true, window, cx);
    }

    /// Handles `CloseActiveItem` (Ctrl-W) by running the zed-port close flow
    /// with the plain close intent.
    fn handle_close_active_item(
        &mut self,
        _: &CloseActiveItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_active_item(Some(SaveIntent::Close), false, window, cx)
            .detach_and_log_err(cx);
    }

    /// The SharedString identity an item carries through ely's tab callbacks;
    /// the format is the contract between the strip and these handlers.
    pub fn tab_id(item_id: EntityId) -> SharedString {
        SharedString::from(format!("{item_id:?}"))
    }

    fn index_for_tab_id(&self, id: &SharedString) -> Option<usize> {
        self.items
            .iter()
            .position(|item| Self::tab_id(item.item_id()) == *id)
    }

    fn activate_tab_id(&mut self, id: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.index_for_tab_id(id) {
            self.activate_item(index, true, true, window, cx);
        }
    }

    /// Closes the item whose rendered tab carries `id` (ely's `on_close`).
    pub fn close_tab_id(&mut self, id: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.index_for_tab_id(id) {
            let item_id = self.items[index].item_id();
            self.close_item_by_id(item_id, SaveIntent::Close, window, cx)
                .detach_and_log_err(cx);
        }
    }

    /// Repositions a dragged tab, keeping the active slot pointing at the
    /// same item without re-running the activation fanfare (history and
    /// toolbar follow activation, not layout).
    pub fn move_item_within_pane(
        &mut self,
        from: usize,
        to: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if from == to || from >= self.items.len() || to >= self.items.len() {
            return;
        }
        let item = self.items.remove(from);
        self.items.insert(to, item);
        let active = self.active_item_index;
        self.active_item_index = if active == from {
            to
        } else if from < active && to >= active {
            active - 1
        } else if from > active && to <= active {
            active + 1
        } else {
            active
        };
        cx.notify();
    }

    /// The pane's tab strip, drawn with `ui::components::EditorTabs` (the
    /// ely port: select, close, dirty dot, preview italics, drag-to-reorder).
    /// Hidden entirely for document-window panes; the toolbar is deliberately
    /// not rendered here — the assembly surfaces the active pane's toolbar at
    /// window level so the row follows focus across splits. The trailing "+"
    /// requests a new tab.
    fn render_tab_bar(&self, _window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.should_display_tab_bar {
            return None;
        }

        let pane_id = cx.entity().entity_id();
        let this = cx.entity();
        let active_id = self
            .items
            .get(self.active_item_index)
            .map(|item| Self::tab_id(item.item_id()));
        let tabs = self
            .items()
            .enumerate()
            .map(|(ix, item)| {
                let name = item.tab_content_text(ix, cx);
                EditorTab::new(Self::tab_id(item.item_id()), name)
                    .dirty(item.is_dirty(cx))
                    .preview(self.preview_item_id == Some(item.item_id()))
            })
            .collect::<Vec<_>>();

        // The strip owns its scroll and follows the selected tab; the
        // trailing "+" sits beside it on a strip-colored rail. The rail reads
        // the gpui-kit status-bar token — the same background the EditorTabs
        // strip paints — so the whole row is one color (the ely `sunken` this
        // wrapper used before is a different value).
        let theme = cx.theme();
        let app: &App = cx;
        let rail_bg = gpui_kit::component::ActiveTheme::theme(app).tokens.status_bar;
        Some(
            div()
                .flex()
                .items_center()
                .w_full()
                .bg(rail_bg)
                .border_b_1()
                .border_color(theme.colors.border)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            EditorTabs::new(SharedString::from(format!("pane-tabs-{pane_id}")), tabs)
                                .when_some(active_id, |strip, id| strip.selected(id))
                                .on_select({
                                    let this = this.clone();
                                    move |id, window, cx| {
                                        this.update(cx, |pane, cx| {
                                            pane.activate_tab_id(id, window, cx)
                                        })
                                    }
                                })
                                .on_close({
                                    let this = this.clone();
                                    move |id, window, cx| {
                                        this.update(cx, |pane, cx| pane.close_tab_id(id, window, cx))
                                    }
                                })
                                .on_reorder({
                                    let this = this.clone();
                                    move |from, to, window, cx| {
                                        this.update(cx, |pane, cx| {
                                            pane.move_item_within_pane(from, to, window, cx)
                                        })
                                    }
                                }),
                        ),
                )
                .child(
                    div().flex_none().px_1().child(
                        IconButton::new(("pane-new-tab", pane_id), ElyIconName::Plus)
                            .size(ControlSize::Sm)
                            .on_click(move |_, _, cx| {
                                this.update(cx, |_, cx| cx.emit(Event::NewTabRequested));
                            }),
                    ),
                )
                .into_any_element(),
        )
    }
}

fn no_model_error() -> anyhow::Error {
    anyhow!("cannot save an item without a workspace model")
}

fn dirty_message_for(path: Option<WorkspacePath>, item: &dyn ItemHandle, cx: &App) -> String {
    // The original rendered the project-relative path with the model's path
    // style; core falls back to the suggested filename when no path exists.
    let display = path.as_ref().and_then(|path| {
        let text = path.path.to_string();
        if text.is_empty() { None } else { Some(text) }
    });
    match display {
        Some(path) => {
            let path = truncate_and_remove_front(&path, 80);
            format!(
                "{} contains unsaved edits. Do you want to save it?",
                MarkdownInlineCode(path.as_str())
            )
        }
        None => {
            let name: SharedString = item.suggested_filename(cx);
            if name.is_empty() || name == "untitled" {
                "This buffer contains unsaved edits. Do you want to save it?".to_string()
            } else {
                format!(
                    "{} contains unsaved edits. Do you want to save it?",
                    MarkdownInlineCode(name.as_ref())
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WorkspaceModel;
    use crate::item::{Item, ItemEvent};
    use gpui::{IntoElement, TestAppContext, VisualTestContext, div};
    use std::{cell::Cell, rc::Rc};

    struct ToyModel;

    impl WorkspaceModel for ToyModel {
        fn roots(&self, _cx: &App) -> Vec<u64> {
            vec![1]
        }

        fn resolve_abs_path(
            &self,
            _abs_path: &std::path::Path,
            _cx: &App,
        ) -> Option<WorkspacePath> {
            None
        }
    }

    struct WindowHost;

    impl Render for WindowHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    struct TestItem {
        focus_handle: FocusHandle,
        name: SharedString,
    }

    impl TestItem {
        fn new(name: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
            Self {
                focus_handle: cx.focus_handle(),
                name: name.into(),
            }
        }
    }

    impl Focusable for TestItem {
        fn focus_handle(&self, _cx: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl EventEmitter<ItemEvent> for TestItem {}

    impl Render for TestItem {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            // Tracked, like every real item: an untracked focus handle never
            // lands in the rendered frame, so dispatched actions cannot
            // anchor on it and bubble to the pane.
            div().track_focus(&self.focus_handle)
        }
    }

    impl Item for TestItem {
        type Event = ItemEvent;

        fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
            self.name.clone()
        }

        fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
            f(event.clone());
        }

        // `can_save` and `is_dirty` stay at their false defaults so closing an
        // item never routes through a save prompt during these tests.
        fn save(
            &mut self,
            _model: Box<dyn ModelHandle>,
            _options: SaveOptions,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> Task<anyhow::Result<()>> {
            Task::ready(Ok(()))
        }

        fn save_as(
            &mut self,
            _model: Box<dyn ModelHandle>,
            _path: WorkspacePath,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> Task<anyhow::Result<()>> {
            Task::ready(Ok(()))
        }
    }

    fn build_workspace(window_cx: &mut VisualTestContext) -> Entity<Workspace> {
        let model = window_cx.update(|_window, cx| cx.new(|_| ToyModel));
        window_cx.update(|window, cx| {
            let model: Box<dyn ModelHandle> = Box::new(model.clone());
            cx.new(|cx| {
                Workspace::new(
                    Some(model),
                    PaneConfig {
                        preview_tabs_enabled: false,
                        ..Default::default()
                    },
                    window,
                    cx,
                )
            })
        })
    }

    fn add_item(
        window_cx: &mut VisualTestContext,
        pane: &Entity<Pane>,
        name: &'static str,
    ) -> Entity<TestItem> {
        let item = window_cx.update(|_window, cx| cx.new(|cx| TestItem::new(name, cx)));
        pane.update_in(window_cx, |pane, window, cx| {
            pane.add_item(Box::new(item.clone()), true, true, None, window, cx)
        });
        item
    }

    fn tab_texts(pane: &Entity<Pane>, window_cx: &mut VisualTestContext) -> Vec<SharedString> {
        window_cx.update(|_window, cx| {
            pane.read(cx)
                .items()
                .map(|item| item.tab_content_text(0, cx))
                .collect()
        })
    }

    fn active_text(pane: &Entity<Pane>, window_cx: &mut VisualTestContext) -> Option<SharedString> {
        window_cx.update(|_window, cx| {
            pane.read(cx)
                .active_item()
                .map(|item| item.tab_content_text(0, cx))
        })
    }

    #[gpui::test]
    async fn add_and_activate_items(cx: &mut TestAppContext) {
        let (_host, window_cx) = cx.add_window_view(|_window, _cx| WindowHost);
        let workspace = build_workspace(window_cx);
        let pane = window_cx.update(|_window, cx| workspace.read(cx).active_pane().clone());

        add_item(window_cx, &pane, "a");
        add_item(window_cx, &pane, "b");

        assert_eq!(
            tab_texts(&pane, window_cx),
            vec![SharedString::from("a"), SharedString::from("b")]
        );
        assert_eq!(active_text(&pane, window_cx).as_deref(), Some("b"));

        pane.update_in(window_cx, |pane, window, cx| {
            pane.activate_item(0, true, true, window, cx)
        });
        assert_eq!(active_text(&pane, window_cx).as_deref(), Some("a"));
    }

    #[gpui::test]
    async fn item_events_reach_the_pane(cx: &mut TestAppContext) {
        let (_host, window_cx) = cx.add_window_view(|_window, _cx| WindowHost);
        let workspace = build_workspace(window_cx);
        let pane = window_cx.update(|_window, cx| workspace.read(cx).active_pane().clone());

        let item = add_item(window_cx, &pane, "a");

        // The generic `ItemHandle::added_to_pane` subscription registers the
        // item→pane mapping (upstream shape).
        window_cx.update(|_window, cx| {
            assert!(
                workspace.read(cx).panes_by_item.contains_key(&item.entity_id()),
                "adding an item must register panes_by_item"
            );
        });

        // `UpdateTab` must reach the pane and notify it: the tab strip reads
        // the item's dirty state and title during its own render.
        let notified = Rc::new(Cell::new(false));
        let flag = notified.clone();
        let _observer = window_cx.update(|_window, cx| {
            cx.observe(&pane, move |_, _| flag.set(true))
        });

        item.update(window_cx, |_, cx| cx.emit(ItemEvent::UpdateTab));
        window_cx.run_until_parked();
        assert!(notified.get(), "UpdateTab must notify the pane");
    }

    #[gpui::test]
    async fn close_item_removes_it_and_reactivates_neighbor(cx: &mut TestAppContext) {
        let (_host, window_cx) = cx.add_window_view(|_window, _cx| WindowHost);
        let workspace = build_workspace(window_cx);
        let pane = window_cx.update(|_window, cx| workspace.read(cx).active_pane().clone());

        let _a = add_item(window_cx, &pane, "a");
        let b = add_item(window_cx, &pane, "b");

        let task = pane.update_in(window_cx, |pane, window, cx| {
            pane.close_item_by_id(b.entity_id(), SaveIntent::Close, window, cx)
        });
        task.await.unwrap();
        window_cx.run_until_parked();

        assert_eq!(tab_texts(&pane, window_cx), vec![SharedString::from("a")]);
        assert_eq!(active_text(&pane, window_cx).as_deref(), Some("a"));
    }

    #[gpui::test]
    async fn closing_through_the_tab_id_removes_the_item(cx: &mut TestAppContext) {
        // The ely tab strip's on_close lands here: the strip hands back the
        // item's id formatted by `tab_id`, and the pane must resolve it back
        // to the item and run the regular close flow.
        let (_host, window_cx) = cx.add_window_view(|_window, _cx| WindowHost);
        let workspace = build_workspace(window_cx);
        let pane = window_cx.update(|_window, cx| workspace.read(cx).active_pane().clone());

        let a = add_item(window_cx, &pane, "a");
        add_item(window_cx, &pane, "b");

        let tab_id = Pane::tab_id(a.entity_id());
        assert_eq!(
            pane.read_with(window_cx, |pane, _| pane.index_for_tab_id(&tab_id)),
            Some(0),
            "the rendered tab id resolves back to its item"
        );

        pane.update_in(window_cx, |pane, window, cx| {
            pane.close_tab_id(&tab_id, window, cx)
        });
        window_cx.run_until_parked();

        assert_eq!(tab_texts(&pane, window_cx), vec![SharedString::from("b")]);
        assert_eq!(active_text(&pane, window_cx).as_deref(), Some("b"));
    }

    #[gpui::test]
    async fn close_active_item_action_closes_the_focused_tab(cx: &mut TestAppContext) {
        // Ctrl-W binds to CloseActiveItem; the focused item bubbles the
        // action to the pane, which closes the active tab. Dispatch walks
        // the rendered frame, so the workspace must mount and draw once —
        // and the chrome plus the strip draw through both libraries, whose
        // theme globals must exist.
        cx.update(gpui_kit::component::theme::init);
        cx.update(ely_core::init_for_tests);
        let (workspace, window_cx) = cx.add_window_view(|window, cx| {
            Workspace::new(None, PaneConfig::default(), window, cx)
        });
        let pane = window_cx.update(|_window, cx| workspace.read(cx).active_pane().clone());

        add_item(window_cx, &pane, "a");
        add_item(window_cx, &pane, "b");

        window_cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(
                window.focused(cx).is_some(),
                "the active item holds focus after add"
            );
            let pane_focus = pane.read(cx).focus_handle(cx);
            assert!(
                pane_focus.contains_focused(window, cx),
                "focus sits inside the pane subtree"
            );
        });
        window_cx.dispatch_action(CloseActiveItem);
        window_cx.run_until_parked();

        assert_eq!(tab_texts(&pane, window_cx), vec![SharedString::from("a")]);
        assert_eq!(active_text(&pane, window_cx).as_deref(), Some("a"));
    }

    #[gpui::test]
    async fn split_pane_adds_adjacent_pane(cx: &mut TestAppContext) {
        let (_host, window_cx) = cx.add_window_view(|_window, _cx| WindowHost);
        let workspace = build_workspace(window_cx);
        let pane = window_cx.update(|_window, cx| workspace.read(cx).active_pane().clone());
        add_item(window_cx, &pane, "a");

        let new_pane = workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.split_pane(pane.clone(), SplitDirection::Right, window, cx)
        });
        window_cx.run_until_parked();

        assert_eq!(
            window_cx.update(|_window, cx| workspace.read(cx).panes().len()),
            2
        );
        // The split source keeps its item; the new pane starts empty.
        assert_eq!(tab_texts(&pane, window_cx), vec![SharedString::from("a")]);
        assert_eq!(tab_texts(&new_pane, window_cx), Vec::<SharedString>::new());
    }

    #[gpui::test]
    async fn pin_tab_moves_item_to_front_and_unpins(cx: &mut TestAppContext) {
        let (_host, window_cx) = cx.add_window_view(|_window, _cx| WindowHost);
        let workspace = build_workspace(window_cx);
        let pane = window_cx.update(|_window, cx| workspace.read(cx).active_pane().clone());

        add_item(window_cx, &pane, "a");
        add_item(window_cx, &pane, "b");

        pane.update_in(window_cx, |pane, window, cx| pane.pin_tab_at(1, window, cx));
        // Pinning reorders via `cx.defer_in`, so flush deferred work first.
        window_cx.run_until_parked();

        assert_eq!(
            tab_texts(&pane, window_cx),
            vec![SharedString::from("b"), SharedString::from("a")]
        );
        assert!(window_cx.update(|_window, cx| pane.read(cx).is_tab_pinned(0)));
        assert!(!window_cx.update(|_window, cx| pane.read(cx).is_tab_pinned(1)));

        pane.update_in(window_cx, |pane, window, cx| {
            pane.unpin_tab_at(0, window, cx)
        });
        window_cx.run_until_parked();

        assert!(!window_cx.update(|_window, cx| pane.read(cx).is_tab_pinned(0)));
    }

    #[gpui::test]
    async fn zoom_toggles_pane_and_workspace(cx: &mut TestAppContext) {
        let (_host, window_cx) = cx.add_window_view(|_window, _cx| WindowHost);
        let workspace = build_workspace(window_cx);
        let pane = window_cx.update(|_window, cx| workspace.read(cx).active_pane().clone());
        add_item(window_cx, &pane, "a");

        pane.update_in(window_cx, |pane, window, cx| pane.toggle_zoom(window, cx));
        window_cx.run_until_parked();

        assert!(window_cx.update(|_window, cx| pane.read(cx).is_zoomed()));
        assert_eq!(
            window_cx.update(|_window, cx| workspace
                .read(cx)
                .zoomed_pane()
                .map(|zoomed| zoomed.entity_id())),
            Some(pane.entity_id())
        );

        pane.update_in(window_cx, |pane, window, cx| pane.toggle_zoom(window, cx));
        window_cx.run_until_parked();

        assert!(!window_cx.update(|_window, cx| pane.read(cx).is_zoomed()));
        assert!(
            window_cx
                .update(|_window, cx| workspace.read(cx).zoomed_pane())
                .is_none()
        );
    }

    #[gpui::test]
    async fn item_and_pane_lookup_helpers(cx: &mut TestAppContext) {
        let (_host, window_cx) = cx.add_window_view(|_window, _cx| WindowHost);
        let workspace = build_workspace(window_cx);
        let first_pane = window_cx.update(|_window, cx| workspace.read(cx).active_pane().clone());
        let _item_a = add_item(window_cx, &first_pane, "a");

        let second_pane = workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.split_pane(first_pane.clone(), SplitDirection::Right, window, cx)
        });
        let item_b = add_item(window_cx, &second_pane, "b");

        window_cx.update(|_window, cx| {
            let workspace = workspace.read(cx);
            assert_eq!(
                workspace
                    .pane_for_entity_id(first_pane.entity_id())
                    .map(|pane| pane.entity_id()),
                Some(first_pane.entity_id())
            );
            assert_eq!(
                workspace
                    .pane_for_entity_id(second_pane.entity_id())
                    .map(|pane| pane.entity_id()),
                Some(second_pane.entity_id())
            );
            assert!(
                workspace
                    .pane_for_entity_id(gpui::EntityId::from(u64::MAX))
                    .is_none()
            );
            // `item_of_type` returns the highest-id (most recently created) item.
            assert_eq!(
                workspace
                    .item_of_type::<TestItem>(cx)
                    .map(|item| item.entity_id()),
                Some(item_b.entity_id())
            );
            // Fresh panes opt out of nav history, so there is nowhere to go back or forward.
            assert!(!first_pane.read(cx).can_navigate_backward());
            assert!(!first_pane.read(cx).can_navigate_forward());
        });

        window_cx.update(|_window, cx| {
            workspace.update(cx, |workspace, cx| workspace.reset_pane_sizes(cx))
        });

        let moved = window_cx.update(|_window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.move_pane_to_border(SplitDirection::Left, cx)
            })
        });
        assert!(moved.is_ok());
        assert!(
            moved.unwrap(),
            "the focused pane is the rightmost one, so moving it toward the left border reorders the tree"
        );
        window_cx.update(|_window, cx| {
            assert_eq!(
                workspace.read(cx).panes().len(),
                2,
                "the split tree keeps both panes"
            );
        });
    }

    #[gpui::test]
    async fn centered_layout_toggles_and_is_idempotent(cx: &mut TestAppContext) {
        let (_host, window_cx) = cx.add_window_view(|_window, _cx| WindowHost);
        let workspace = build_workspace(window_cx);
        assert!(!window_cx.update(|_window, cx| workspace.read(cx).centered_layout()));

        window_cx.update(|_window, cx| {
            workspace.update(cx, |workspace, cx| workspace.toggle_centered_layout(cx))
        });
        assert!(window_cx.update(|_window, cx| workspace.read(cx).centered_layout()));

        // Setting the value it already holds must not flip it (the change event
        // only fires on a real transition, so persistence isn't churned).
        window_cx.update(|_window, cx| {
            workspace.update(cx, |workspace, cx| workspace.set_centered_layout(true, cx))
        });
        assert!(window_cx.update(|_window, cx| workspace.read(cx).centered_layout()));

        window_cx.update(|_window, cx| {
            workspace.update(cx, |workspace, cx| workspace.toggle_centered_layout(cx))
        });
        assert!(!window_cx.update(|_window, cx| workspace.read(cx).centered_layout()));
    }
}

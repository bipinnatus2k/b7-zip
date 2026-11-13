//! Core `Workspace` entity: pane-group management, the three docks,
//! active-pane tracking, zoom state, and the pane-event glue, with no
//! application services.
//!
//! Deliberate deviations from the original `workspace::Workspace` (each is a
//! seam that a later phase replaces):
//!   * `serialize_workspace` / dock position + panel-size persistence are
//!     omitted (LayoutStore interface, Phase 3); `capture_dock_state` /
//!     `set_dock_structure` provide the same state machine on neutral
//!     `DockStructure` values for that phase to drive.
//!   * The `SettingsStore` observers the original installed for panels
//!     (position moves, default-size changes) become the explicit
//!     `handle_panel_position_changed` / `handle_panel_default_size_changed`
//!     seams the assembly layer calls when its settings change.
//!   * collab concerns (`unfollow_in_pane`, `update_active_view_for_followers`,
//!     `last_leaders_by_pane`, dock leader borders) live in the future
//!     workspace-collab crate.
//!   * `active_item_path_changed` (search/serialization input) is deferred.
//!   * Navigation-history back/forward/reopen live here, but reopening an item
//!     that has already been closed needs the project layer, so it is routed
//!     through the [`ItemOpener`] seam the assembly layer installs. Without an
//!     opener, navigation only activates items still present in the pane.
//!   * The title bar and status bar (and the notifications that drive them)
//!     are not part of `render` yet; the original docks its panels into the
//!     frame those pieces build. The toast overlay *is* rendered, but core owns
//!     only the [`ToastLayer`] container — concrete toast views come from the
//!     assembly layer.
//!   * `add_panel` skips the original's `on_focus_in` deferred-save flush
//!     (a center-pane close feature core does not model yet).

use std::borrow::Cow;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use anyhow::Context as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AnyEntity, AnyView, AnyWeakView, App, AppContext as _, Axis, Bounds, Context, Div,
    DragMoveEvent, Entity, EntityId, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement as _, Pixels, Point, Render, Size, Stateful,
    StatefulInteractiveElement, Styled as _, Subscription, Task, WeakEntity, Window, canvas, div,
    px, relative,
};
use gpui_kit::base::h_flex;
use gpui_kit::component::ActiveTheme;
use util::ResultExt as _;

use crate::dock::{
    DOCK_BORDER, Dock, DockData, DockStructure, DraggedDock, Event as DockEvent, PanelHandle,
    RESIZE_HANDLE_SIZE, ToggleBottomDock, ToggleLeftDock, ToggleRightDock,
};
use crate::item::{Item, ItemHandle, SaveIntent, WeakItemHandle};
use crate::modal_layer::ModalLayer;
use crate::nav_history::{NavHistory, NavigationEntry, NavigationMode};
use crate::pane::{self, Pane};
use crate::pane_group::{ActivePaneDecorator, PaneGroup, PaneLeaderDecorator, PaneOverlayConfig};
use crate::panel::{DockPosition, Panel, PanelSizeState};
use crate::path::WorkspacePath;
use crate::settings::{BottomDockLayout, PaneConfig};
use crate::split::{SplitDirection, SplitMode};
use crate::toast_layer::{ToastLayer, ToastView};
use crate::{ModelHandle, WorkspaceId};

gpui::actions!(workspace, [CloseWindow]);

/// Reopens an item that a navigation-history entry points to after the item has
/// been closed and dropped from its pane.
///
/// Opening by [`WorkspacePath`] (with a fallback to an absolute path for
/// external files whose worktree was dropped) requires the project/document
/// layer, so core defines the seam and the assembly layer installs the concrete
/// opener via [`Workspace::set_item_opener`]. The opener is responsible for
/// adding the rebuilt item to `pane` and calling `Item::navigate` with the
/// entry's stored data. It returns whether the reopened item became the pane's
/// active item — i.e. whether navigation made progress — which drives core's
/// recursive walk further back/forward through history when it did not.
pub type ItemOpener = Rc<
    dyn Fn(
        &mut Workspace,
        Entity<Pane>,
        NavigationEntry,
        WorkspacePath,
        Option<PathBuf>,
        &mut Window,
        &mut Context<Workspace>,
    ) -> Task<anyhow::Result<bool>>,
>;

/// §5.1 workspace events, minus `ContactRequestedJoin` (collab crate).
pub enum Event {
    PaneAdded(Entity<Pane>),
    PaneRemoved,
    /// The active (focused) center pane changed. Window-level chrome that
    /// follows focus across splits — the toolbar row, status items, dock
    /// panel contents — re-resolves its source pane on this event.
    ActivePaneChanged,
    /// A pane's tab strip requested a new tab (its "+" button); the
    /// assembly decides what to open.
    NewTabRequested,
    ItemAdded {
        item: Box<dyn ItemHandle>,
    },
    ActiveItemChanged,
    ItemRemoved {
        item_id: EntityId,
    },
    UserSavedItem {
        pane: WeakEntity<Pane>,
        item: Box<dyn WeakItemHandle>,
        save_intent: SaveIntent,
    },
    WorkspaceCreated(WeakEntity<Workspace>),
    OpenBundledFile {
        text: Cow<'static, str>,
        title: &'static str,
        language: &'static str,
    },
    ZoomChanged,
    ModalOpened,
    Activate,
    PanelAdded(AnyEntity),
    WorktreeCreationChanged,
    /// The centered-layout preference flipped; carries the new value so the
    /// assembly layer can persist it (core has no database dependency).
    CenteredLayoutChanged(bool),
}

pub struct Workspace {
    focus_handle: FocusHandle,
    /// Assembly-supplied custom title-bar view (e.g. Zed's platform title bar).
    /// Core only hosts and renders it; the OS-window title itself is computed by
    /// the assembly layer from [`crate::window_title`].
    titlebar_item: Option<AnyView>,
    titlebar_focus_handle: FocusHandle,
    /// Stack of visible notifications rendered as a bottom-right overlay. The
    /// concrete views come from the assembly layer; core only hosts them.
    pub(crate) notifications: Vec<(crate::notifications::NotificationId, AnyView)>,
    /// Per-notification event wiring (Dismiss/Suppress). Owned by the
    /// workspace (G16); entries retire with the notification on dismiss.
    pub(crate) notification_subscriptions:
        Vec<(crate::notifications::NotificationId, Vec<Subscription>)>,
    pub(crate) suppressed_notifications:
        std::collections::HashSet<crate::notifications::NotificationId>,
    weak_self: WeakEntity<Workspace>,
    /// Flat list of center panes in insertion order, mirroring the original
    /// `Workspace::panes`. The [`center`] tree is the layout source of truth
    /// for rendering, resizing and directional navigation; this list backs
    /// `panes()`/iteration.
    panes: Vec<Entity<Pane>>,
    /// Item → pane mapping for the generic `ItemEvent` subscription
    /// (`ItemHandle::added_to_pane`). Upstream zed shape; kept in sync on
    /// item release and pane moves.
    pub(crate) panes_by_item: std::collections::HashMap<EntityId, WeakEntity<Pane>>,
    /// The resizable pane-split tree rendered by [`Workspace::render`].
    center: PaneGroup,
    active_pane: Entity<Pane>,
    #[allow(dead_code)]
    last_active_center_pane: Option<WeakEntity<Pane>>,
    pane_history_timestamp: Arc<AtomicUsize>,
    model: Option<Box<dyn ModelHandle>>,
    database_id: Option<WorkspaceId>,
    centered_layout: bool,
    config: PaneConfig,
    pub(crate) zoomed: Option<AnyWeakView>,
    pub(crate) zoomed_position: Option<DockPosition>,
    modal_layer: Entity<ModalLayer>,
    toast_layer: Entity<ToastLayer>,
    item_opener: Option<ItemOpener>,
    /// Render-time leader decoration provider, injected by `workspace-collab`.
    /// `None` keeps core's no-op [`ActivePaneDecorator`], so a workspace with no
    /// collaboration crate linked renders exactly as before.
    leader_decorator: Option<Box<dyn PaneLeaderDecorator>>,
    left_dock: Entity<Dock>,
    bottom_dock: Entity<Dock>,
    right_dock: Entity<Dock>,
    /// Latest laid-out bounds of the workspace frame, tracked via the
    /// `canvas` load callback the original uses; dock drags clamp against it
    /// and dock sizes are computed from it.
    bounds: Bounds<Pixels>,
    /// Bounds seen but not yet clamped: the canvas load callback (prepaint)
    /// only records them here (G2 — prepaint writes frame state, not other
    /// entities); the clamp itself runs in the deferred effect below.
    pending_clamp: Option<Size<Pixels>>,
    previous_dock_drag_coordinates: Option<Point<Pixels>>,
    #[allow(dead_code)]
    maximized_pane: Option<WeakEntity<Pane>>,
    _pane_subscriptions: Vec<Subscription>,
    _dock_subscriptions: Vec<Subscription>,
    /// Per-dock zoom wiring (focus-in + dock observer); rebuilt whenever a
    /// dock is created, owned here so a replaced dock's listeners retire
    /// (G16).
    pub(crate) workspace_zoom_subscriptions: Vec<Subscription>,
    /// The in-flight pane split (the clone's `clone_on_split` task). Owned
    /// (G12: overwrite = the previous split keeps running to completion but
    /// is no longer awaited for bookkeeping; a split is a user intent, not
    /// a cancellable job).
    _split_task: Option<Task<()>>,
}

impl Workspace {
    pub fn new(
        model: Option<Box<dyn ModelHandle>>,
        config: PaneConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let weak_handle = cx.entity().downgrade();
        let pane_history_timestamp = Arc::new(AtomicUsize::default());
        let pane_model = model.as_ref().map(|model| model.clone_boxed());
        let pane_config = config.clone();
        let pane = cx.new(|cx: &mut Context<Pane>| {
            Pane::new(
                weak_handle.clone(),
                pane_model.as_ref().map(|model| model.clone_boxed()),
                pane_config.clone(),
                pane_history_timestamp.clone(),
                window,
                cx,
            )
        });
        let subscription = cx.subscribe_in(&pane, window, Self::handle_pane_event);
        let mut center = PaneGroup::new(pane.clone());
        center.set_is_center(true);
        center.mark_positions(cx);
        let modal_layer = cx.new(|_cx| ModalLayer::new());
        let toast_layer = cx.new(|_cx| ToastLayer::new());
        let (left_dock, left_zoom) = Dock::new(
            DockPosition::Left,
            modal_layer.clone(),
            config.focus_follows_mouse,
            window,
            cx,
        );
        let (bottom_dock, bottom_zoom) = Dock::new(
            DockPosition::Bottom,
            modal_layer.clone(),
            config.focus_follows_mouse,
            window,
            cx,
        );
        let (right_dock, right_zoom) = Dock::new(
            DockPosition::Right,
            modal_layer.clone(),
            config.focus_follows_mouse,
            window,
            cx,
        );

        // The docks answer double-clicked resize handles with an event; the
        // workspace resolves it against its own config (the flag must not be
        // read from inside a dock update — the drag path runs with the
        // workspace leased, and reading it there panics).
        let dock_subscriptions = [left_dock.clone(), bottom_dock.clone(), right_dock.clone()]
            .into_iter()
            .map(|dock| {
                cx.subscribe_in(
                    &dock,
                    window,
                    |workspace, dock, event: &DockEvent, window, cx| {
                        if matches!(event, DockEvent::ResetPanelSizesRequested) {
                            let resize_all = workspace
                                .config()
                                .resize_all_panels_in_dock
                                .contains(&dock.read(cx).position());
                            dock.update(cx, |dock, cx| {
                                dock.reset_panel_sizes(resize_all, window, cx)
                            });
                        }
                    },
                )
            })
            .collect();

        Self {
            focus_handle: cx.focus_handle(),
            titlebar_item: None,
            titlebar_focus_handle: cx.focus_handle(),
            notifications: Vec::new(),
            notification_subscriptions: Vec::new(),
            suppressed_notifications: std::collections::HashSet::default(),
            weak_self: weak_handle,
            panes: vec![pane.clone()],
            panes_by_item: Default::default(),
            center,
            active_pane: pane,
            last_active_center_pane: None,
            pane_history_timestamp,
            model,
            database_id: None,
            centered_layout: false,
            config,
            zoomed: None,
            zoomed_position: None,
            modal_layer,
            toast_layer,
            item_opener: None,
            leader_decorator: None,
            left_dock,
            bottom_dock,
            right_dock,
            bounds: Bounds::default(),
            pending_clamp: None,
            previous_dock_drag_coordinates: None,
            maximized_pane: None,
            _pane_subscriptions: vec![subscription],
            _dock_subscriptions: dock_subscriptions,
            workspace_zoom_subscriptions: [left_zoom, bottom_zoom, right_zoom].into_iter().flatten().collect(),
            _split_task: None,
        }
    }

    pub fn weak_handle(&self) -> WeakEntity<Self> {
        self.weak_self.clone()
    }

    pub fn model(&self) -> Option<Box<dyn ModelHandle>> {
        self.model.as_ref().map(|model| model.clone_boxed())
    }

    pub fn database_id(&self) -> Option<WorkspaceId> {
        self.database_id
    }

    /// Whether items should render in a centered, width-constrained layout.
    /// The live bit lives here so layout serialization and the editor adapter
    /// can read it; the actual width constraint is applied by the item view in
    /// the assembly layer, which owns the editor.
    pub fn centered_layout(&self) -> bool {
        self.centered_layout
    }

    pub fn toggle_centered_layout(&mut self, cx: &mut Context<Self>) {
        self.set_centered_layout(!self.centered_layout, cx);
    }

    /// Sets the centered-layout preference, emitting
    /// [`Event::CenteredLayoutChanged`] only when the value actually changes so
    /// the assembly layer can persist it. Used by toggle and layout restoration.
    pub fn set_centered_layout(&mut self, centered_layout: bool, cx: &mut Context<Self>) {
        if self.centered_layout == centered_layout {
            return;
        }
        self.centered_layout = centered_layout;
        cx.emit(Event::CenteredLayoutChanged(centered_layout));
        cx.notify();
    }

    pub fn set_database_id(&mut self, database_id: WorkspaceId) {
        self.database_id = Some(database_id);
    }

    pub fn config(&self) -> &PaneConfig {
        &self.config
    }

    pub fn update_config(&mut self, config: PaneConfig, window: &mut Window, cx: &mut App) {
        self.config = config.clone();
        for pane in &self.panes {
            pane.update(cx, |pane, cx| {
                pane.update_config(config.clone(), window, cx)
            });
        }
    }

    /// Save the active pane's active item through [`Pane::save_item`], handing
    /// it the workspace's model handle (the project stand-in). Resolves `Ok(())`
    /// when there is no active item, mirroring the original
    /// `Workspace::save_active_item`.
    pub fn save_active_item(
        &mut self,
        save_intent: SaveIntent,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<()>> {
        let model = self.model.as_ref().map(|model| model.clone_boxed());
        let pane = self.active_pane.clone();
        let item = pane.read(cx).active_item();
        window.spawn(cx, async move |cx| {
            if let Some(item) = item {
                Pane::save_item(model, pane.clone(), item.as_ref(), save_intent, cx)
                    .await
                    .map(|_| ())
            } else {
                Ok(())
            }
        })
    }

    /// Closes every item across all panes. When `retain_active_pane` the active
    /// pane keeps its active item (only its *other* items close), mirroring the
    /// "close others" action vs "close all". A pane empties → emits
    /// [`pane::Event::Remove`] → is collapsed out of the layout, which is exactly
    /// the "and_panes" half of the name. Returns the join of the per-pane close
    /// tasks so the caller can await or detach it.
    pub fn close_all_items_and_panes(
        &mut self,
        retain_active_pane: bool,
        save_intent: SaveIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Task<anyhow::Result<()>>> {
        let current_pane = self.active_pane.clone();
        let panes: Vec<Entity<Pane>> = self.panes().to_vec();

        let mut tasks = Vec::new();

        if retain_active_pane {
            let current_pane_close = current_pane.update(cx, |pane, cx| {
                pane.close_other_items(None, None, false, window, cx)
            });
            tasks.push(current_pane_close);
        }

        for pane in panes {
            if retain_active_pane && pane.entity_id() == current_pane.entity_id() {
                continue;
            }

            let close_pane_items = pane.update(cx, |pane: &mut Pane, cx| {
                pane.close_all_items(Some(save_intent), false, window, cx)
            });
            tasks.push(close_pane_items);
        }

        if tasks.is_empty() {
            None
        } else {
            Some(cx.spawn_in(window, async move |_, _| {
                for task in tasks {
                    task.await?;
                }
                Ok(())
            }))
        }
    }

    pub fn modal_layer(&self) -> &Entity<ModalLayer> {
        &self.modal_layer
    }

    pub fn toast_layer(&self) -> &Entity<ToastLayer> {
        &self.toast_layer
    }

    /// Shows a transient toast at the bottom of the workspace. Core owns the
    /// [`ToastLayer`] entity but not the concrete toast views — those come from
    /// the assembly layer (which decides what a "update available" toast is).
    pub fn show_toast<V: ToastView>(&mut self, toast: Entity<V>, cx: &mut Context<Self>) {
        self.toast_layer
            .update(cx, |layer, cx| layer.show_toast(toast, cx));
    }

    /// Toggles a toast: re-showing the currently active toast hides it instead.
    pub fn toggle_toast<V: ToastView>(&mut self, toast: Entity<V>, cx: &mut Context<Self>) {
        self.toast_layer
            .update(cx, |layer, cx| layer.toggle_toast(cx, toast));
    }

    pub fn hide_toast(&mut self, cx: &mut Context<Self>) {
        self.toast_layer
            .update(cx, |layer, cx| layer.hide_toast(cx));
    }

    pub fn has_active_toast(&self, cx: &App) -> bool {
        self.toast_layer.read(cx).has_active_toast()
    }

    /// Installs the concrete [`ItemOpener`] used to rebuild items that history
    /// navigation refers to but which are no longer open. Without one,
    /// back/forward/reopen only activate items still present in the pane and
    /// skip (rather than reopen) closed ones.
    pub fn set_item_opener(&mut self, opener: ItemOpener) {
        self.item_opener = Some(opener);
    }

    // /// Injects the render-time leader decorator, replacing core's no-op one.
    // /// `workspace-collab` supplies this to tint the panes a follower is being led
    // /// in; passing `None` restores the default. Re-rendering is requested because
    // /// the decorator participates in the center tree's paint.
    // pub fn set_leader_decorator(
    //     &mut self,
    //     decorator: Option<Box<dyn PaneLeaderDecorator>>,
    //     cx: &mut Context<Self>,
    // ) {
    //     self.leader_decorator = decorator;
    //     cx.notify();
    // }

    // /// Whether a live leader decorator is installed. The decorator is type-erased
    // /// and consumed by rendering, so this is the only thing the seam exposes
    // /// back; the assembly layer uses it to mirror a "following" affordance.
    // pub fn has_leader_decorator(&self) -> bool {
    //     self.leader_decorator.is_some()
    // }

    /// Installs the assembly-supplied custom title-bar view (Zed uses its
    /// platform title bar). Re-rendering is requested because the view
    /// participates in the root's paint.
    pub fn set_titlebar_item(&mut self, item: AnyView, cx: &mut Context<Self>) {
        self.titlebar_item = Some(item);
        cx.notify();
    }

    pub fn titlebar_item(&self) -> Option<AnyView> {
        self.titlebar_item.clone()
    }

    /// Arrow-key navigation inside the title bar. The region is an ARIA toolbar
    /// (tab group): `forward` steps to the next control, and if focus would
    /// leave the toolbar it wraps back to the entry point so the ends act as
    /// stops rather than exits.
    fn move_titlebar_item_focus(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = window.focused(cx);
        if forward {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        let landed_in_titlebar = window
            .focused(cx)
            .is_some_and(|handle| self.titlebar_focus_handle.contains(&handle, window));
        if !landed_in_titlebar && let Some(previous) = previous {
            window.focus(&previous, cx);
        }
        cx.notify();
    }

    pub fn left_dock(&self) -> &Entity<Dock> {
        &self.left_dock
    }

    pub fn bottom_dock(&self) -> &Entity<Dock> {
        &self.bottom_dock
    }

    pub fn right_dock(&self) -> &Entity<Dock> {
        &self.right_dock
    }

    pub fn all_docks(&self) -> [&Entity<Dock>; 3] {
        [&self.left_dock, &self.bottom_dock, &self.right_dock]
    }

    pub fn dock_at_position(&self, position: DockPosition) -> &Entity<Dock> {
        match position {
            DockPosition::Left => &self.left_dock,
            DockPosition::Bottom => &self.bottom_dock,
            DockPosition::Right => &self.right_dock,
        }
    }

    pub fn is_dock_at_position_open(&self, position: DockPosition, cx: &mut Context<Self>) -> bool {
        self.dock_at_position(position).read(cx).is_open()
    }

    /// Returns which dock currently has focus, or `None` if focus is in the
    /// center pane or elsewhere. Does NOT fall back to any global state.
    pub fn focused_dock_position(&self, window: &Window, cx: &App) -> Option<DockPosition> {
        [
            (DockPosition::Left, &self.left_dock),
            (DockPosition::Right, &self.right_dock),
            (DockPosition::Bottom, &self.bottom_dock),
        ]
        .into_iter()
        .find(|(_, dock)| {
            dock.read(cx).is_open() && dock.focus_handle(cx).contains_focused(window, cx)
        })
        .map(|(position, _)| position)
    }

    pub fn agent_panel_position(&self, cx: &App) -> Option<DockPosition> {
        self.all_docks().into_iter().find_map(|dock| {
            let dock = dock.read(cx);
            dock.has_agent_panel(cx).then_some(dock.position())
        })
    }

    pub fn panel<T: Panel>(&self, cx: &App) -> Option<Entity<T>> {
        self.all_docks()
            .iter()
            .find_map(|dock| dock.read(cx).panel::<T>())
    }

    pub fn panel_size_state<T: Panel>(&self, cx: &App) -> Option<PanelSizeState> {
        self.all_docks().into_iter().find_map(|dock| {
            let dock = dock.read(cx);
            let panel = dock.panel::<T>()?;
            dock.stored_panel_size_state(&panel)
        })
    }

    pub fn set_panel_size_state<T: Panel>(
        &mut self,
        size_state: PanelSizeState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(panel) = self.panel::<T>(cx) else {
            return false;
        };

        let dock = self.dock_at_position(panel.position(window, cx));
        let did_set = dock.update(cx, |dock, cx| {
            dock.set_panel_size_state(&panel, size_state, cx)
        });

        // Seam: the original also called `persist_panel_size_state` here
        // (LayoutStore phase).
        did_set
    }

    pub fn add_panel<T: Panel>(
        &mut self,
        panel: Entity<T>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Seam: the original registered `cx.on_focus_in(..., Self::handle_panel_focused)`
        // to flush deferred workspace saves when a panel regains focus, and
        // applied the persisted panel size state here.
        let dock_position = panel.read(cx).position(window, cx);
        let dock = self.dock_at_position(dock_position).clone();
        let weak = self.weak_self.clone();

        dock.update(cx, |dock, cx| {
            dock.add_panel(panel.clone(), weak, window, cx);
        });

        cx.emit(Event::PanelAdded(panel.into()));
    }

    pub fn remove_panel<T: Panel>(
        &mut self,
        panel: &Entity<T>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for dock in self.all_docks() {
            dock.update(cx, |dock, cx| dock.remove_panel(panel, window, cx));
        }
    }

    /// Seam replacing the original's first `SettingsStore` observer installed
    /// by `Dock::add_panel`: when a panel's `position()` changes (the assembly
    /// layer's settings changed), move it between docks, carrying visibility
    /// and size state.
    pub fn handle_panel_position_changed<T: Panel>(
        &mut self,
        panel: &Entity<T>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new_position = panel.read(cx).position(window, cx);
        let panel_id = panel.entity_id();
        let Some(current_dock) = self
            .all_docks()
            .into_iter()
            .find(|dock| dock.read(cx).panel_for_id(panel_id).is_some())
            .cloned()
        else {
            return;
        };
        if current_dock.read(cx).position() == new_position {
            return;
        }

        if panel.read(cx).is_zoomed(window, cx) {
            self.zoomed_position = Some(new_position);
        }
        let new_dock = self.dock_at_position(new_position).clone();
        let weak = self.weak_self.clone();

        let (was_visible, size_state, same_axis) = {
            let dock = current_dock.read(cx);
            let was_visible = dock.is_open()
                && dock
                    .visible_panel()
                    .is_some_and(|active_panel| active_panel.panel_id() == panel_id);
            let size_state = dock
                .panel_for_id(panel_id)
                .and_then(|handle| dock.stored_panel_size_state(handle.as_ref()))
                .unwrap_or_default();
            let same_axis = dock.position().axis() == new_position.axis();
            (was_visible, size_state, same_axis)
        };
        let size_state = if same_axis {
            size_state
        } else {
            PanelSizeState::default()
        };

        if !current_dock.update(cx, |dock, cx| dock.remove_panel(panel, window, cx)) {
            // Panel was already moved from this dock
            return;
        }

        new_dock.update(cx, |new_dock, cx| {
            let index = new_dock.add_panel(panel.clone(), weak, window, cx);
            if let Some(added_panel) = new_dock.panel_for_id(panel_id).cloned() {
                new_dock.set_panel_size_state(added_panel.as_ref(), size_state, cx);
            }
            if was_visible {
                new_dock.set_open(true, window, cx);
                new_dock.activate_panel(index, window, cx);
            }
        });
    }

    /// Seam replacing the original's second `SettingsStore` observer: call
    /// when a panel's `default_size` may have changed (theme/settings
    /// update); docks drop the stored fixed size for affected panels.
    pub fn handle_panel_default_size_changed<T: Panel>(
        &mut self,
        panel: &Entity<T>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel_id = panel.entity_id();
        for dock in self.all_docks() {
            dock.update(cx, |dock, cx| {
                dock.handle_default_size_changed(panel_id, window, cx)
            });
        }
    }

    pub fn capture_dock_state(&self, _window: &Window, cx: &App) -> DockStructure {
        let dock_data = |dock: &Entity<Dock>, position: DockPosition| {
            let dock = dock.read(cx);
            DockData {
                visible: dock.is_open(),
                active_panel: dock
                    .active_panel()
                    .map(|panel| panel.persistent_name().to_string()),
                // `zoomed_position` is kept in sync with individual panel zoom
                // state by the dock code in `Dock::new` and `Dock::add_panel`.
                zoom: self.zoomed_position == Some(position),
            }
        };
        DockStructure {
            left: dock_data(&self.left_dock, DockPosition::Left),
            bottom: dock_data(&self.bottom_dock, DockPosition::Bottom),
            right: dock_data(&self.right_dock, DockPosition::Right),
        }
    }

    pub fn set_dock_structure(
        &self,
        docks: DockStructure,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (dock, data) in [
            (&self.left_dock, docks.left),
            (&self.bottom_dock, docks.bottom),
            (&self.right_dock, docks.right),
        ] {
            dock.update(cx, |dock, cx| {
                dock.restore_serialized_state(data, window, cx);
            });
        }
    }

    pub fn finish_dock_restoration(&self, cx: &mut App) {
        for dock in [&self.left_dock, &self.bottom_dock, &self.right_dock] {
            dock.update(cx, |dock, _| {
                dock.finish_restoration();
            });
        }
    }

    pub fn toggle_dock(
        &mut self,
        dock_side: DockPosition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut focus_center = false;
        let mut reveal_dock = false;

        let other_is_zoomed = self.zoomed.is_some() && self.zoomed_position != Some(dock_side);
        let was_visible = self.is_dock_at_position_open(dock_side, cx) && !other_is_zoomed;

        let dock = self.dock_at_position(dock_side).clone();
        dock.update(cx, |dock, cx| {
            dock.set_open(!was_visible, window, cx);

            if dock.active_panel().is_none() {
                let Some(panel_ix) = dock
                    .first_enabled_panel_idx(cx)
                    .log_with_level(log::Level::Info)
                else {
                    return;
                };
                dock.activate_panel(panel_ix, window, cx);
            }

            if let Some(active_panel) = dock.active_panel() {
                if was_visible {
                    if active_panel
                        .panel_focus_handle(cx)
                        .contains_focused(window, cx)
                    {
                        focus_center = true;
                    }
                } else {
                    let focus_handle = active_panel.activation_focus_handle(cx);
                    window.focus(&focus_handle, cx);
                    reveal_dock = true;
                }
            }
        });

        if reveal_dock {
            self.dismiss_zoomed_items_to_reveal(Some(dock_side), window, cx);
        }

        if focus_center {
            self.active_pane
                .update(cx, |pane, cx| window.focus(&pane.focus_handle(cx), cx))
        }

        cx.notify();
        // Seam: the original called `save_open_dock_positions` and
        // `serialize_workspace` here.
    }

    pub fn active_dock(&self, window: &Window, cx: &Context<Self>) -> Option<&Entity<Dock>> {
        self.all_docks().into_iter().find(|&dock| {
            dock.read(cx).is_open() && dock.focus_handle(cx).contains_focused(window, cx)
        })
    }

    pub fn close_active_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(dock) = self.active_dock(window, cx).cloned() {
            dock.update(cx, |dock, cx| {
                dock.set_open(false, window, cx);
            });
            return true;
        }
        false
    }

    pub fn close_all_docks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for dock in self.all_docks() {
            dock.update(cx, |dock, cx| {
                dock.set_open(false, window, cx);
            });
        }

        cx.focus_self(window);
        cx.notify();
        // Seam: the original called `save_open_dock_positions` and
        // `serialize_workspace` here.
    }

    pub(crate) fn dismiss_zoomed_items_to_reveal(
        &mut self,
        dock_to_reveal: Option<DockPosition>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // If a center pane is zoomed, unzoom it.
        for pane in &self.panes {
            if pane != &self.active_pane || dock_to_reveal.is_some() {
                pane.update(cx, |pane, cx| pane.set_zoomed(false, cx));
            }
        }

        // If another dock is zoomed, hide it.
        let mut focus_center = false;
        for dock in self.all_docks() {
            dock.update(cx, |dock, cx| {
                if Some(dock.position()) != dock_to_reveal
                    && let Some(panel) = dock.active_panel()
                    && panel.is_zoomed(window, cx)
                {
                    focus_center |= panel.panel_focus_handle(cx).contains_focused(window, cx);
                    dock.set_open(false, window, cx);
                }
            });
        }

        if focus_center {
            self.active_pane
                .update(cx, |pane, cx| window.focus(&pane.focus_handle(cx), cx))
        }

        if self.zoomed_position != dock_to_reveal {
            self.zoomed = None;
            self.zoomed_position = None;
            cx.emit(Event::ZoomChanged);
        }

        cx.notify();
    }

    pub fn toggle_dock_panel_flexible_size(
        &self,
        dock: &Entity<Dock>,
        panel: &dyn PanelHandle,
        window: &mut Window,
        cx: &mut App,
    ) {
        let position = dock.read(cx).position();
        let current_size = self.dock_size(&dock.read(cx), window, cx);
        let current_flex =
            current_size.and_then(|size| self.dock_flex_for_size(position, size, window, cx));
        dock.update(cx, |dock, cx| {
            dock.toggle_panel_flexible_size(panel, current_size, current_flex, window, cx);
        });
    }

    fn dock_size(&self, dock: &Dock, window: &Window, cx: &App) -> Option<Pixels> {
        let panel = dock.active_panel()?;
        let size_state = dock
            .stored_panel_size_state(panel.as_ref())
            .unwrap_or_default();
        let position = dock.position();

        let use_flex = panel.has_flexible_size(window, cx);

        if position.axis() == Axis::Horizontal
            && use_flex
            && let Some(flex) = size_state.flex.or_else(|| self.default_dock_flex(position))
        {
            let workspace_width = self.bounds.size.width;
            if workspace_width <= Pixels::ZERO {
                return None;
            }
            let flex = flex.max(0.001);
            let center_column_count = self.center_full_height_column_count();
            let opposite = self.opposite_dock_panel_and_size_state(position, window, cx);
            return if let Some(opposite_flex) = opposite.as_ref().and_then(|(_, s)| s.flex) {
                let total_flex = flex + center_column_count + opposite_flex;
                Some((flex / total_flex * workspace_width).max(RESIZE_HANDLE_SIZE))
            } else {
                let opposite_fixed = opposite
                    .map(|(panel, s)| s.size.unwrap_or_else(|| panel.default_size(window, cx)))
                    .unwrap_or_default();
                let available = (workspace_width - opposite_fixed).max(RESIZE_HANDLE_SIZE);
                Some((flex / (flex + center_column_count) * available).max(RESIZE_HANDLE_SIZE))
            };
        }

        Some(
            size_state
                .size
                .unwrap_or_else(|| panel.default_size(window, cx)),
        )
    }

    pub fn dock_flex_for_size(
        &self,
        position: DockPosition,
        size: Pixels,
        window: &Window,
        cx: &App,
    ) -> Option<f32> {
        if position.axis() != Axis::Horizontal {
            return None;
        }

        let workspace_width = self.bounds.size.width;
        if workspace_width <= Pixels::ZERO {
            return None;
        }

        let center_column_count = self.center_full_height_column_count();
        let opposite = self.opposite_dock_panel_and_size_state(position, window, cx);
        if let Some(opposite_flex) = opposite.as_ref().and_then(|(_, s)| s.flex) {
            let size = size.clamp(px(0.), workspace_width - px(1.));
            Some((size * (center_column_count + opposite_flex) / (workspace_width - size)).max(0.0))
        } else {
            let opposite_width = opposite
                .map(|(panel, s)| s.size.unwrap_or_else(|| panel.default_size(window, cx)))
                .unwrap_or_default();
            let available = (workspace_width - opposite_width).max(RESIZE_HANDLE_SIZE);
            let remaining = (available - size).max(px(1.));
            Some((size * center_column_count / remaining).max(0.0))
        }
    }

    fn opposite_dock_panel_and_size_state(
        &self,
        position: DockPosition,
        window: &Window,
        cx: &App,
    ) -> Option<(Arc<dyn PanelHandle>, PanelSizeState)> {
        let opposite_position = match position {
            DockPosition::Left => DockPosition::Right,
            DockPosition::Right => DockPosition::Left,
            DockPosition::Bottom => return None,
        };

        let opposite_dock = self.dock_at_position(opposite_position).read(cx);
        let panel = opposite_dock.visible_panel()?;
        let mut size_state = opposite_dock
            .stored_panel_size_state(panel.as_ref())
            .unwrap_or_default();
        if size_state.flex.is_none() && panel.has_flexible_size(window, cx) {
            size_state.flex = self.default_dock_flex(opposite_position);
        }
        Some((panel.clone(), size_state))
    }

    fn center_full_height_column_count(&self) -> f32 {
        self.center.full_height_column_count().max(1) as f32
    }

    pub fn default_dock_flex(&self, position: DockPosition) -> Option<f32> {
        if position.axis() != Axis::Horizontal {
            return None;
        }

        Some(1.0)
    }

    fn resize_left_dock(&mut self, new_size: Pixels, window: &mut Window, cx: &mut App) {
        let workspace_width = self.bounds.size.width;
        let mut size = new_size.min(workspace_width - RESIZE_HANDLE_SIZE);

        self.right_dock.read_with(cx, |right_dock, cx| {
            let right_dock_size = right_dock
                .stored_active_panel_size(window, cx)
                .unwrap_or(Pixels::ZERO);
            if right_dock_size + size > workspace_width {
                size = workspace_width - right_dock_size
            }
        });

        let flex_grow = self.dock_flex_for_size(DockPosition::Left, size, window, cx);
        let resize_all = self.config().resize_all_panels_in_dock.contains(&DockPosition::Left);
        self.left_dock.update(cx, |left_dock, cx| {
            left_dock.resize_panel_sizes(Some(size), flex_grow, resize_all, window, cx);
        });
    }

    fn resize_right_dock(&mut self, new_size: Pixels, window: &mut Window, cx: &mut App) {
        let workspace_width = self.bounds.size.width;
        let mut size = new_size.min(workspace_width - RESIZE_HANDLE_SIZE);
        self.left_dock.read_with(cx, |left_dock, cx| {
            let left_dock_size = left_dock
                .stored_active_panel_size(window, cx)
                .unwrap_or(Pixels::ZERO);
            if left_dock_size + size > workspace_width {
                size = workspace_width - left_dock_size
            }
        });
        let flex_grow = self.dock_flex_for_size(DockPosition::Right, size, window, cx);
        let resize_all = self.config().resize_all_panels_in_dock.contains(&DockPosition::Right);
        self.right_dock.update(cx, |right_dock, cx| {
            right_dock.resize_panel_sizes(Some(size), flex_grow, resize_all, window, cx);
        });
    }

    fn resize_bottom_dock(&mut self, new_size: Pixels, window: &mut Window, cx: &mut App) {
        let size = new_size.min(self.bounds.bottom() - RESIZE_HANDLE_SIZE - self.bounds.top());
        let resize_all = self.config().resize_all_panels_in_dock.contains(&DockPosition::Bottom);
        self.bottom_dock.update(cx, |bottom_dock, cx| {
            bottom_dock.resize_panel_sizes(Some(size), None, resize_all, window, cx);
        });
    }

    fn render_dock(
        &self,
        position: DockPosition,
        dock: &Entity<Dock>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Stateful<Div>> {
        if self.zoomed_position == Some(position) {
            return None;
        }

        // Seam: the original attached a leader border for the panel's pane
        // (collab crate) and made the open dock a focusable a11y landmark
        // region (Zed's region-focus handles). The landmark role/label
        // themselves are kept.
        let (dock_element_id, dock_label) = match position {
            DockPosition::Left => ("left-dock", "Left dock"),
            DockPosition::Right => ("right-dock", "Right dock"),
            DockPosition::Bottom => ("bottom-dock", "Bottom dock"),
        };
        let dock_is_open = dock.read(cx).is_open();

        let mut container = div()
            .id(dock_element_id)
            .when(dock_is_open, |this| {
                this.role(gpui::Role::Complementary).aria_label(dock_label)
            })
            .flex()
            .overflow_hidden()
            .flex_none()
            .child(dock.clone());

        // Apply sizing only when the dock is open. When closed the dock is still
        // included in the element tree so its focus handle remains mounted — without
        // this, toggle_panel_focus cannot focus the panel when the dock is closed.
        let dock = dock.read(cx);
        if let Some(panel) = dock.visible_panel() {
            let size_state = dock.stored_panel_size_state(panel.as_ref());
            let min_size = panel.min_size(window, cx);
            if position.axis() == Axis::Horizontal {
                let use_flexible = panel.has_flexible_size(window, cx);
                let flex_grow = if use_flexible {
                    size_state
                        .and_then(|state| state.flex)
                        .or_else(|| self.default_dock_flex(position))
                } else {
                    None
                };
                if let Some(grow) = flex_grow {
                    let grow = (grow / self.center_full_height_column_count()).max(0.001);
                    let style = container.style();
                    style.flex_grow = Some(grow);
                    style.flex_shrink = Some(1.0);
                    style.flex_basis = Some(relative(0.).into());
                } else {
                    let size = size_state
                        .and_then(|state| state.size)
                        .unwrap_or_else(|| panel.default_size(window, cx));
                    container = container.w(size);
                    // Allow the fixed-width dock to shrink when there isn't
                    // enough space (e.g. when a panel is wide). The stored
                    // size is preserved so the dock expands back when space
                    // becomes available.
                    let style = container.style();
                    style.flex_shrink = Some(1.0);
                }
                if let Some(min) = min_size {
                    container = container.min_w(min);
                }
            } else {
                let size = size_state
                    .and_then(|state| state.size)
                    .unwrap_or_else(|| panel.default_size(window, cx));
                container = container.h(size);
            }
        }

        Some(container)
    }

    fn render_center(&self, window: &mut Window, cx: &mut App) -> AnyElement {
        let overlay = PaneOverlayConfig {
            inactive_opacity: self.config.inactive_pane_overlay_opacity,
            border_size: self.config.active_pane_border_size,
        };
        let default_decorator;
        let decorator: &dyn PaneLeaderDecorator = match &self.leader_decorator {
            Some(injected) => injected.as_ref(),
            None => {
                default_decorator = ActivePaneDecorator::new(overlay);
                &default_decorator
            }
        };
        self.center
            .render(
                self.zoomed.as_ref(),
                self.maximized_pane.as_ref(),
                &self.active_pane,
                decorator,
                window,
                cx,
            )
            .into_any_element()
    }

    pub fn panes(&self) -> &[Entity<Pane>] {
        &self.panes
    }

    /// The resizable center pane tree. Read-only accessor for layout,
    /// directional navigation and serialization consumers.
    pub fn center(&self) -> &PaneGroup {
        &self.center
    }

    pub fn panes_mut(&mut self) -> impl Iterator<Item = &mut Entity<Pane>> {
        self.panes.iter_mut()
    }

    pub fn active_pane(&self) -> &Entity<Pane> {
        &self.active_pane
    }

    /// Focuses the pane to the right of the active one in tree order, wrapping
    /// around to the first pane at the end.
    pub fn activate_next_pane(&mut self, window: &mut Window, cx: &mut App) {
        let panes = self.center.panes();
        if let Some(ix) = panes.iter().position(|pane| **pane == self.active_pane) {
            let next_ix = (ix + 1) % panes.len();
            let next_pane = panes[next_ix].clone();
            window.focus(&next_pane.focus_handle(cx), cx);
        }
    }

    /// Focuses the pane to the left of the active one in tree order, clamping
    /// to the last pane when stepping back from the first.
    pub fn activate_previous_pane(&mut self, window: &mut Window, cx: &mut App) {
        let panes = self.center.panes();
        if let Some(ix) = panes.iter().position(|pane| **pane == self.active_pane) {
            let prev_ix = ix.wrapping_sub(1).min(panes.len() - 1);
            let prev_pane = panes[prev_ix].clone();
            window.focus(&prev_pane.focus_handle(cx), cx);
        }
    }

    pub fn activate_last_pane(&mut self, window: &mut Window, cx: &mut App) {
        let last_pane = self.center.last_pane();
        window.focus(&last_pane.focus_handle(cx), cx);
    }

    /// Returns the pane to the right of the active one, splitting to create one
    /// when the active pane is already the rightmost.
    pub fn adjacent_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<Pane> {
        let active = self.active_pane.clone();
        self.adjacent_pane_of(&active, window, cx)
    }

    pub fn adjacent_pane_of(
        &mut self,
        origin: &Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Pane> {
        self.center
            .find_pane_in_direction(origin, SplitDirection::Right, cx)
            .cloned()
            .unwrap_or_else(|| self.split_pane(origin.clone(), SplitDirection::Right, window, cx))
    }

    pub fn focus_center_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = self.active_item(cx) {
            item.item_focus_handle(cx).focus(window, cx);
        } else {
            log::error!("Could not find a focus target when switching focus to the center panes");
        }
    }

    /// Moves the active pane to the border of the center group in `direction`,
    /// reordering the split tree. Returns whether the pane actually moved.
    pub fn move_pane_to_border(
        &mut self,
        direction: SplitDirection,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<bool> {
        let active = self.active_pane.clone();
        let moved = self.center.move_to_border(&active, direction, cx)?;
        if moved {
            cx.notify();
        }
        Ok(moved)
    }

    /// Restores every split in the center group to equal flex sizing.
    pub fn reset_pane_sizes(&mut self, cx: &mut Context<Self>) {
        self.center.reset_pane_sizes(cx);
        cx.notify();
    }

    pub fn item_of_type<T: Item>(&self, cx: &App) -> Option<Entity<T>> {
        self.items_of_type(cx).max_by_key(|item| item.item_id())
    }

    pub fn pane_for_entity_id(&self, entity_id: EntityId) -> Option<Entity<Pane>> {
        self.panes
            .iter()
            .find(|pane| pane.entity_id() == entity_id)
            .cloned()
    }

    pub fn items<'a>(&'a self, cx: &'a App) -> impl 'a + Iterator<Item = &'a Box<dyn ItemHandle>> {
        self.panes.iter().flat_map(|pane| pane.read(cx).items())
    }

    pub fn items_of_type<'a, T: Item>(
        &'a self,
        cx: &'a App,
    ) -> impl 'a + Iterator<Item = Entity<T>> {
        self.panes
            .iter()
            .flat_map(|pane| pane.read(cx).items_of_type())
    }

    pub fn active_item(&self, cx: &App) -> Option<Box<dyn ItemHandle>> {
        self.active_pane.read(cx).active_item()
    }

    pub fn pane_for(&self, item: &dyn ItemHandle, cx: &App) -> Option<Entity<Pane>> {
        self.panes
            .iter()
            .find(|pane| pane.read(cx).index_for_item(item).is_some())
            .cloned()
    }

    pub fn pane_for_item_id(&self, item_id: EntityId, cx: &App) -> Option<Entity<Pane>> {
        self.panes
            .iter()
            .find(|pane| pane.read(cx).index_for_item_id(item_id).is_some())
            .cloned()
    }

    /// Walks the pane's navigation history one step in `mode`, popping from the
    /// corresponding stack. The pop is parameterized so tag-stack navigation can
    /// reuse the same activate-or-reopen machinery.
    fn navigate_history(
        &mut self,
        pane: WeakEntity<Pane>,
        mode: NavigationMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        self.navigate_history_impl(
            pane,
            mode,
            window,
            &mut |history, cx| history.pop(mode, cx),
            cx,
        )
    }

    fn navigate_history_impl(
        &mut self,
        pane: WeakEntity<Pane>,
        mode: NavigationMode,
        window: &mut Window,
        cb: &mut dyn FnMut(&mut NavHistory, &mut App) -> Option<NavigationEntry>,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        let to_load = if let Some(pane) = pane.upgrade() {
            pane.update(cx, |pane, cx| {
                window.focus(&pane.focus_handle(cx), cx);
                loop {
                    // Pop the next entry; when the stack is exhausted, `?`
                    // returns `None` from the whole update, ending navigation.
                    let entry = cb(pane.nav_history_mut(), cx)?;

                    // If the item is still present in this pane, activate it and
                    // let it consume its stored navigation data.
                    if let Some(index) = entry
                        .item
                        .upgrade_to_item_handle()
                        .and_then(|item| pane.index_for_item(item.as_ref()))
                    {
                        let prev_active_item_index = pane.active_item_index();
                        pane.nav_history_mut().set_mode(mode);
                        pane.activate_item(index, true, true, window, cx);
                        pane.nav_history_mut().set_mode(NavigationMode::Normal);

                        let mut navigated = prev_active_item_index != pane.active_item_index();
                        if let Some(data) = entry.data {
                            navigated |= pane.active_item()?.navigate(data, window, cx);
                        }

                        if navigated {
                            break None;
                        }
                    } else if let Some((workspace_path, abs_path)) =
                        pane.nav_history().path_for_item(entry.item.item_id())
                    {
                        // The item was closed; hand its recorded path to the
                        // opener seam below so it can be rebuilt.
                        break Some((workspace_path, abs_path, entry));
                    }
                }
            })
        } else {
            None
        };

        let Some((workspace_path, abs_path, entry)) = to_load else {
            return Task::ready(Ok(()));
        };

        let Some(opener) = self.item_opener.clone() else {
            log::error!(
                "cannot reopen {workspace_path:?} during history navigation: no item opener installed"
            );
            return Task::ready(Ok(()));
        };

        cx.spawn_in(window, async move |workspace, cx| {
            let navigated = workspace
                .update_in(cx, |workspace, window, cx| {
                    let pane = pane.upgrade()?;
                    pane.update(cx, |pane, _| pane.nav_history_mut().set_mode(mode));
                    Some(opener(
                        workspace,
                        pane,
                        entry,
                        workspace_path,
                        abs_path,
                        window,
                        cx,
                    ))
                })?
                .context("pane no longer exists while reopening history item")?
                .await?;

            workspace.update(cx, |_, cx| {
                if let Some(pane) = pane.upgrade() {
                    pane.update(cx, |pane, _| {
                        pane.nav_history_mut().set_mode(NavigationMode::Normal)
                    });
                }
            })?;

            if !navigated {
                workspace
                    .update_in(cx, |workspace, window, cx| {
                        workspace.navigate_history(pane, mode, window, cx)
                    })?
                    .await?;
            }

            Ok(())
        })
    }

    pub fn go_back(
        &mut self,
        pane: WeakEntity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        self.navigate_history(pane, NavigationMode::GoingBack, window, cx)
    }

    pub fn go_forward(
        &mut self,
        pane: WeakEntity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        self.navigate_history(pane, NavigationMode::GoingForward, window, cx)
    }

    pub fn reopen_closed_item(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        let pane = self.active_pane.downgrade();
        self.navigate_history(pane, NavigationMode::ReopeningClosedItem, window, cx)
    }

    pub(crate) fn add_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<Pane> {
        let weak_handle = cx.entity().downgrade();
        let pane_model = self.model.as_ref().map(|model| model.clone_boxed());
        let pane_config = self.config.clone();
        let pane_history_timestamp = self.pane_history_timestamp.clone();
        let pane = cx.new(|cx: &mut Context<Pane>| {
            Pane::new(
                weak_handle.clone(),
                pane_model.as_ref().map(|model| model.clone_boxed()),
                pane_config.clone(),
                pane_history_timestamp.clone(),
                window,
                cx,
            )
        });
        let subscription = cx.subscribe_in(&pane, window, Self::handle_pane_event);
        self._pane_subscriptions.push(subscription);
        self.panes.push(pane.clone());

        window.focus(&pane.focus_handle(cx), cx);

        cx.emit(Event::PaneAdded(pane.clone()));
        pane
    }

    fn set_active_pane(
        &mut self,
        pane: &Entity<Pane>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_pane != *pane {
            self.active_pane = pane.clone();
            cx.emit(Event::ActivePaneChanged);
        }
        self.last_active_center_pane = Some(pane.downgrade());
    }

    fn remove_pane(
        &mut self,
        pane: Entity<Pane>,
        focus_on: Option<Entity<Pane>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A single-pane group keeps its pane (the layout refuses to empty
        // out), so `PaneRemoved` — and the mirror drop inside — only apply
        // when the pane truly left the layout.
        if self.force_remove_pane(&pane, &focus_on, window, cx) {
            cx.emit(Event::PaneRemoved);
        }
        cx.notify();
    }

    pub(crate) fn force_remove_pane(
        &mut self,
        pane: &Entity<Pane>,
        focus_on: &Option<Entity<Pane>>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> bool {
        let removing_active_pane = self.active_pane() == pane;
        // Keep the layout tree and the flat mirror in sync. A single-pane
        // group collapses to `Ok(false)` and the pane stays — it must stay
        // in the mirror too, or every `panes()` consumer (open dedup,
        // close-item-everywhere, the welcome empty-state check) goes blind
        // to a pane that is still rendered.
        let removed = self.center.remove(pane, cx).unwrap_or(false);
        if !removed {
            return false;
        }
        self.panes.retain(|p| p != pane);
        if let Some(focus_on) = focus_on {
            if removing_active_pane {
                self.set_active_pane(focus_on, window, cx);
            }
            focus_on.update(cx, |pane, cx| window.focus(&pane.focus_handle(cx), cx));
        } else if removing_active_pane {
            let fallback_pane = self.panes.last().cloned();
            if let Some(fallback_pane) = fallback_pane {
                self.set_active_pane(&fallback_pane, window, cx);
                fallback_pane.update(cx, |pane, cx| window.focus(&pane.focus_handle(cx), cx));
            }
        }
        if self.last_active_center_pane.as_ref() == Some(&pane.downgrade()) {
            self.last_active_center_pane = None;
        }
        cx.notify();
        true
    }

    pub fn split_pane(
        &mut self,
        pane_to_split: Entity<Pane>,
        split_direction: SplitDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Pane> {
        let new_pane = self.add_pane(window, cx);
        self.center
            .split(&pane_to_split, &new_pane, split_direction, cx);
        cx.notify();
        new_pane
    }

    pub fn split_and_move(
        &mut self,
        pane: Entity<Pane>,
        direction: SplitDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = pane.update(cx, |pane, cx| pane.take_active_item(window, cx)) else {
            return;
        };
        let new_pane = self.add_pane(window, cx);
        new_pane.update(cx, |pane, cx| {
            pane.add_item(item, true, true, None, window, cx)
        });
        self.center.split(&pane, &new_pane, direction, cx);
        cx.notify();
    }

    pub fn split_and_clone(
        &mut self,
        pane: Entity<Pane>,
        direction: SplitDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<Entity<Pane>>> {
        let Some(item) = pane.read(cx).active_item() else {
            return Task::ready(None);
        };
        if !item.can_split(cx) {
            return Task::ready(None);
        }
        let workspace_id = self.database_id();
        let task = item.clone_on_split(workspace_id, window, cx);
        let weak = cx.entity().downgrade();
        cx.spawn_in(window, async move |_, cx| {
            let clone = task.await?;
            let workspace = weak.upgrade()?;
            workspace
                .update_in(cx, |this, window, cx| {
                    let new_pane = this.add_pane(window, cx);
                    let nav_history = pane.read(cx).fork_nav_history();
                    new_pane.update(cx, |pane, cx| {
                        pane.set_nav_history(nav_history);
                        pane.add_item(clone, true, true, None, window, cx)
                    });
                    this.center.split(&pane, &new_pane, direction, cx);
                    cx.notify();
                    new_pane
                })
                .ok()
        })
    }

    pub fn join_all_panes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active_item = self.active_pane.read(cx).active_item();
        let panes = self.panes.clone();
        for pane in &panes {
            join_pane_into_active(&self.active_pane, pane, window, cx);
        }
        if let Some(active_item) = active_item {
            self.activate_item(&*active_item, true, true, window, cx);
        }
        cx.notify();
    }

    pub fn join_pane_into_next(
        &mut self,
        pane: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Flat-list approximation of the original right/down/left/up search.
        let index = self.panes.iter().position(|p| *p == pane);
        let next_pane = index
            .and_then(|ix| self.panes.get(ix + 1))
            .or_else(|| {
                index
                    .and_then(|ix| ix.checked_sub(1))
                    .and_then(|ix| self.panes.get(ix))
            })
            .cloned();
        let Some(next_pane) = next_pane else {
            return;
        };
        move_all_items(&pane, &next_pane, window, cx);
        cx.notify();
    }

    pub fn activate_item(
        &mut self,
        item: &dyn ItemHandle,
        activate_pane: bool,
        focus_item: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let result = self.panes.iter().find_map(|pane| {
            pane.read(cx)
                .index_for_item(item)
                .map(|ix| (pane.clone(), ix))
        });
        if let Some((pane, ix)) = result {
            pane.update(cx, |pane, cx| {
                pane.activate_item(ix, activate_pane, focus_item, window, cx)
            });
            true
        } else {
            false
        }
    }

    pub fn add_item_to_active_pane(
        &mut self,
        item: Box<dyn ItemHandle>,
        destination_index: Option<usize>,
        focus_item: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let pane = self.active_pane.clone();
        self.add_item(pane, item, destination_index, false, focus_item, window, cx)
    }

    pub fn add_item(
        &mut self,
        pane: Entity<Pane>,
        item: Box<dyn ItemHandle>,
        destination_index: Option<usize>,
        activate_pane: bool,
        focus_item: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        pane.update(cx, |pane, cx| {
            pane.add_item(
                item,
                activate_pane,
                focus_item,
                destination_index,
                window,
                cx,
            )
        });
    }

    pub fn split_item(
        &mut self,
        split_direction: SplitDirection,
        item: Box<dyn ItemHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active_pane = self.active_pane.clone();
        let new_pane = self.split_pane(active_pane, split_direction, window, cx);
        self.add_item(new_pane, item, None, true, true, window, cx);
    }

    pub fn is_pane_maximized(&self) -> bool {
        self.maximized_pane.is_some()
    }

    pub fn zoomed_pane(&self) -> Option<Entity<Pane>> {
        self.zoomed
            .as_ref()
            .and_then(|zoomed| zoomed.upgrade())
            .and_then(|view| view.downcast::<Pane>().ok())
    }

    fn handle_pane_event(
        &mut self,
        pane: &Entity<Pane>,
        event: &pane::Event,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            pane::Event::NewTabRequested => {
                cx.emit(Event::NewTabRequested);
            }
            pane::Event::AddItem { item } => {
                item.added_to_pane(self, pane.clone(), window, cx);
                cx.emit(Event::ItemAdded {
                    item: item.boxed_clone(),
                });
            }
            pane::Event::Split { direction, mode } => {
                let direction = *direction;
                let pane = pane.clone();
                match mode {
                    SplitMode::ClonePane => {
                        // G12: the split task is owned here — a newer split
                        // replaces the bookkeeping reference (the running
                        // task completes on its own; splitting is a user
                        // intent with no cancel semantics).
                        let task = self.split_and_clone(pane, direction, window, cx);
                        self._split_task = Some(cx.background_spawn(async move {
                            task.await;
                        }));
                    }
                    SplitMode::EmptyPane => {
                        self.split_pane(pane, direction, window, cx);
                    }
                    SplitMode::MovePane => {
                        self.split_and_move(pane, direction, window, cx);
                    }
                };
            }
            pane::Event::JoinIntoNext => {
                let pane = pane.clone();
                self.join_pane_into_next(pane, window, cx);
            }
            pane::Event::JoinAll => {
                self.join_all_panes(window, cx);
            }
            pane::Event::Remove { focus_on_pane } => {
                let pane = pane.clone();
                let focus_on_pane = focus_on_pane.clone();
                self.remove_pane(pane, focus_on_pane, window, cx);
            }
            pane::Event::ActivateItem { focus_changed, .. } => {
                window.invalidate_character_coordinates();

                pane.update(cx, |pane, _| {
                    pane.track_alternate_file_items();
                });
                if pane != self.active_pane() {
                    self.set_active_pane(pane, window, cx);
                }
                // Same-pane tab switches do not change the active pane, but
                // they do change the active item: the shell's status bar and
                // side panels rebind off this event.
                cx.emit(Event::ActiveItemChanged);
                let _ = focus_changed;
            }
            pane::Event::UserSavedItem { item, save_intent } => {
                cx.emit(Event::UserSavedItem {
                    pane: pane.downgrade(),
                    item: item.boxed_clone(),
                    save_intent: *save_intent,
                });
            }
            pane::Event::ChangeItemTitle => {
                if pane == self.active_pane() {
                    cx.notify();
                }
            }
            pane::Event::RemovedItem { item } => {
                cx.emit(Event::ActiveItemChanged);
                cx.emit(Event::ItemRemoved {
                    item_id: item.item_id(),
                });
            }
            pane::Event::Focus => {
                window.invalidate_character_coordinates();
                if pane != self.active_pane() {
                    self.set_active_pane(pane, window, cx);
                }
            }
            pane::Event::ZoomIn => {
                if pane == self.active_pane() {
                    self.maximized_pane = None;
                    pane.update(cx, |pane, cx| pane.set_zoomed(true, cx));
                    if pane.read(cx).has_focus(window, cx) {
                        self.zoomed = Some(pane.downgrade().into());
                        self.zoomed_position = None;
                        cx.emit(Event::ZoomChanged);
                    }
                    cx.notify();
                }
            }
            pane::Event::ZoomOut => {
                pane.update(cx, |pane, cx| pane.set_zoomed(false, cx));
                if self.zoomed_position.is_none() {
                    self.zoomed = None;
                    cx.emit(Event::ZoomChanged);
                }
                cx.notify();
            }
        }
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Drain a bounds change recorded by the last prepaint (G2: the
        // canvas load callback may not touch the docks; the clamp runs in
        // this deferred effect, after the current update cycle). The closure
        // reads `pending_clamp` at run time — prepaint fills it later in
        // this very frame — and re-notifies so the drain repeats while the
        // record survives (idempotent: the clamp writes only when it clamps
        // and `take()` empties the record).
        {
            let this = cx.entity();
            window.defer(cx, move |window, cx| {
                let size = this.update(cx, |this, cx| {
                    let size = this.pending_clamp.take();
                    if size.is_some() {
                        cx.notify();
                    }
                    size
                });
                if let Some(size) = size {
                    this.update(cx, |this, cx| {
                        this.left_dock.update(cx, |dock, cx| {
                            dock.clamp_panel_size(size.width, window, cx)
                        });
                        this.right_dock.update(cx, |dock, cx| {
                            dock.clamp_panel_size(size.width, window, cx)
                        });
                        this.bottom_dock.update(cx, |dock, cx| {
                            dock.clamp_panel_size(size.height, window, cx)
                        });
                    });
                }
            });
        }

        let focus_handle = self.focus_handle(cx);
        let bottom_dock_layout = self.config.bottom_dock_layout;

        div()
            .id("workspace-root")
            .track_focus(&focus_handle)
            .on_action(cx.listener(|this, _: &ToggleLeftDock, window, cx| {
                this.toggle_dock(DockPosition::Left, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleBottomDock, window, cx| {
                this.toggle_dock(DockPosition::Bottom, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleRightDock, window, cx| {
                this.toggle_dock(DockPosition::Right, window, cx)
            }))
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .when_some(self.titlebar_item.clone(), |this, item| {
                this.child(
                    div()
                        .id("titlebar-region")
                        .track_focus(&self.titlebar_focus_handle)
                        .tab_group()
                        .role(gpui::Role::Toolbar)
                        .aria_label("Title bar")
                        .on_key_down(cx.listener(
                            |workspace, event: &gpui::KeyDownEvent, window, cx| {
                                if event.keystroke.modifiers.modified() {
                                    return;
                                }
                                match event.keystroke.key.as_str() {
                                    "right" => {
                                        workspace.move_titlebar_item_focus(true, window, cx);
                                        cx.stop_propagation();
                                    }
                                    "left" => {
                                        workspace.move_titlebar_item_focus(false, window, cx);
                                        cx.stop_propagation();
                                    }
                                    _ => {}
                                }
                            },
                        ))
                        .w_full()
                        .child(item),
                )
            })
            .child(
                div()
                    .id("workspace")
                    .bg(cx.theme().background)
                    .relative()
                    .flex_1()
                    .w_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child({
                        let this = cx.entity();
                        canvas(
                            // G2: prepaint only records the laid-out bounds
                            // (the frame cache the original writes); the
                            // dock clamp runs deferred, outside the
                            // render/prepaint stack.
                            move |bounds, _, cx| {
                                this.update(cx, |this, _| {
                                    if this.bounds != bounds {
                                        this.bounds = bounds;
                                        this.pending_clamp = Some(bounds.size);
                                    }
                                })
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full()
                    })
                    .when(self.zoomed.is_none(), |this| {
                        this.on_drag_move(cx.listener(
                            move |workspace, e: &DragMoveEvent<DraggedDock>, window, cx| {
                                if workspace.previous_dock_drag_coordinates
                                    != Some(e.event.position)
                                {
                                    workspace.previous_dock_drag_coordinates =
                                        Some(e.event.position);

                                    match e.drag(cx).0 {
                                        DockPosition::Left => {
                                            workspace.resize_left_dock(
                                                e.event.position.x - workspace.bounds.left(),
                                                window,
                                                cx,
                                            );
                                        }
                                        DockPosition::Right => {
                                            workspace.resize_right_dock(
                                                workspace.bounds.right() - e.event.position.x,
                                                window,
                                                cx,
                                            );
                                        }
                                        DockPosition::Bottom => {
                                            workspace.resize_bottom_dock(
                                                workspace.bounds.bottom() - e.event.position.y,
                                                window,
                                                cx,
                                            );
                                        }
                                    };
                                }
                            },
                        ))
                    })
                    .child({
                        match bottom_dock_layout {
                            BottomDockLayout::Full => div()
                                .flex()
                                .flex_col()
                                .h_full()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_1()
                                        .overflow_hidden()
                                        .children(self.render_dock(
                                            DockPosition::Left,
                                            &self.left_dock,
                                            window,
                                            cx,
                                        ))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .flex_1()
                                                .overflow_hidden()
                                                .child(
                                                    h_flex()
                                                        .flex_1()
                                                        .child(self.render_center(window, cx)),
                                                ),
                                        )
                                        .children(self.render_dock(
                                            DockPosition::Right,
                                            &self.right_dock,
                                            window,
                                            cx,
                                        )),
                                )
                                .child(div().w_full().children(self.render_dock(
                                    DockPosition::Bottom,
                                    &self.bottom_dock,
                                    window,
                                    cx,
                                ))),
                            BottomDockLayout::LeftAligned => {
                                div()
                                    .flex()
                                    .flex_row()
                                    .h_full()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .flex_1()
                                            .h_full()
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .flex_1()
                                                    .children(self.render_dock(
                                                        DockPosition::Left,
                                                        &self.left_dock,
                                                        window,
                                                        cx,
                                                    ))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .flex_1()
                                                            .overflow_hidden()
                                                            .child(h_flex().flex_1().child(
                                                                self.render_center(window, cx),
                                                            )),
                                                    ),
                                            )
                                            .child(div().w_full().children(self.render_dock(
                                                DockPosition::Bottom,
                                                &self.bottom_dock,
                                                window,
                                                cx,
                                            ))),
                                    )
                                    .children(self.render_dock(
                                        DockPosition::Right,
                                        &self.right_dock,
                                        window,
                                        cx,
                                    ))
                            }
                            BottomDockLayout::RightAligned => {
                                div()
                                    .flex()
                                    .flex_row()
                                    .h_full()
                                    .children(self.render_dock(
                                        DockPosition::Left,
                                        &self.left_dock,
                                        window,
                                        cx,
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .flex_1()
                                            .h_full()
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .flex_1()
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .flex_1()
                                                            .overflow_hidden()
                                                            .child(h_flex().flex_1().child(
                                                                self.render_center(window, cx),
                                                            )),
                                                    )
                                                    .children(self.render_dock(
                                                        DockPosition::Right,
                                                        &self.right_dock,
                                                        window,
                                                        cx,
                                                    )),
                                            )
                                            .child(div().w_full().children(self.render_dock(
                                                DockPosition::Bottom,
                                                &self.bottom_dock,
                                                window,
                                                cx,
                                            ))),
                                    )
                            }
                            BottomDockLayout::Contained => div()
                                .flex()
                                .flex_row()
                                .h_full()
                                .children(self.render_dock(
                                    DockPosition::Left,
                                    &self.left_dock,
                                    window,
                                    cx,
                                ))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_1()
                                        .overflow_hidden()
                                        .child(
                                            h_flex().flex_1().child(self.render_center(window, cx)),
                                        )
                                        .children(self.render_dock(
                                            DockPosition::Bottom,
                                            &self.bottom_dock,
                                            window,
                                            cx,
                                        )),
                                )
                                .children(self.render_dock(
                                    DockPosition::Right,
                                    &self.right_dock,
                                    window,
                                    cx,
                                )),
                        }
                    })
                    .children(self.zoomed.as_ref().and_then(|view| {
                        let zoomed_view = view.upgrade()?;
                        // Seam: the original wrapped the zoomed center view in
                        // the centered-layout side paddings when configured.
                        let overlay = div()
                            .occlude()
                            .absolute()
                            .overflow_hidden()
                            .border_color(DOCK_BORDER)
                            .bg(cx.theme().background)
                            .child(zoomed_view)
                            .inset_0()
                            .shadow_lg();

                        if !self.config.zoomed_padding {
                            return Some(overlay);
                        }

                        Some(match self.zoomed_position {
                            Some(DockPosition::Left) => overlay.right_2().border_r_1(),
                            Some(DockPosition::Right) => overlay.left_2().border_l_1(),
                            Some(DockPosition::Bottom) => overlay.top_2().border_t_1(),
                            None => overlay.top_2().bottom_2().left_2().right_2().border_1(),
                        })
                    })),
            )
            // Toasts float above every dock/pane; the layer self-positions via
            // `absolute`, so it is a plain overlay child of the root.
            .child(self.toast_layer.clone())
            .children(self.render_notifications(window, cx))
            // Modals (welcome/notification/security prompts, pickers) sit above
            // everything, including toasts; the layer self-positions via
            // `absolute`. Core owns only the container — concrete modal views
            // come from the assembly layer via `toggle_modal`.
            .child(self.modal_layer.clone())
    }
}

impl EventEmitter<Event> for Workspace {}

fn join_pane_into_active(
    active_pane: &Entity<Pane>,
    pane: &Entity<Pane>,
    window: &mut Window,
    cx: &mut App,
) {
    if pane == active_pane {
    } else if pane.read(cx).items_len() == 0 {
        pane.update(cx, |_, cx| {
            cx.emit(pane::Event::Remove {
                focus_on_pane: None,
            });
        })
    } else {
        move_all_items(pane, active_pane, window, cx);
    }
}

fn move_all_items(
    from_pane: &Entity<Pane>,
    to_pane: &Entity<Pane>,
    window: &mut Window,
    cx: &mut App,
) {
    let destination_is_different = from_pane != to_pane;
    let mut moved_items = 0;
    let items = from_pane
        .read(cx)
        .items()
        .enumerate()
        .map(|(ix, item)| (ix, item.boxed_clone()))
        .collect::<Vec<_>>();
    for (item_ix, item_handle) in items {
        let ix = item_ix - moved_items;
        if destination_is_different {
            // Close item from previous pane
            from_pane.update(cx, |source, cx| {
                source.remove_item_and_focus_on_pane(ix, false, to_pane.clone(), window, cx);
            });
            moved_items += 1;
        }

        // This automatically removes duplicate items in the pane
        to_pane.update(cx, |destination, cx| {
            destination.add_item(item_handle, true, true, None, window, cx);
            window.focus(&destination.focus_handle(cx), cx)
        });
    }
}

pub fn move_item(
    source: &Entity<Pane>,
    destination: &Entity<Pane>,
    item_id_to_move: EntityId,
    destination_index: usize,
    activate: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let Some((item_ix, item_handle)) = source
        .read(cx)
        .items()
        .enumerate()
        .find(|(_, item_handle)| item_handle.item_id() == item_id_to_move)
        .map(|(ix, item)| (ix, item.boxed_clone()))
    else {
        // Tab was closed during drag
        return;
    };

    if source != destination {
        // Close item from previous pane
        source.update(cx, |source, cx| {
            source.remove_item_and_focus_on_pane(item_ix, false, destination.clone(), window, cx);
        });
    }

    // This automatically removes duplicate items in the pane
    destination.update(cx, |destination, cx| {
        destination.add_item_inner(
            item_handle,
            activate,
            activate,
            activate,
            Some(destination_index),
            window,
            cx,
        );
        if activate {
            window.focus(&destination.focus_handle(cx), cx)
        }
    });
}

pub fn move_active_item(
    source: &Entity<Pane>,
    destination: &Entity<Pane>,
    focus_destination: bool,
    close_if_empty: bool,
    window: &mut Window,
    cx: &mut App,
) {
    if source == destination {
        return;
    }
    let Some(active_item) = source.read(cx).active_item() else {
        return;
    };
    source.update(cx, |source_pane, cx| {
        let item_id = active_item.item_id();
        source_pane.remove_item(item_id, false, close_if_empty, window, cx);
        destination.update(cx, |target_pane, cx| {
            target_pane.add_item(
                active_item,
                focus_destination,
                focus_destination,
                Some(target_pane.items_len()),
                window,
                cx,
            );
        });
    });
}

pub fn clone_active_item(
    workspace: Option<&Entity<Workspace>>,
    workspace_id: Option<WorkspaceId>,
    source: &Entity<Pane>,
    destination: &Entity<Pane>,
    focus_destination: bool,
    window: &mut Window,
    cx: &mut App,
) {
    if source == destination {
        return;
    }
    let Some(active_item) = source.read(cx).active_item() else {
        return;
    };
    if !active_item.can_split(cx) {
        return;
    }
    let destination = destination.downgrade();
    let task = active_item.clone_on_split(workspace_id, window, cx);
    let inner = window.spawn(cx, async move |cx| {
        let Some(clone) = task.await else {
            return;
        };
        destination
            .update_in(cx, |target_pane, window, cx| {
                target_pane.add_item(
                    clone,
                    focus_destination,
                    focus_destination,
                    Some(target_pane.items_len()),
                    window,
                    cx,
                );
            })
            .ok();
    });
    // G12: the workspace owns the await (split clone into a sibling pane);
    // without an owner the result vanishes mid-flight when the App drops it.
    if let Some(workspace) = workspace {
        workspace.update(cx, |workspace, _| workspace._split_task = Some(inner));
    } else {
        inner.detach();
    }
}

#[cfg(test)]
mod tests {
    // Placeholder; pane lifecycle tests live in pane.rs tests.
}

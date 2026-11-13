//! The dock: a fixed-position container of erasable panels, ported from
//! `workspace::dock`.
//!
//! Deliberate deviations from the original (each is a seam a later phase
//! replaces):
//!   * Persistence is omitted: `serialize_workspace` /
//!     `persist_panel_size_state` call sites are dropped (LayoutStore /
//!     workspace-sqlite phase) and `load_persisted_size_state` (KeyValueStore)
//!     does not exist here. The restore *state machine*
//!     ([`Dock::restore_serialized_state`] / [`Dock::finish_restoration`]) is
//!     ported verbatim so the LayoutStore phase can drive it with neutral
//!     [`DockData`].
//!   * The two `observe_global::<SettingsStore>` subscriptions in
//!     `add_panel` (panel moved to another dock; panel default size changed)
//!     become the explicit workspace seams
//!     [`Workspace::handle_panel_position_changed`] and
//!     [`Workspace::handle_panel_default_size_changed`]; the assembly layer
//!     calls them when its settings store changes.
//!   * `Panel::hide_button_setting`, the status-bar `add_hide_button_entry`
//!     menu row and the `StatusItemView` impl on [`PanelButtons`] belong to
//!     the status-bar bridge, not core.
//!   * `remote_id() -> proto::PanelId` becomes
//!     [`slot_id`](PanelHandle::slot_id) with the opaque [`PanelSlotId`].
//!   * Theme colors ([`DOCK_PANEL_BACKGROUND`], [`DOCK_BORDER`]) are opaque
//!     stand-ins until the UI rendering interface exposes live theme colors,
//!     mirroring the `pane_group.rs` bridge.

use anyhow::Context as _;
use gpui::prelude::FluentBuilder;
use gpui::{
    Action, AnyElement, AnyView, App, AppContext, Axis, Context, Entity, EntityId, EventEmitter,
    FocusHandle, Focusable, Hsla, InteractiveElement, IntoElement, KeyContext, MouseButton,
    MouseDownEvent, MouseUpEvent, OperatingSystem, ParentElement, Pixels, Render,
    StatefulInteractiveElement, StyleRefinement, Styled, Subscription, WeakEntity, Window,
    deferred, div, px,
};
use gpui_kit::base::StyledExt;
use std::sync::Arc;

use crate::focus_follows_mouse::FocusFollowsMouse as _;
use crate::modal_layer::ModalLayer;
use crate::pane::Pane;
use crate::panel::{DockPosition, Panel, PanelEvent, PanelSizeState, PanelSlotId};
use crate::settings::FocusFollowsMouse;
use crate::workspace::{self, Event as WorkspaceEvent, Workspace};

pub(crate) const RESIZE_HANDLE_SIZE: Pixels = px(6.);

// Theme-bridge placeholders; see the module doc.
pub(crate) const DOCK_PANEL_BACKGROUND: Hsla = gpui::hsla(0.0, 0.0, 0.14, 1.0);
pub(crate) const DOCK_BORDER: Hsla = gpui::hsla(0.0, 0.0, 0.42, 1.0);

gpui::actions!(
    workspace,
    [
        /// Toggles the left dock.
        ToggleLeftDock,
        /// Toggles the bottom dock.
        ToggleBottomDock,
        /// Toggles the right dock.
        ToggleRightDock,
    ]
);

/// Dock events surfaced to the workspace.
pub enum Event {
    /// The dock's resize handle was double-clicked; the workspace decides
    /// whether every panel or only the active one resets (it owns the
    /// `resize_all_panels_in_dock` config).
    ResetPanelSizesRequested,
}

impl EventEmitter<Event> for Dock {}

/// Drag payload for a dock's resize handle; the workspace root listens for
/// [`gpui::DragMoveEvent<DraggedDock>`] and resizes the matching dock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DraggedDock(pub DockPosition);

impl Render for DraggedDock {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// Per-dock serialized layout state. Named after the original persistence
/// model's `DockData`; the LayoutStore phase maps database/JSON forms to and
/// from this value.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DockData {
    pub visible: bool,
    pub active_panel: Option<String>,
    pub zoom: bool,
}

/// The three docks' serialized state, named after the original persistence
/// model's `DockStructure`.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DockStructure {
    pub left: DockData,
    pub right: DockData,
    pub bottom: DockData,
}

/// Type-erased handle over any dock panel, following the same pattern as
/// `ItemHandle`: the dock stores `Arc<dyn PanelHandle>` and recovers concrete
/// types by downcasting [`PanelHandle::to_any`].
pub trait PanelHandle: Send + Sync {
    fn panel_id(&self) -> EntityId;
    fn persistent_name(&self) -> &'static str;
    fn panel_key(&self) -> &'static str;
    fn position(&self, window: &Window, cx: &App) -> DockPosition;
    fn position_is_valid(&self, position: DockPosition, cx: &App) -> bool;
    fn set_position(&self, position: DockPosition, window: &mut Window, cx: &mut App);
    fn is_zoomed(&self, window: &Window, cx: &App) -> bool;
    fn set_zoomed(&self, zoomed: bool, window: &mut Window, cx: &mut App);
    fn set_active(&self, active: bool, window: &mut Window, cx: &mut App);
    /// Replaces `remote_id() -> Option<proto::PanelId>`.
    fn slot_id(&self) -> Option<PanelSlotId>;
    /// Replaces the original `pane()` accessor: panels that embed a pane
    /// (project panel, outline, search…) expose it to workspace-level
    /// consumers.
    fn pane(&self, cx: &App) -> Option<Entity<Pane>>;
    fn default_size(&self, window: &Window, cx: &App) -> Pixels;
    fn min_size(&self, window: &Window, cx: &App) -> Option<Pixels>;
    fn initial_size_state(&self, window: &Window, cx: &App) -> PanelSizeState;
    fn size_state_changed(&self, window: &mut Window, cx: &mut App);
    fn supports_flexible_size(&self, cx: &App) -> bool;
    fn has_flexible_size(&self, window: &Window, cx: &App) -> bool;
    fn set_flexible_size(&self, flexible: bool, window: &mut Window, cx: &mut App);
    fn icon(&self, window: &Window, cx: &App) -> Option<AnyElement>;
    fn icon_tooltip(&self, window: &Window, cx: &App) -> Option<&'static str>;
    fn toggle_action(&self, window: &Window, cx: &App) -> Box<dyn Action>;
    fn icon_label(&self, window: &Window, cx: &App) -> Option<String>;
    fn panel_focus_handle(&self, cx: &App) -> FocusHandle;
    /// See `Panel::activation_focus_handle`.
    fn activation_focus_handle(&self, cx: &App) -> FocusHandle;
    fn to_any(&self) -> AnyView;
    fn activation_priority(&self, cx: &App) -> u32;
    fn enabled(&self, cx: &App) -> bool;
    fn is_agent_panel(&self, cx: &App) -> bool;
    fn move_to_next_position(&self, window: &mut Window, cx: &mut App) {
        let current_position = self.position(window, cx);
        let next_position = [
            DockPosition::Left,
            DockPosition::Bottom,
            DockPosition::Right,
        ]
        .into_iter()
        .filter(|position| self.position_is_valid(*position, cx))
        .skip_while(|valid_position| *valid_position != current_position)
        .nth(1)
        .unwrap_or(DockPosition::Left);

        self.set_position(next_position, window, cx);
    }
}

impl<T> PanelHandle for Entity<T>
where
    T: Panel,
{
    fn panel_id(&self) -> EntityId {
        Entity::entity_id(self)
    }

    fn persistent_name(&self) -> &'static str {
        T::persistent_name()
    }

    fn panel_key(&self) -> &'static str {
        T::panel_key()
    }

    fn position(&self, window: &Window, cx: &App) -> DockPosition {
        self.read(cx).position(window, cx)
    }

    fn position_is_valid(&self, position: DockPosition, cx: &App) -> bool {
        self.read(cx).position_is_valid(position)
    }

    fn set_position(&self, position: DockPosition, window: &mut Window, cx: &mut App) {
        self.update(cx, |this, cx| this.set_position(position, window, cx))
    }

    fn is_zoomed(&self, window: &Window, cx: &App) -> bool {
        self.read(cx).is_zoomed(window, cx)
    }

    fn set_zoomed(&self, zoomed: bool, window: &mut Window, cx: &mut App) {
        self.update(cx, |this, cx| this.set_zoomed(zoomed, window, cx))
    }

    fn set_active(&self, active: bool, window: &mut Window, cx: &mut App) {
        self.update(cx, |this, cx| this.set_active(active, window, cx))
    }

    fn slot_id(&self) -> Option<PanelSlotId> {
        T::slot_id()
    }

    fn pane(&self, cx: &App) -> Option<Entity<Pane>> {
        self.read(cx).pane()
    }

    fn default_size(&self, window: &Window, cx: &App) -> Pixels {
        self.read(cx).default_size(window, cx)
    }

    fn min_size(&self, window: &Window, cx: &App) -> Option<Pixels> {
        self.read(cx).min_size(window, cx)
    }

    fn initial_size_state(&self, window: &Window, cx: &App) -> PanelSizeState {
        self.read(cx).initial_size_state(window, cx)
    }

    fn size_state_changed(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |this, cx| this.size_state_changed(window, cx))
    }

    fn supports_flexible_size(&self, cx: &App) -> bool {
        self.read(cx).supports_flexible_size()
    }

    fn has_flexible_size(&self, window: &Window, cx: &App) -> bool {
        self.read(cx).has_flexible_size(window, cx)
    }

    fn set_flexible_size(&self, flexible: bool, window: &mut Window, cx: &mut App) {
        self.update(cx, |this, cx| this.set_flexible_size(flexible, window, cx))
    }

    fn icon(&self, window: &Window, cx: &App) -> Option<AnyElement> {
        self.read(cx).icon(window, cx)
    }

    fn icon_tooltip(&self, window: &Window, cx: &App) -> Option<&'static str> {
        self.read(cx).icon_tooltip(window, cx)
    }

    fn toggle_action(&self, _: &Window, cx: &App) -> Box<dyn Action> {
        self.read(cx).toggle_action()
    }

    fn icon_label(&self, window: &Window, cx: &App) -> Option<String> {
        self.read(cx).icon_label(window, cx)
    }

    fn panel_focus_handle(&self, cx: &App) -> FocusHandle {
        self.read(cx).focus_handle(cx)
    }

    fn activation_focus_handle(&self, cx: &App) -> FocusHandle {
        self.read(cx).activation_focus_handle(cx)
    }

    fn to_any(&self) -> AnyView {
        self.clone().into()
    }

    fn activation_priority(&self, cx: &App) -> u32 {
        self.read(cx).activation_priority()
    }

    fn enabled(&self, cx: &App) -> bool {
        self.read(cx).enabled(cx)
    }

    fn is_agent_panel(&self, cx: &App) -> bool {
        self.read(cx).is_agent_panel()
    }
}

impl From<&dyn PanelHandle> for AnyView {
    fn from(val: &dyn PanelHandle) -> Self {
        val.to_any()
    }
}

/// A container with a fixed [`DockPosition`] adjacent to a certain window
/// edge. Can contain multiple panels and show/hide itself with all contents.
pub struct Dock {
    position: DockPosition,
    panel_entries: Vec<PanelEntry>,
    is_open: bool,
    active_panel_index: Option<usize>,
    focus_handle: FocusHandle,
    focus_follows_mouse: FocusFollowsMouse,
    restoration: DockRestoreState,
    zoom_layer_open: bool,
    modal_layer: Entity<ModalLayer>,
    _subscriptions: [Subscription; 2],
}

enum DockRestoreState {
    Restoring { pending: Option<DockData> },
    Finished,
}

impl DockRestoreState {
    fn pending(&self) -> Option<&DockData> {
        match self {
            Self::Restoring { pending } => pending.as_ref(),
            Self::Finished => None,
        }
    }

    fn discard_pending(&mut self) {
        if let Self::Restoring { pending } = self {
            *pending = None;
        }
    }
}

impl Focusable for Dock {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

struct PanelEntry {
    panel: Arc<dyn PanelHandle>,
    size_state: PanelSizeState,
    /// Cached `Panel::default_size` used to detect the assembly layer calling
    /// [`Dock::handle_default_size_changed`] after the value actually moved,
    /// mirroring the original's `SettingsStore` observer.
    last_default_size: Pixels,
    _subscriptions: [Subscription; 2],
}

// pub struct PanelButtons {
//     dock: Entity<Dock>,
// }

fn panel_uses_flexible_width(
    position: DockPosition,
    panel: &dyn PanelHandle,
    window: &Window,
    cx: &App,
) -> bool {
    position.axis() == Axis::Horizontal && panel.has_flexible_size(window, cx)
}

fn resize_panel_entry(
    position: DockPosition,
    entry: &mut PanelEntry,
    size: Option<Pixels>,
    flex: Option<f32>,
    window: &mut Window,
    cx: &mut App,
) -> (&'static str, PanelSizeState) {
    let size = size.map(|size| size.max(RESIZE_HANDLE_SIZE).round());
    let uses_flexible_width = panel_uses_flexible_width(position, entry.panel.as_ref(), window, cx);
    if uses_flexible_width {
        entry.size_state.flex = flex;
    } else {
        entry.size_state.size = size;
    }
    entry.panel.size_state_changed(window, cx);
    (entry.panel.panel_key(), entry.size_state)
}

impl Dock {
    /// Creates the dock and its workspace-side zoom wiring. The caller (the
    /// workspace, which owns the subscriptions) installs the returned wiring
    /// — the workspace constructor cannot update itself here (G16).
    pub fn new(
        position: DockPosition,
        modal_layer: Entity<ModalLayer>,
        focus_follows_mouse: FocusFollowsMouse,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> (Entity<Self>, Vec<Subscription>) {
        let focus_handle = cx.focus_handle();
        let workspace = cx.entity();
        let dock = cx.new(|cx| {
            let focus_subscription =
                cx.on_focus(&focus_handle, window, |dock: &mut Dock, window, cx| {
                    if let Some(active_entry) = dock.active_panel_entry() {
                        active_entry
                            .panel
                            .activation_focus_handle(cx)
                            .focus(window, cx)
                    }
                });
            let zoom_subscription = cx.subscribe(&workspace, |dock, workspace, e: &WorkspaceEvent, cx| {
                if matches!(e, WorkspaceEvent::ZoomChanged) {
                    let is_zoomed = workspace.read(cx).zoomed.is_some();
                    dock.zoom_layer_open = is_zoomed;
                }
            });
            Self {
                position,
                panel_entries: Default::default(),
                active_panel_index: None,
                is_open: false,
                focus_handle: focus_handle.clone(),
                focus_follows_mouse,
                _subscriptions: [focus_subscription, zoom_subscription],
                restoration: DockRestoreState::Restoring { pending: None },
                zoom_layer_open: false,
                modal_layer,
            }
        });

        // G16: these listeners mutate workspace zoom state, so the workspace
        // owns the subscriptions (dock rebuilds must not leak them into the
        // window's focus/observer sets).
        let zoom_focus_subscription = cx.on_focus_in(
            &focus_handle,
            window,
            {
                let dock = dock.downgrade();
                move |workspace: &mut Workspace, window, cx| {
                    let Some(dock) = dock.upgrade() else {
                        return;
                    };
                    let Some(panel) = dock.read(cx).active_panel() else {
                        return;
                    };
                    if panel.is_zoomed(window, cx) {
                        workspace.zoomed = Some(panel.to_any().downgrade());
                        workspace.zoomed_position = Some(position);
                    } else {
                        workspace.zoomed = None;
                        workspace.zoomed_position = None;
                    }
                    cx.emit(workspace::Event::ZoomChanged);
                    workspace.dismiss_zoomed_items_to_reveal(Some(position), window, cx);
                    // Seam: the original also called
                    // `update_active_view_for_followers` (collab crate).
                }
            },
        );
        let zoom_observe_subscription = cx.observe_in(&dock, window, {
            move |workspace, dock, window, cx| {
                if dock.read(cx).is_open()
                    && let Some(panel) = dock.read(cx).active_panel()
                    && panel.is_zoomed(window, cx)
                {
                    workspace.zoomed = Some(panel.to_any().downgrade());
                    workspace.zoomed_position = Some(position);
                    cx.emit(workspace::Event::ZoomChanged);
                    return;
                }
                if workspace.zoomed_position == Some(position) {
                    workspace.zoomed = None;
                    workspace.zoomed_position = None;
                    cx.emit(workspace::Event::ZoomChanged);
                }
            }
        });
        (dock, vec![zoom_focus_subscription, zoom_observe_subscription])
    }

    pub fn position(&self) -> DockPosition {
        self.position
    }

    pub fn is_open(&self) -> bool {
        self.is_open
    }

    fn resizable(&self, cx: &App) -> bool {
        !(self.zoom_layer_open || self.modal_layer.read(cx).has_active_modal())
    }

    pub fn panel<T: Panel>(&self) -> Option<Entity<T>> {
        self.panel_entries
            .iter()
            .find_map(|entry| entry.panel.to_any().downcast::<T>().ok())
    }

    pub fn panel_index_for_type<T: Panel>(&self) -> Option<usize> {
        self.panel_entries
            .iter()
            .position(|entry| entry.panel.to_any().downcast::<T>().is_ok())
    }

    pub fn panel_index_for_persistent_name(&self, ui_name: &str) -> Option<usize> {
        self.panel_entries
            .iter()
            .position(|entry| entry.panel.persistent_name() == ui_name)
    }

    pub fn panel_index_for_slot_id(&self, slot_id: PanelSlotId) -> Option<usize> {
        self.panel_entries
            .iter()
            .position(|entry| entry.panel.slot_id() == Some(slot_id))
    }

    pub fn panel_for_id(&self, panel_id: EntityId) -> Option<&Arc<dyn PanelHandle>> {
        self.panel_entries
            .iter()
            .find(|entry| entry.panel.panel_id() == panel_id)
            .map(|entry| &entry.panel)
    }

    pub fn first_enabled_panel_idx(&mut self, cx: &mut Context<Self>) -> anyhow::Result<usize> {
        self.panel_entries
            .iter()
            .position(|entry| entry.panel.enabled(cx))
            .with_context(|| {
                format!(
                    "Couldn't find any enabled panel for the {} dock.",
                    self.position.label()
                )
            })
    }

    fn active_panel_entry(&self) -> Option<&PanelEntry> {
        self.active_panel_index
            .and_then(|index| self.panel_entries.get(index))
    }

    fn active_panel_entry_mut(&mut self) -> Option<&mut PanelEntry> {
        self.active_panel_index
            .and_then(|index| self.panel_entries.get_mut(index))
    }

    pub fn active_panel_index(&self) -> Option<usize> {
        self.active_panel_index
    }

    pub fn set_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if open != self.is_open {
            self.restoration.discard_pending();
        }
        self.set_open_internal(open, window, cx);
    }

    pub(crate) fn set_open_internal(
        &mut self,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if open != self.is_open {
            self.is_open = open;
            if let Some(active_panel) = self.active_panel_entry() {
                active_panel.panel.set_active(open, window, cx);
            }

            cx.notify();
        }
    }

    pub fn set_panel_zoomed(
        &mut self,
        panel: &AnyView,
        zoomed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for entry in &mut self.panel_entries {
            if entry.panel.panel_id() == panel.entity_id() {
                if zoomed != entry.panel.is_zoomed(window, cx) {
                    entry.panel.set_zoomed(zoomed, window, cx);
                }
            } else if entry.panel.is_zoomed(window, cx) {
                entry.panel.set_zoomed(false, window, cx);
            }
        }

        // Seam: the original serialized the workspace here (LayoutStore).
        cx.notify();
    }

    pub fn zoom_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for entry in &mut self.panel_entries {
            if entry.panel.is_zoomed(window, cx) {
                entry.panel.set_zoomed(false, window, cx);
            }
        }
    }

    pub(crate) fn add_panel<T: Panel>(
        &mut self,
        panel: Entity<T>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let subscriptions = [
            cx.observe(&panel, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &panel,
                window,
                move |this, panel, event, window, cx| match event {
                    PanelEvent::ZoomIn => {
                        this.set_panel_zoomed(&panel.to_any(), true, window, cx);
                        if !PanelHandle::panel_focus_handle(panel, cx).contains_focused(window, cx)
                        {
                            window.focus(&panel.read(cx).activation_focus_handle(cx), cx);
                        }
                        workspace
                            .update(cx, |workspace, cx| {
                                workspace.zoomed = Some(panel.to_any().downgrade());
                                workspace.zoomed_position =
                                    Some(panel.read(cx).position(window, cx));
                                cx.emit(workspace::Event::ZoomChanged);
                            })
                            .ok();
                    }
                    PanelEvent::ZoomOut => {
                        this.set_panel_zoomed(&panel.to_any(), false, window, cx);
                        workspace
                            .update(cx, |workspace, cx| {
                                if workspace.zoomed_position == Some(this.position) {
                                    workspace.zoomed = None;
                                    workspace.zoomed_position = None;
                                    cx.emit(workspace::Event::ZoomChanged);
                                }
                                cx.notify();
                            })
                            .ok();
                    }
                    PanelEvent::Activate => {
                        if let Some(ix) = this
                            .panel_entries
                            .iter()
                            .position(|entry| entry.panel.panel_id() == Entity::entity_id(panel))
                        {
                            this.set_open(true, window, cx);
                            this.activate_panel(ix, window, cx);
                            window.focus(&panel.read(cx).activation_focus_handle(cx), cx);
                        }
                    }
                    PanelEvent::Close => {
                        if this
                            .visible_panel()
                            .is_some_and(|p| p.panel_id() == Entity::entity_id(panel))
                        {
                            this.set_open(false, window, cx);
                        }
                    }
                },
            ),
        ];

        let index = match self
            .panel_entries
            .binary_search_by_key(&panel.read(cx).activation_priority(), |entry| {
                entry.panel.activation_priority(cx)
            }) {
            Ok(ix) => {
                if cfg!(debug_assertions) {
                    panic!(
                        "Panels `{}` and `{}` have the same activation priority. Each panel must have a unique priority so the status bar order is deterministic.",
                        T::panel_key(),
                        self.panel_entries[ix].panel.panel_key()
                    );
                }
                ix
            }
            Err(ix) => ix,
        };
        if let Some(active_index) = self.active_panel_index.as_mut()
            && *active_index >= index
        {
            *active_index += 1;
        }
        let size_state = panel.read(cx).initial_size_state(window, cx);
        let last_default_size = panel.read(cx).default_size(window, cx);

        self.panel_entries.insert(
            index,
            PanelEntry {
                panel: Arc::new(panel.clone()),
                size_state,
                last_default_size,
                _subscriptions: subscriptions,
            },
        );

        self.replay_pending_serialized_state(window, cx);

        if panel.read(cx).starts_open(window, cx) {
            self.activate_panel_internal(index, window, cx);
            self.set_open_internal(true, window, cx);
        }

        cx.notify();
        index
    }

    pub(crate) fn restore_serialized_state(
        &mut self,
        serialized: DockData,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &mut self.restoration {
            DockRestoreState::Restoring { pending } => {
                *pending = Some(serialized);
                self.replay_pending_serialized_state(window, cx);
            }
            DockRestoreState::Finished => {
                let active_panel_missing = serialized
                    .active_panel
                    .as_deref()
                    .filter(|_| serialized.visible)
                    .is_some_and(|name| self.panel_index_for_persistent_name(name).is_none());
                if !active_panel_missing {
                    self.apply_serialized_state(&serialized, window, cx);
                }
            }
        }
    }

    fn replay_pending_serialized_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(serialized) = self.restoration.pending().cloned() else {
            return;
        };
        let waiting_for_active_panel = serialized
            .active_panel
            .as_deref()
            .filter(|_| serialized.visible)
            .is_some_and(|name| self.panel_index_for_persistent_name(name).is_none());
        if waiting_for_active_panel {
            self.set_open_internal(serialized.visible, window, cx);
        } else {
            self.apply_serialized_state(&serialized, window, cx);
            self.restoration.discard_pending();
        }
    }

    fn apply_serialized_state(
        &mut self,
        serialized: &DockData,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(active_panel) = serialized
            .active_panel
            .as_deref()
            .filter(|_| serialized.visible)
            && let Some(idx) = self.panel_index_for_persistent_name(active_panel)
        {
            self.activate_panel_internal(idx, window, cx);
        }
        if serialized.zoom
            && let Some(panel) = self.active_panel()
        {
            panel.set_zoomed(true, window, cx)
        }
        self.set_open_internal(serialized.visible, window, cx);
    }

    pub(crate) fn finish_restoration(&mut self) {
        self.restoration = DockRestoreState::Finished;
    }

    pub fn remove_panel<T: Panel>(
        &mut self,
        panel: &Entity<T>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(panel_ix) = self
            .panel_entries
            .iter()
            .position(|entry| entry.panel.panel_id() == Entity::entity_id(panel))
        {
            if let Some(active_panel_index) = self.active_panel_index.as_mut() {
                match panel_ix.cmp(active_panel_index) {
                    std::cmp::Ordering::Less => {
                        *active_panel_index -= 1;
                    }
                    std::cmp::Ordering::Equal => {
                        self.active_panel_index = None;
                        self.set_open(false, window, cx);
                    }
                    std::cmp::Ordering::Greater => {}
                }
            }

            self.panel_entries.remove(panel_ix);
            cx.notify();

            true
        } else {
            false
        }
    }

    pub fn panels_len(&self) -> usize {
        self.panel_entries.len()
    }

    pub fn has_agent_panel(&self, cx: &App) -> bool {
        self.panel_entries
            .iter()
            .any(|entry| entry.panel.is_agent_panel(cx))
    }

    pub fn activate_panel(&mut self, panel_ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if Some(panel_ix) != self.active_panel_index {
            self.restoration.discard_pending();
        }
        self.activate_panel_internal(panel_ix, window, cx);
    }

    fn activate_panel_internal(
        &mut self,
        panel_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if Some(panel_ix) != self.active_panel_index {
            if let Some(active_panel) = self.active_panel_entry() {
                active_panel.panel.set_active(false, window, cx);
            }

            self.active_panel_index = Some(panel_ix);
            if let Some(active_panel) = self.active_panel_entry() {
                active_panel.panel.set_active(true, window, cx);
            }

            cx.notify();
        }
    }

    pub fn visible_panel(&self) -> Option<&Arc<dyn PanelHandle>> {
        let entry = self.visible_entry()?;
        Some(&entry.panel)
    }

    pub fn active_panel(&self) -> Option<&Arc<dyn PanelHandle>> {
        let panel_entry = self.active_panel_entry()?;
        Some(&panel_entry.panel)
    }

    fn visible_entry(&self) -> Option<&PanelEntry> {
        if self.is_open {
            self.active_panel_entry()
        } else {
            None
        }
    }

    pub fn zoomed_panel(&self, window: &Window, cx: &App) -> Option<Arc<dyn PanelHandle>> {
        let entry = self.visible_entry()?;
        if entry.panel.is_zoomed(window, cx) {
            Some(entry.panel.clone())
        } else {
            None
        }
    }

    pub fn active_panel_size(&self) -> Option<PanelSizeState> {
        if self.is_open {
            self.active_panel_entry().map(|entry| entry.size_state)
        } else {
            None
        }
    }

    pub fn stored_panel_size(
        &self,
        panel: &dyn PanelHandle,
        window: &Window,
        cx: &App,
    ) -> Option<Pixels> {
        self.panel_entries
            .iter()
            .find(|entry| entry.panel.panel_id() == panel.panel_id())
            .map(|entry| {
                entry
                    .size_state
                    .size
                    .unwrap_or_else(|| entry.panel.default_size(window, cx))
            })
    }

    pub fn stored_panel_size_state(&self, panel: &dyn PanelHandle) -> Option<PanelSizeState> {
        self.panel_entries
            .iter()
            .find(|entry| entry.panel.panel_id() == panel.panel_id())
            .map(|entry| entry.size_state)
    }

    pub fn stored_active_panel_size(&self, window: &Window, cx: &App) -> Option<Pixels> {
        if self.is_open {
            self.active_panel_entry().map(|entry| {
                entry
                    .size_state
                    .size
                    .unwrap_or_else(|| entry.panel.default_size(window, cx))
            })
        } else {
            None
        }
    }

    pub fn set_panel_size_state(
        &mut self,
        panel: &dyn PanelHandle,
        size_state: PanelSizeState,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(entry) = self
            .panel_entries
            .iter_mut()
            .find(|entry| entry.panel.panel_id() == panel.panel_id())
        {
            entry.size_state = size_state;
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Seam for the original's second `SettingsStore` observer: when a panel's
    /// `default_size` changes (theme/setting update), its stored fixed size is
    /// dropped so the new default applies. The assembly layer calls
    /// `Workspace::handle_panel_default_size_changed`.
    pub(crate) fn handle_default_size_changed(
        &mut self,
        panel_id: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self
            .panel_entries
            .iter_mut()
            .find(|entry| entry.panel.panel_id() == panel_id)
        else {
            return;
        };
        let default_size = entry.panel.default_size(window, cx);
        if default_size == entry.last_default_size {
            return;
        }
        entry.last_default_size = default_size;
        entry.size_state.size = None;
        entry.panel.size_state_changed(window, cx);
        cx.notify();
    }

    pub fn toggle_panel_flexible_size(
        &mut self,
        panel: &dyn PanelHandle,
        current_size: Option<Pixels>,
        current_flex: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self
            .panel_entries
            .iter_mut()
            .find(|entry| entry.panel.panel_id() == panel.panel_id())
        else {
            return;
        };
        let currently_flexible = entry.panel.has_flexible_size(window, cx);
        if currently_flexible {
            entry.size_state.size = current_size;
        } else {
            entry.size_state.flex = current_flex;
        }
        entry
            .panel
            .set_flexible_size(!currently_flexible, window, cx);
        entry.panel.size_state_changed(window, cx);
        // Seam: the original deferred a `persist_panel_size_state` call here.
        cx.notify();
    }

    fn resize_active_panel(
        &mut self,
        size: Option<Pixels>,
        flex: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let position = self.position;
        if let Some(entry) = self.active_panel_entry_mut() {
            let (_panel_key, _size_state) =
                resize_panel_entry(position, entry, size, flex, window, cx);
            // Seam: the original deferred
            // `workspace.persist_panel_size_state(panel_key, size_state)` here.
            cx.notify();
        }
    }

    /// Resizes the active panel and, when this dock is included in
    /// `resize_all_panels_in_dock`, all panels using the same sizing mode.
    pub fn resize_panel_sizes(
        &mut self,
        size: Option<Pixels>,
        flex: Option<f32>,
        resize_all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if resize_all {
            self.resize_all_panels(size, flex, window, cx);
        } else {
            self.resize_active_panel(size, flex, window, cx);
        }
    }

    /// Resets the active panel, or every panel in the dock when the
    /// workspace says this dock is in `resize_all_panels_in_dock`.
    pub fn reset_panel_sizes(&mut self, resize_all: bool, window: &mut Window, cx: &mut Context<Self>) {
        if resize_all {
            self.reset_all_panel_sizes(window, cx);
        } else {
            self.reset_active_panel_size(window, cx);
        }
    }

    fn reset_active_panel_size(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = PanelSizeState::default();
        self.resize_active_panel(state.size, state.flex, window, cx);
    }

    fn reset_all_panel_sizes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active_entry) = self.active_panel_entry() else {
            return;
        };
        let size =
            (!panel_uses_flexible_width(self.position, active_entry.panel.as_ref(), window, cx))
                .then(|| active_entry.panel.default_size(window, cx));
        self.resize_all_panels(size, None, window, cx);
    }

    fn resize_all_panels(
        &mut self,
        size: Option<Pixels>,
        flex: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active_panel_index) = self.active_panel_index else {
            return;
        };

        let active_panel_uses_flexible_width = {
            let Some(active_entry) = self.panel_entries.get(active_panel_index) else {
                return;
            };
            panel_uses_flexible_width(self.position, active_entry.panel.as_ref(), window, cx)
        };
        for entry in &mut self.panel_entries {
            if panel_uses_flexible_width(self.position, entry.panel.as_ref(), window, cx)
                == active_panel_uses_flexible_width
            {
                // Seam: the original collected the returned
                // (panel_key, size_state) pairs to persist them.
                resize_panel_entry(self.position, entry, size, flex, window, cx);
            }
        }

        cx.notify();
    }

    pub fn toggle_action(&self) -> Box<dyn Action> {
        match self.position {
            DockPosition::Left => ToggleLeftDock.boxed_clone(),
            DockPosition::Bottom => ToggleBottomDock.boxed_clone(),
            DockPosition::Right => ToggleRightDock.boxed_clone(),
        }
    }

    fn dispatch_context(os: OperatingSystem) -> KeyContext {
        let mut dispatch_context = KeyContext::new_with_defaults(os);
        dispatch_context.add("Dock");

        dispatch_context
    }

    pub fn clamp_panel_size(&mut self, max_size: Pixels, window: &Window, cx: &mut Context<Self>) {
        let max_size = (max_size - RESIZE_HANDLE_SIZE).abs();
        let mut clamped = false;
        for entry in &mut self.panel_entries {
            let uses_flexible_width =
                panel_uses_flexible_width(self.position, entry.panel.as_ref(), window, cx);
            if uses_flexible_width {
                continue;
            }

            let size = entry
                .size_state
                .size
                .unwrap_or_else(|| entry.panel.default_size(window, cx));
            if size > max_size {
                entry.size_state.size = Some(max_size.max(RESIZE_HANDLE_SIZE));
                clamped = true;
            }
        }
        if clamped {
            cx.notify();
        }
    }
}

impl Render for Dock {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dispatch_context = Self::dispatch_context(cx.platform_info().os);
        if let Some(entry) = self.visible_entry() {
            let position = self.position;
            let create_resize_handle = || {
                let handle = div()
                    .id("resize-handle")
                    .on_drag(DraggedDock(position), |dock, _, _, cx| {
                        cx.stop_propagation();
                        cx.new(|_| *dock)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|dock, e: &MouseUpEvent, _window, cx| {
                            if e.click_count == 2 {
                                cx.emit(Event::ResetPanelSizesRequested);
                                // Seam: the original serialized the workspace here.
                                cx.stop_propagation();
                            }
                        }),
                    )
                    .occlude();
                match self.position() {
                    DockPosition::Left => deferred(
                        handle
                            .absolute()
                            .right(-RESIZE_HANDLE_SIZE / 2.)
                            .top(px(0.))
                            .h_full()
                            .w(RESIZE_HANDLE_SIZE)
                            .cursor_col_resize(),
                    ),
                    DockPosition::Bottom => deferred(
                        handle
                            .absolute()
                            .top(-RESIZE_HANDLE_SIZE / 2.)
                            .left(px(0.))
                            .w_full()
                            .h(RESIZE_HANDLE_SIZE)
                            .cursor_row_resize(),
                    ),
                    DockPosition::Right => deferred(
                        handle
                            .absolute()
                            .top(px(0.))
                            .left(-RESIZE_HANDLE_SIZE / 2.)
                            .h_full()
                            .w(RESIZE_HANDLE_SIZE)
                            .cursor_col_resize(),
                    ),
                }
            };

            div()
                .id("dock-panel")
                .key_context(dispatch_context)
                .track_focus(&self.focus_handle(cx))
                .focus_follows_mouse(self.focus_follows_mouse, cx)
                .flex()
                // .bg(DOCK_PANEL_BACKGROUND)
                // .border_color(DOCK_BORDER)
                .overflow_hidden()
                .map(|this| match self.position().axis() {
                    // Width and height are always set on the workspace wrapper
                    // in Workspace::render_dock, so fill whatever space the
                    // wrapper provides.
                    Axis::Horizontal => this.w_full().h_full().flex_row(),
                    Axis::Vertical => this.h_full().w_full().flex_col(),
                })
                .map(|this| match self.position() {
                    DockPosition::Left => this.border_r_1(),
                    DockPosition::Right => this.border_l_1(),
                    DockPosition::Bottom => this.border_t_1(),
                })
                .child(
                    div()
                        .map(|this| match self.position().axis() {
                            Axis::Horizontal => this.w_full().h_full(),
                            Axis::Vertical => this.h_full().w_full(),
                        })
                        .child(
                            entry
                                .panel
                                .to_any()
                                .cached(StyleRefinement::default().v_flex().size_full()),
                        ),
                )
                .when(self.resizable(cx), |this| {
                    this.child(create_resize_handle())
                })
        } else {
            div()
                .id("dock-panel")
                .key_context(dispatch_context)
                .track_focus(&self.focus_handle(cx))
        }
    }
}

// impl PanelButtons {
//     pub fn new(dock: Entity<Dock>, cx: &mut Context<Self>) -> Self {
//         cx.observe(&dock, |_, _, cx| cx.notify()).detach();
//         // Seam: the original also observed the global SettingsStore.
//         Self { dock }
//     }
// }
//
// impl Render for PanelButtons {
//     fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
//         let dock = self.dock.read(cx);
//         let active_index = dock.active_panel_index;
//         let is_open = dock.is_open;
//         let dock_position = dock.position;
//
//         let (menu_anchor, menu_attach) = match dock.position {
//             DockPosition::Left => (Anchor::BottomLeft, Anchor::TopLeft),
//             DockPosition::Bottom | DockPosition::Right => (Anchor::BottomRight, Anchor::TopRight),
//         };
//
//         let dock_entity = self.dock.clone();
//         let workspace = dock.workspace.clone();
//         let mut buttons: Vec<_> = dock
//             .panel_entries
//             .iter()
//             .enumerate()
//             .filter_map(|(i, entry)| {
//                 let icon = entry.panel.icon(window, cx)?;
//                 let icon_tooltip = entry
//                     .panel
//                     .icon_tooltip(window, cx)
//                     .ok_or_else(|| {
//                         anyhow::anyhow!("can't render a panel button without an icon tooltip")
//                     })
//                     .log_err()?;
//                 let name = entry.panel.persistent_name();
//                 let panel = entry.panel.clone();
//                 let supports_flexible = panel.supports_flexible_size(cx);
//                 let currently_flexible = panel.has_flexible_size(window, cx);
//                 let dock_for_menu = dock_entity.clone();
//                 let workspace_for_menu = workspace.clone();
//
//                 let is_active_button = Some(i) == active_index && is_open;
//                 let (action, tooltip) = if is_active_button {
//                     let action = dock.toggle_action();
//
//                     let tooltip: SharedString =
//                         format!("Close {} Dock", dock.position.label()).into();
//
//                     (action, tooltip)
//                 } else {
//                     let action = entry.panel.toggle_action(window, cx);
//
//                     (action, icon_tooltip.into())
//                 };
//
//                 let focus_handle = dock.focus_handle(cx);
//                 let icon_label = entry.panel.icon_label(window, cx);
//
//                 Some(
//                     right_click_menu(name)
//                         .menu(move |window, cx| {
//                             const POSITIONS: [DockPosition; 3] = [
//                                 DockPosition::Left,
//                                 DockPosition::Right,
//                                 DockPosition::Bottom,
//                             ];
//
//                             ContextMenu::build(window, cx, |mut menu, _, cx| {
//                                 let mut has_position_entries = false;
//                                 for position in POSITIONS {
//                                     if panel.position_is_valid(position, cx) {
//                                         let is_current = position == dock_position;
//                                         let panel = panel.clone();
//                                         menu = menu.toggleable_entry(
//                                             format!("Dock {}", position.label()),
//                                             is_current,
//                                             ui::IconPosition::Start,
//                                             None,
//                                             move |window, cx| {
//                                                 if !is_current {
//                                                     panel.set_position(position, window, cx);
//                                                 }
//                                             },
//                                         );
//                                         has_position_entries = true;
//                                     }
//                                 }
//                                 if supports_flexible {
//                                     if has_position_entries {
//                                         menu = menu.separator();
//                                     }
//                                     let panel_for_flex = panel.clone();
//                                     let dock_for_flex = dock_for_menu.clone();
//                                     let workspace_for_flex = workspace_for_menu.clone();
//                                     menu = menu.toggleable_entry(
//                                         "Flex Width",
//                                         currently_flexible,
//                                         ui::IconPosition::Start,
//                                         None,
//                                         move |window, cx| {
//                                             if !currently_flexible {
//                                                 if let Some(ws) = workspace_for_flex.upgrade() {
//                                                     ws.update(cx, |workspace, cx| {
//                                                         workspace.toggle_dock_panel_flexible_size(
//                                                             &dock_for_flex,
//                                                             panel_for_flex.as_ref(),
//                                                             window,
//                                                             cx,
//                                                         );
//                                                     });
//                                                 }
//                                             }
//                                         },
//                                     );
//                                     let panel_for_fixed = panel.clone();
//                                     let dock_for_fixed = dock_for_menu.clone();
//                                     let workspace_for_fixed = workspace_for_menu.clone();
//                                     menu = menu.toggleable_entry(
//                                         "Fixed Width",
//                                         !currently_flexible,
//                                         ui::IconPosition::Start,
//                                         None,
//                                         move |window, cx| {
//                                             if currently_flexible {
//                                                 if let Some(ws) = workspace_for_fixed.upgrade() {
//                                                     ws.update(cx, |workspace, cx| {
//                                                         workspace.toggle_dock_panel_flexible_size(
//                                                             &dock_for_fixed,
//                                                             panel_for_fixed.as_ref(),
//                                                             window,
//                                                             cx,
//                                                         );
//                                                     });
//                                                 }
//                                             }
//                                         },
//                                     );
//                                 }
//                                 // Seam: the original appended the status-bar
//                                 // "hide button" entry from
//                                 // `panel.hide_button_setting`.
//                                 menu
//                             })
//                         })
//                         .anchor(menu_anchor)
//                         .attach(menu_attach)
//                         .trigger(move |is_active, _window, _cx| {
//                             // Include active state in element ID to invalidate the cached
//                             // tooltip when panel state changes (e.g., via keyboard shortcut)
//                             let button = IconButton::new((name, is_active_button as u64), icon)
//                                 .icon_size(ui::IconSize::Small)
//                                 .toggle_state(is_active_button)
//                                 .tab_index(0isize)
//                                 .aria_label(icon_tooltip)
//                                 .on_click({
//                                     let action = action.boxed_clone();
//                                     move |_, window, cx| {
//                                         window.focus(&focus_handle, cx);
//                                         window.dispatch_action(action.boxed_clone(), cx)
//                                     }
//                                 })
//                                 .when(!is_active, |this| {
//                                     this.tooltip(move |_window, cx| {
//                                         Tooltip::for_action(tooltip.clone(), &*action, cx)
//                                     })
//                                 });
//
//                             div().relative().child(button).when_some(
//                                 icon_label
//                                     .clone()
//                                     .filter(|_| !is_active_button)
//                                     .and_then(|label| label.parse::<usize>().ok()),
//                                 |this, count| this.child(CountBadge::new(count)),
//                             )
//                         }),
//                 )
//             })
//             .collect();
//
//         if dock_position == DockPosition::Right {
//             buttons.reverse();
//         }
//
//         let has_buttons = !buttons.is_empty();
//
//         h_flex()
//             .gap_1()
//             .when(
//                 has_buttons
//                     && (dock.position == DockPosition::Bottom
//                         || dock.position == DockPosition::Right),
//                 |this| this.child(Divider::vertical().color(DividerColor::Border)),
//             )
//             .children(buttons)
//             .when(has_buttons && dock.position == DockPosition::Left, |this| {
//                 this.child(Divider::vertical().color(DividerColor::Border))
//             })
//     }
// }

#[cfg(any(test, feature = "test-support"))]
pub mod test {
    use super::*;
    use gpui::{AnyElement, App, Context, EventEmitter, Window, div, px};

    pub struct TestPanel {
        pub position: DockPosition,
        pub zoomed: bool,
        pub active: bool,
        pub focus_handle: FocusHandle,
        pub activation_focus_handle: Option<FocusHandle>,
        pub default_size: Pixels,
        pub flexible: bool,
        pub activation_priority: u32,
    }
    gpui::actions!(test_only, [ToggleTestPanel]);

    impl EventEmitter<PanelEvent> for TestPanel {}

    impl TestPanel {
        pub fn new(position: DockPosition, activation_priority: u32, cx: &mut App) -> Self {
            Self {
                position,
                zoomed: false,
                active: false,
                focus_handle: cx.focus_handle(),
                activation_focus_handle: None,
                default_size: px(300.),
                flexible: false,
                activation_priority,
            }
        }

        pub fn new_flexible(
            position: DockPosition,
            activation_priority: u32,
            cx: &mut App,
        ) -> Self {
            Self {
                flexible: true,
                ..Self::new(position, activation_priority, cx)
            }
        }

        pub fn new_with_activation_child(
            position: DockPosition,
            activation_priority: u32,
            cx: &mut App,
        ) -> Self {
            Self {
                activation_focus_handle: Some(cx.focus_handle()),
                ..Self::new(position, activation_priority, cx)
            }
        }
    }

    impl Render for TestPanel {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("test")
                .track_focus(&self.focus_handle(cx))
                .children(self.activation_focus_handle.iter().map(|focus_handle| {
                    div().id("test-activation-child").track_focus(focus_handle)
                }))
        }
    }

    impl Panel for TestPanel {
        fn activation_focus_handle(&self, cx: &App) -> FocusHandle {
            self.activation_focus_handle
                .clone()
                .unwrap_or_else(|| self.focus_handle(cx))
        }

        fn persistent_name() -> &'static str {
            "TestPanel"
        }

        fn panel_key() -> &'static str {
            "TestPanel"
        }

        fn position(&self, _window: &Window, _: &App) -> DockPosition {
            self.position
        }

        fn position_is_valid(&self, _: DockPosition) -> bool {
            true
        }

        fn set_position(&mut self, position: DockPosition, _: &mut Window, _: &mut Context<Self>) {
            self.position = position;
        }

        fn default_size(&self, _window: &Window, _: &App) -> Pixels {
            self.default_size
        }

        fn initial_size_state(&self, _window: &Window, _: &App) -> PanelSizeState {
            PanelSizeState {
                size: None,
                flex: None,
            }
        }

        fn supports_flexible_size(&self) -> bool {
            self.flexible
        }

        fn has_flexible_size(&self, _window: &Window, _: &App) -> bool {
            self.flexible
        }

        fn set_flexible_size(
            &mut self,
            flexible: bool,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) {
            self.flexible = flexible;
        }

        fn icon(&self, _window: &Window, _: &App) -> Option<AnyElement> {
            None
        }

        fn icon_tooltip(&self, _window: &Window, _cx: &App) -> Option<&'static str> {
            None
        }

        fn toggle_action(&self) -> Box<dyn Action> {
            ToggleTestPanel.boxed_clone()
        }

        fn is_zoomed(&self, _window: &Window, _: &App) -> bool {
            self.zoomed
        }

        fn set_zoomed(&mut self, zoomed: bool, _window: &mut Window, _cx: &mut Context<Self>) {
            self.zoomed = zoomed;
        }

        fn set_active(&mut self, active: bool, _window: &mut Window, _cx: &mut Context<Self>) {
            self.active = active;
        }

        fn activation_priority(&self) -> u32 {
            self.activation_priority
        }
    }

    impl Focusable for TestPanel {
        fn focus_handle(&self, _cx: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test::TestPanel;
    use super::*;
    use crate::panel::{PanelEvent, PanelSizeState};
    use crate::settings::PaneConfig;
    use crate::workspace::Workspace;
    use gpui::{TestAppContext, VisualTestContext, px, size};

    fn build_workspace(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        // The pane tab strip renders through ui's EditorTabs (the ely port,
        // gpui-kit themed) beside
        // gpui-component's chrome; both libraries' theme globals are read at
        // draw time, and headless windows need them first.
        cx.update(gpui_kit::component::theme::init);
        cx.update(ely_core::init_for_tests);
        cx.add_window_view(|window, cx| Workspace::new(None, PaneConfig::default(), window, cx))
    }

    fn draw_window(window_cx: &mut VisualTestContext) {
        window_cx.update(|window, cx| {
            let arena_clear = window.draw(cx);
            arena_clear.clear(cx);
        });
    }

    fn new_panel(
        window_cx: &mut VisualTestContext,
        position: DockPosition,
        activation_priority: u32,
    ) -> Entity<TestPanel> {
        window_cx
            .update(|_window, cx| cx.new(|cx| TestPanel::new(position, activation_priority, cx)))
    }

    fn panel_ids(dock: &Dock) -> Vec<EntityId> {
        dock.panel_entries
            .iter()
            .map(|entry| entry.panel.panel_id())
            .collect()
    }

    #[gpui::test]
    async fn panels_are_ordered_by_activation_priority(cx: &mut TestAppContext) {
        let (workspace, window_cx) = build_workspace(cx);
        let late = new_panel(window_cx, DockPosition::Left, 20);
        let early = new_panel(window_cx, DockPosition::Left, 5);

        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.add_panel(late.clone(), window, cx);
            workspace.add_panel(early.clone(), window, cx);
        });
        draw_window(window_cx);

        let ids =
            window_cx.update(|_window, cx| panel_ids(workspace.read(cx).left_dock().read(cx)));
        assert_eq!(ids, vec![early.entity_id(), late.entity_id()]);

        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.toggle_dock(DockPosition::Left, window, cx);
            workspace.left_dock().update(cx, |dock, cx| {
                dock.activate_panel(1, window, cx);
            });
        });
        window_cx.update(|_window, cx| {
            let visible = workspace
                .read(cx)
                .left_dock()
                .read(cx)
                .visible_panel()
                .expect("dock should have a visible panel")
                .panel_id();
            assert_eq!(visible, late.entity_id());
        });
    }

    #[gpui::test]
    async fn toggle_dock_opens_and_closes(cx: &mut TestAppContext) {
        let (workspace, window_cx) = build_workspace(cx);
        let panel = new_panel(window_cx, DockPosition::Left, 1);
        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.add_panel(panel.clone(), window, cx);
        });
        draw_window(window_cx);

        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.toggle_dock(DockPosition::Left, window, cx);
        });
        window_cx.update(|_window, cx| {
            let dock = workspace.read(cx).left_dock().read(cx);
            assert!(dock.is_open());
            assert_eq!(
                dock.visible_panel().map(|p| p.panel_id()),
                Some(panel.entity_id())
            );
        });

        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.toggle_dock(DockPosition::Left, window, cx);
        });
        assert!(!window_cx.update(|_window, cx| workspace.read(cx).left_dock().read(cx).is_open()));
    }

    #[gpui::test]
    async fn activate_and_close_panel_events_drive_the_dock(cx: &mut TestAppContext) {
        let (workspace, window_cx) = build_workspace(cx);
        let panel = new_panel(window_cx, DockPosition::Left, 1);
        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.add_panel(panel.clone(), window, cx);
        });
        draw_window(window_cx);

        panel.update_in(window_cx, |_panel, _window, cx| {
            cx.emit(PanelEvent::Activate)
        });
        window_cx.update(|_window, cx| {
            let dock = workspace.read(cx).left_dock().read(cx);
            assert!(dock.is_open());
            assert_eq!(
                dock.active_panel().map(|p| p.panel_id()),
                Some(panel.entity_id())
            );
        });

        panel.update_in(window_cx, |_panel, _window, cx| cx.emit(PanelEvent::Close));
        assert!(!window_cx.update(|_window, cx| workspace.read(cx).left_dock().read(cx).is_open()));
    }

    #[gpui::test]
    async fn panel_zoom_events_sync_workspace_zoom_state(cx: &mut TestAppContext) {
        let (workspace, window_cx) = build_workspace(cx);
        let panel = new_panel(window_cx, DockPosition::Left, 1);
        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.add_panel(panel.clone(), window, cx);
        });
        draw_window(window_cx);

        // The zoom-sync observer in `Dock::new` only mirrors an open dock's
        // active panel into the workspace zoom state.
        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.toggle_dock(DockPosition::Left, window, cx);
        });

        panel.update_in(window_cx, |_panel, _window, cx| cx.emit(PanelEvent::ZoomIn));
        window_cx.update(|_window, cx| {
            let workspace = workspace.read(cx);
            assert_eq!(workspace.zoomed_position, Some(DockPosition::Left));
            assert!(workspace.zoomed.is_some());
            assert!(panel.read(cx).zoomed);
        });

        panel.update_in(window_cx, |_panel, _window, cx| {
            cx.emit(PanelEvent::ZoomOut)
        });
        window_cx.update(|_window, cx| {
            let workspace = workspace.read(cx);
            assert_eq!(workspace.zoomed_position, None);
            assert!(workspace.zoomed.is_none());
            assert!(!panel.read(cx).zoomed);
        });
    }

    #[gpui::test]
    async fn restoration_waits_for_the_referenced_panel(cx: &mut TestAppContext) {
        let (workspace, window_cx) = build_workspace(cx);

        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.left_dock().update(cx, |dock, cx| {
                dock.restore_serialized_state(
                    DockData {
                        visible: true,
                        active_panel: Some("TestPanel".into()),
                        zoom: false,
                    },
                    window,
                    cx,
                );
            });
        });
        // The dock reveals itself but has no panel to activate yet.
        window_cx.update(|_window, cx| {
            let dock = workspace.read(cx).left_dock().read(cx);
            assert!(dock.is_open());
            assert!(dock.active_panel().is_none());
        });

        let panel = new_panel(window_cx, DockPosition::Left, 1);
        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.add_panel(panel.clone(), window, cx);
        });
        window_cx.update(|_window, cx| {
            let dock = workspace.read(cx).left_dock().read(cx);
            assert_eq!(
                dock.active_panel().map(|p| p.panel_id()),
                Some(panel.entity_id())
            );
        });

        // Once restoration finished, later state applies immediately even
        // when the named panel cannot be found.
        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.finish_dock_restoration(cx);
            workspace.left_dock().update(cx, |dock, cx| {
                dock.restore_serialized_state(
                    DockData {
                        visible: false,
                        active_panel: Some("Missing".into()),
                        zoom: false,
                    },
                    window,
                    cx,
                );
            });
        });
        assert!(!window_cx.update(|_window, cx| workspace.read(cx).left_dock().read(cx).is_open()));
    }

    #[gpui::test]
    async fn position_change_moves_panel_between_docks(cx: &mut TestAppContext) {
        let (workspace, window_cx) = build_workspace(cx);
        let panel = new_panel(window_cx, DockPosition::Left, 1);
        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.add_panel(panel.clone(), window, cx);
            workspace.toggle_dock(DockPosition::Left, window, cx);
        });
        draw_window(window_cx);

        panel.update_in(window_cx, |panel, _window, _cx| {
            panel.position = DockPosition::Bottom;
        });
        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.handle_panel_position_changed(&panel, window, cx);
        });

        window_cx.update(|_window, cx| {
            assert!(
                workspace
                    .read(cx)
                    .left_dock()
                    .read(cx)
                    .active_panel()
                    .is_none()
            );
            // The dock was visible before the move, so the new dock opens
            // with the panel active.
            let bottom = workspace.read(cx).bottom_dock().read(cx);
            assert!(bottom.is_open());
            assert_eq!(
                bottom.visible_panel().map(|p| p.panel_id()),
                Some(panel.entity_id())
            );
        });
    }

    #[gpui::test]
    async fn clamp_panel_size_limits_fixed_sizes(cx: &mut TestAppContext) {
        let (workspace, window_cx) = build_workspace(cx);
        let panel = new_panel(window_cx, DockPosition::Left, 1);
        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.add_panel(panel.clone(), window, cx);
        });
        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.set_panel_size_state::<TestPanel>(
                PanelSizeState {
                    size: Some(px(5000.)),
                    flex: None,
                },
                window,
                cx,
            );
        });

        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.left_dock().update(cx, |dock, cx| {
                dock.clamp_panel_size(px(806.), window, cx);
            });
        });
        window_cx.update(|_window, cx| {
            let dock = workspace.read(cx).left_dock().read(cx);
            let entry = dock
                .panel_for_id(panel.entity_id())
                .expect("panel should still be in the left dock");
            let stored = dock
                .stored_panel_size_state(entry.as_ref())
                .expect("entry should have stored size state");
            assert_eq!(stored.size, Some(px(800.)));
        });
    }

    /// G2 seam regression: a window resize (render → prepaint) must clamp an
    /// oversized dock panel even though the canvas load callback no longer
    /// touches the docks directly — the clamp runs in the deferred effect.
    #[gpui::test]
    async fn a_window_resize_clamps_oversized_panels(cx: &mut TestAppContext) {
        let (workspace, window_cx) = build_workspace(cx);
        let panel = new_panel(window_cx, DockPosition::Left, 1);
        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.add_panel(panel.clone(), window, cx);
        });
        workspace.update_in(window_cx, |workspace, window, cx| {
            workspace.set_panel_size_state::<TestPanel>(
                PanelSizeState {
                    size: Some(px(5000.)),
                    flex: None,
                },
                window,
                cx,
            );
        });

        // Resize the window far below the panel's stored size, then let the
        // workspace render: prepaint records the new bounds and the deferred
        // effect clamps.
        let shrunk_width =
            window_cx.update(|window, _| window.bounds().size.width / 4.0);
        window_cx.simulate_resize(size(shrunk_width, px(800.)));
        window_cx.run_until_parked();

        window_cx.update(|_window, cx| {
            let dock = workspace.read(cx).left_dock().read(cx);
            let entry = dock
                .panel_for_id(panel.entity_id())
                .expect("panel should still be in the left dock");
            let stored = dock
                .stored_panel_size_state(entry.as_ref())
                .expect("entry should have stored size state");
            // (shrunk width − resize handle) is the clamp ceiling; assert
            // against the observed width so the display default can't drift.
            assert_eq!(
                stored.size,
                Some((shrunk_width - px(6.)).max(px(6.))),
                "an oversized panel must clamp to the shrunk window"
            );
        });
    }
}

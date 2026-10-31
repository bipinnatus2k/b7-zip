//! A runnable demonstration of `workspace_core` with no Zed application
//! services. The project side effects the real `workspace` crate reaches for
//! are replaced by `workspace_project::SimpleProjectModel` (a `WorkspaceModel`)
//! and [`MockItem`] (an [`Item`]), so the full pane/item lifecycle — add,
//! activate, close, split, pin, zoom, save, and navigation history with the
//! reopen [`workspace_core::workspace::ItemOpener`] seam — runs end to end
//! against the decoupled core. The account/login and auto-updater flows are
//! replaced by `workspace_zed::MockZedServices`, a task-driven mock whose
//! `ZedServiceEvent`s surface as toasts through the window root.
//!
//! `cargo run` opens a window; the toolbar buttons and tabs drive every
//! lifecycle operation. The `#[cfg(test)]` module exercises the same path
//! headlessly via gpui's test context.

use anyhow::Result;
use gpui::{
    Action, AnyElement, AnyView, App, Bounds, ClickEvent, Context, DismissEvent, Entity,
    EventEmitter, FocusHandle, Focusable, Pixels, Render, SharedString, Subscription, Task,
    WeakEntity, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use gpui_platform::application;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use util::ResultExt as _;
use workspace_core::dock::{DockData, DockStructure};
use workspace_core::item::{
    Item, ItemEvent, ItemHandle, SaveIntent, SaveOptions, SerializableItem,
};
use workspace_core::layout::ItemId;
use workspace_core::leader::LeaderId;
use workspace_core::modal_layer::ModalView;
use workspace_core::nav_history::NavigationEntry;
use workspace_core::notifications::{Notification, NotificationId, SuppressEvent};
use workspace_core::pane::Pane;
use workspace_core::panel::{DockPosition, Panel, PanelEvent};
use workspace_core::search::{SearchQuery, SearchToken, SearchableItemHandle};
use workspace_core::split::SplitDirection;
use workspace_core::status_bar::{StatusBar, StatusItemView};
use workspace_core::toast_layer::{ToastAction, ToastView};
use workspace_core::toolbar::{ToolbarItemEvent, ToolbarItemLocation, ToolbarItemView};
use workspace_core::window_title::{WindowTitleContext, render_window_title_format};
use workspace_core::workspace::{Workspace, clone_active_item, move_active_item, move_item};
use workspace_core::{ModelHandle, WorkspaceId, WorkspacePath};
use workspace_project::SimpleProjectModel;
use workspace_zed::{BufferSearchItem, MockZedServices, ZedSearchQuery, ZedServiceEvent};

/// Records the label of every [`MockItem`] whose `save` ran, so the save glue
/// can be verified end to end through core's public
/// [`Workspace::save_active_item`] path (no other code path writes here).
static SAVED_ITEMS: LazyLock<Mutex<Vec<String>>> = LazyLock::new(|| Mutex::new(Vec::new()));
//
// /// Records the project ids the leader's status box asked us to join, standing in
// /// for the real `join_in_room_project` call (no room to join here).
// static JOINED_PROJECTS: LazyLock<Mutex<Vec<u64>>> = LazyLock::new(|| Mutex::new(Vec::new()));

/// Stand-in for an editor item. It renders its text and reports the save as an
/// immediate success, so the save-on-close flow completes without a real buffer.
struct MockItem {
    focus_handle: FocusHandle,
    text: SharedString,
    workspace_path: Option<WorkspacePath>,
    dirty: bool,
}

impl MockItem {
    fn new(text: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            text: text.into(),
            workspace_path: None,
            dirty: false,
        }
    }

    /// A mock item that reports itself dirty, so `Pane::close_clean_items` keeps it
    /// while closing the clean ones.
    #[cfg(test)]
    fn with_dirty(text: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            text: text.into(),
            workspace_path: None,
            dirty: true,
        }
    }

    /// A mock item that reports a workspace path, so closing it keeps it in the
    /// navigation history (pathless items are purged) and history navigation can
    /// reopen it through the [`workspace_core::workspace::ItemOpener`] seam.
    fn with_path(
        text: impl Into<SharedString>,
        workspace_path: WorkspacePath,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            text: text.into(),
            workspace_path: Some(workspace_path),
            dirty: false,
        }
    }
}

impl Focusable for MockItem {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<ItemEvent> for MockItem {}

impl Render for MockItem {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_4()
            .bg(rgb(0x1e1e1e))
            .text_color(rgb(0xffffff))
            .child(self.text.clone())
    }
}

impl Item for MockItem {
    type Event = ItemEvent;

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        self.text.clone()
    }

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
        f(event.clone());
    }

    fn workspace_path(&self, _cx: &App) -> Option<WorkspacePath> {
        self.workspace_path.clone()
    }

    fn is_dirty(&self, _cx: &App) -> bool {
        self.dirty
    }

    // Reports saveable so `Pane::save_item`'s `can_save` gate lets
    // `Workspace::save_active_item` reach this item's `save`.
    fn can_save(&self, _cx: &App) -> bool {
        true
    }

    fn save(
        &mut self,
        _model: Box<dyn ModelHandle>,
        _options: SaveOptions,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        SAVED_ITEMS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(self.text.to_string());
        Task::ready(Ok(()))
    }

    fn save_as(
        &mut self,
        _model: Box<dyn ModelHandle>,
        _path: WorkspacePath,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn can_split(&self) -> bool {
        true
    }

    fn clone_on_split(
        &self,
        _workspace_id: Option<WorkspaceId>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<Entity<Self>>> {
        let text = self.text.clone();
        let workspace_path = self.workspace_path.clone();
        let dirty = self.dirty;
        Task::ready(Some(cx.new(move |cx| MockItem {
            focus_handle: cx.focus_handle(),
            text,
            workspace_path,
            dirty,
        })))
    }
}

/// Making the item serializable lets the layout registry round-trip it by kind.
/// A restored item is a fresh entity, so its id only survives as the payload
/// handed to `deserialize` — the label rebuilds from it, which is exactly what
/// the persistence test compares against.
impl SerializableItem for MockItem {
    fn serialized_item_kind() -> &'static str {
        "Mock"
    }

    fn cleanup(
        _workspace_id: WorkspaceId,
        _alive_items: Vec<ItemId>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn deserialize(
        _model: Box<dyn ModelHandle>,
        _workspace: WeakEntity<Workspace>,
        _workspace_id: WorkspaceId,
        item_id: ItemId,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Entity<Self>>> {
        Task::ready(Ok(cx.new(|cx| MockItem::new(format!("item {item_id}"), cx))))
    }

    fn serialize(
        &mut self,
        _workspace: &mut Workspace,
        _item_id: ItemId,
        _closing: bool,
        _cx: &mut Context<Self>,
    ) -> Option<Task<Result<()>>> {
        Some(Task::ready(Ok(())))
    }

    fn should_serialize(&self, _event: &Self::Event) -> bool {
        false
    }
}

/// Stand-in for the project-layer "open an item by path" capability.
///
/// Installed on the workspace via [`Workspace::set_item_opener`], it is what
/// core calls when history navigation points at an item that is no longer open:
/// it rebuilds a [`MockItem`] for `path`, drops it into `pane`, and reports
/// whether the reopened item became the active one (so core can recurse further
/// back/forward if it did not). A real shell would route this through
/// `Project::open` instead.
fn mock_item_opener(
    _workspace: &mut Workspace,
    pane: Entity<Pane>,
    _entry: NavigationEntry,
    path: WorkspacePath,
    _abs_path: Option<PathBuf>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Task<anyhow::Result<bool>> {
    let prev_active_id =
        pane.read_with(cx, |pane, _| pane.active_item().map(|item| item.item_id()));
    let item: Box<dyn ItemHandle> =
        Box::new(cx.new(|cx| MockItem::with_path(format!("reopened {}", path.path), path, cx)));
    pane.update(cx, |pane, cx| {
        pane.add_item(item, true, true, None, window, cx);
    });
    let now_active_id = pane.read_with(cx, |pane, _| pane.active_item().map(|item| item.item_id()));
    Task::ready(Ok(
        now_active_id.is_some() && now_active_id != prev_active_id
    ))
}

/// Stand-in for a real workspace toast (update-available, saving, etc.). Core
/// owns the [`ToastLayer`] but not concrete toast views, so the example provides
/// this one to drive the overlay end-to-end.
struct MockToastView {
    focus_handle: FocusHandle,
    message: SharedString,
}

impl MockToastView {
    fn new(message: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            message: message.into(),
        }
    }
}

impl Focusable for MockToastView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<DismissEvent> for MockToastView {}

impl Render for MockToastView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("mock-toast")
            .track_focus(&self.focus_handle)
            .occlude()
            .m_2()
            .px_4()
            .py_2()
            .rounded_md()
            .bg(rgb(0x333333))
            .text_color(rgb(0xffffff))
            .child(self.message.clone())
    }
}

impl ToastView for MockToastView {
    fn action(&self) -> Option<ToastAction> {
        None
    }
}

/// Stand-in for a real workspace modal (welcome page, notification, security
/// prompt). Core owns the [`workspace_core::modal_layer::ModalLayer`] container
/// and now renders it into the frame, but not concrete modal views, so the
/// example provides this one to drive the modal overlay end-to-end.
struct MockModalView {
    focus_handle: FocusHandle,
    message: SharedString,
}

impl MockModalView {
    fn new(message: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            message: message.into(),
        }
    }
}

impl Focusable for MockModalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<DismissEvent> for MockModalView {}

impl Render for MockModalView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("mock-modal")
            .track_focus(&self.focus_handle)
            .m_2()
            .px_6()
            .py_4()
            .rounded_md()
            .bg(rgb(0x444444))
            .text_color(rgb(0xffffff))
            .child(self.message.clone())
    }
}

impl ModalView for MockModalView {}

/// Stand-in for the real Zed dock panels (project panel, terminal, agent...).
/// `workspace_core` routes a panel to the [`Dock`] matching its
/// [`DockPosition`], so the example needs one panel type per dock; the macro
/// keeps them identical apart from the label, toggle action and priority.
macro_rules! dock_panel {
    ($name:ident, $label:expr, $toggle_action:ident, $position:expr, $priority:expr) => {
        struct $name {
            focus_handle: FocusHandle,
            position: DockPosition,
            zoomed: bool,
        }

        impl $name {
            fn new(cx: &mut Context<Self>) -> Self {
                Self {
                    focus_handle: cx.focus_handle(),
                    position: $position,
                    zoomed: false,
                }
            }
        }

        impl Focusable for $name {
            fn focus_handle(&self, _cx: &App) -> FocusHandle {
                self.focus_handle.clone()
            }
        }

        impl EventEmitter<PanelEvent> for $name {}

        impl Render for $name {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                div()
                    .size_full()
                    .p_2()
                    .bg(rgb(0x2b2b2b))
                    .text_color(rgb(0xffffff))
                    .child($label)
            }
        }

        impl Panel for $name {
            fn persistent_name() -> &'static str {
                $label
            }
            fn panel_key() -> &'static str {
                $label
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
                Some($label)
            }
            fn toggle_action(&self) -> Box<dyn Action> {
                Box::new(workspace_core::dock::$toggle_action)
            }
            fn is_zoomed(&self, _window: &Window, _cx: &App) -> bool {
                self.zoomed
            }
            fn set_zoomed(&mut self, zoomed: bool, _window: &mut Window, _cx: &mut Context<Self>) {
                self.zoomed = zoomed;
            }
            fn activation_priority(&self) -> u32 {
                $priority
            }
        }
    };
}

dock_panel!(
    LeftPanel,
    "left panel",
    ToggleLeftDock,
    DockPosition::Left,
    1
);
dock_panel!(
    BottomPanel,
    "bottom panel",
    ToggleBottomDock,
    DockPosition::Bottom,
    2
);
dock_panel!(
    RightPanel,
    "right panel",
    ToggleRightDock,
    DockPosition::Right,
    3
);

/// Stand-in for a toolbar item view (the search bar and nav buttons live in the
/// assembly layer). It surfaces the active pane item's tab label in the
/// toolbar's primary-right slot and hides itself when the pane has no item,
/// exercising core's `Toolbar` → `ToolbarItemView` active-item sync.
struct MockToolbarView {
    active_item_label: Option<SharedString>,
}

impl EventEmitter<ToolbarItemEvent> for MockToolbarView {}

impl Render for MockToolbarView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().px_2().py_1().child(
            self.active_item_label
                .clone()
                .unwrap_or_else(|| "no item".into()),
        )
    }
}

impl ToolbarItemView for MockToolbarView {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        self.active_item_label = active_pane_item.map(|item| item.tab_content_text(0, cx));
        if active_pane_item.is_some() {
            ToolbarItemLocation::PrimaryRight
        } else {
            ToolbarItemLocation::Hidden
        }
    }
}

/// Search-bar stand-in living in the toolbar. When the active pane item is
/// searchable, [`Item::as_searchable`] bridges it into a [`SearchableItemHandle`]
/// that this view holds and drives for find — the same erased handle the real
/// `BufferSearchBar` uses. When the item is not searchable the view hides
/// itself, so the bridge is the only gate on its visibility.
struct MockSearchToolbarView {
    searchable: Option<Box<dyn SearchableItemHandle>>,
    match_count: usize,
}

impl MockSearchToolbarView {
    /// Run a find through the bridge-captured handle. The match vector travels as
    /// an erased [`any_vec::AnyVec`], so nothing here names the concrete item.
    fn run_find(&mut self, needle: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(handle) = self
            .searchable
            .as_ref()
            .map(|handle| SearchableItemHandle::boxed_clone(&**handle))
        else {
            return;
        };
        // The toolbar view builds the assembly crate's concrete query — a real
        // literal, case-sensitive match — and hands it to core as the opaque
        // `SearchQuery` marker; the item downcasts it back to run the search.
        let Ok(query) = ZedSearchQuery::text(needle, None, false, true) else {
            return;
        };
        let query: Arc<dyn SearchQuery> = Arc::new(query);
        let find = handle.find_matches(query, window, cx);
        let this = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let matches = find.await;
                let count = matches.len();
                cx.update(|window, cx| {
                    handle.update_matches(&matches, Some(0), SearchToken::new(1), window, cx);
                    this.update(cx, |this, cx| {
                        this.match_count = count;
                        cx.notify();
                    })
                    .log_err();
                })
            })
            .detach_and_log_err(cx);
    }

    /// Find then replace every match through the erased handle, using the
    /// assembly crate's query with a replacement configured.
    fn run_replace(
        &mut self,
        needle: &str,
        replacement: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(handle) = self
            .searchable
            .as_ref()
            .map(|handle| SearchableItemHandle::boxed_clone(&**handle))
        else {
            return;
        };
        let Ok(query) = ZedSearchQuery::text(needle, Some(replacement.to_string()), false, true)
        else {
            return;
        };
        let query: Arc<dyn SearchQuery> = Arc::new(query);
        let find = handle.find_matches(query.clone(), window, cx);
        let this = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let matches = find.await;
                let count = matches.len();
                cx.update(|window, cx| {
                    handle.update_matches(&matches, Some(0), SearchToken::new(1), window, cx);
                    handle.replace_all(
                        &mut matches.iter(),
                        query.as_ref(),
                        SearchToken::new(1),
                        window,
                        cx,
                    );
                    this.update(cx, |this, cx| {
                        this.match_count = count;
                        cx.notify();
                    })
                    .log_err();
                })
            })
            .detach_and_log_err(cx);
    }
}

impl EventEmitter<ToolbarItemEvent> for MockSearchToolbarView {}

impl Render for MockSearchToolbarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label: SharedString = if self.searchable.is_some() {
            format!("searchable item active ({} matches)", self.match_count).into()
        } else {
            "no searchable item".into()
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .child(label)
            .when(self.searchable.is_some(), |this| {
                this.child(
                    div()
                        .id("run-find")
                        .px_2()
                        .rounded_md()
                        .bg(rgb(0x0a84ff))
                        .text_color(rgb(0xffffff))
                        .child("Find 'foo'")
                        .on_click(
                            cx.listener(|this, _event, window, cx| {
                                this.run_find("foo", window, cx)
                            }),
                        ),
                )
                .child(
                    div()
                        .id("run-replace")
                        .px_2()
                        .rounded_md()
                        .bg(rgb(0x30d158))
                        .text_color(rgb(0xffffff))
                        .child("Replace 'foo'->'FOO'")
                        .on_click(cx.listener(|this, _event, window, cx| {
                            this.run_replace("foo", "FOO", window, cx)
                        })),
                )
            })
    }
}

impl ToolbarItemView for MockSearchToolbarView {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        self.searchable = active_pane_item.and_then(|item| item.to_searchable_item_handle(cx));
        self.match_count = 0;
        if self.searchable.is_some() {
            ToolbarItemLocation::PrimaryRight
        } else {
            ToolbarItemLocation::Hidden
        }
    }
}

/// A [`StatusItemView`] stand-in (e.g. the git/typing selectors in the real bar).
/// Core's [`StatusBar`] re-broadcasts the active pane item on every activation;
/// this view records that item's tab label, so the running window and the
/// headless test both observe the fan-out through `active_label`.
struct MockStatusItem {
    active_label: Option<SharedString>,
}

impl Render for MockStatusItem {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().px_2().child(
            self.active_label
                .clone()
                .unwrap_or_else(|| "no item".into()),
        )
    }
}

impl StatusItemView for MockStatusItem {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_label = active_pane_item.map(|item| item.tab_content_text(0, cx));
        cx.notify();
    }
}

/// The assembly-supplied custom title-bar view core hosts via
/// `Workspace::set_titlebar_item`. Its `title` is the string core's neutral
/// `render_window_title_format` produced from a template + context, standing in
/// for the OS-window title the real assembly layer would set.
struct MockTitlebarView {
    title: SharedString,
}

impl Render for MockTitlebarView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_1()
            .bg(rgb(0x1a1a1a))
            .text_color(rgb(0xffffff))
            .child(self.title.clone())
    }
}

/// The id the example shows and dismisses its mock notification under, so the
/// toolbar buttons and the headless test refer to the same slot.
fn mock_notification_id() -> NotificationId {
    NotificationId::named("mock-notification".into())
}

/// Stand-in for a workspace notification. The real `MessageNotification` is
/// coupled to project/settings/markdown and lives in the assembly layer; this
/// only satisfies core's [`Notification`] contract (focusable, renderable, and
/// able to announce dismiss and suppress) so the overlay stack is exercised.
struct MockNotification {
    focus_handle: FocusHandle,
    message: SharedString,
}

impl Focusable for MockNotification {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<DismissEvent> for MockNotification {}
impl EventEmitter<SuppressEvent> for MockNotification {}
impl Notification for MockNotification {}

impl Render for MockNotification {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .occlude()
            .w_full()
            .p_3()
            .bg(rgb(0x2a2a2a))
            .text_color(rgb(0xffffff))
            .child(self.message.clone())
    }
}

/// The peer the mock room is led by, and the project they have open.
const MOCK_LEADER: LeaderId = LeaderId::Peer(1);
const MOCK_LEADER_PROJECT: u64 = 7;

/// The window root: a toolbar of lifecycle buttons above the [`Workspace`]
/// view. Each button routes through the same public API an IDE shell would.
struct Root {
    workspace: Entity<Workspace>,
    next_index: usize,
    status_bar: Entity<StatusBar>,
    dock_panels: (Entity<LeftPanel>, Entity<BottomPanel>, Entity<RightPanel>),
    /// The mock account + auto-updater services; the "登录/更新" side-effect
    /// flows the goal says only need to run through a mock.
    services: Entity<MockZedServices>,
    /// Turns the services' [`ZedServiceEvent`]s into toasts, so signing in and
    /// finding an update surface in the running window.
    _service_subscription: Subscription,
    /// Re-renders the window-level toolbar row when focus moves between panes.
    _active_pane_subscription: Subscription,
}

impl Root {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The example never runs `gpui_kit::init` (main builds its own
        // platform app and tests open headless windows), so guarantee both
        // libraries' theme globals exist before any pane draws. The full
        // `ely_core::init` needs an asset source for its fonts, which the
        // example doesn't assemble — the theme global alone covers draws.
        gpui_kit::component::theme::init(cx);
        ely_core::theme::Theme::init(cx);
        // Adopt the reusable project-model crate as the `WorkspaceModel` stand-in
        // for `project::Project`; it resolves real absolute paths under the
        // current working directory against core's neutral root/path contract.
        let model: Box<dyn ModelHandle> = Box::new(cx.new(|_cx| {
            let mut project = SimpleProjectModel::new();
            if let Some(cwd) = std::env::current_dir().log_err() {
                project.add_root(cwd);
            }
            project
        }));
        // Source the pane settings through the assembly settings bridge; fall
        // back to core's neutral default when no store is installed (unit tests
        // that skip `init`). The bridge's default equals PaneConfig::default, so
        // this is behavior-neutral in the running app.
        let config = cx
            .try_global::<workspace_zed::SettingsBridge>()
            .map(|bridge| bridge.pane_config(cx))
            .unwrap_or_default();
        let workspace = cx.new(|cx| Workspace::new(Some(model), config, window, cx));
        workspace.update(cx, |workspace, _cx| {
            workspace.set_item_opener(Rc::new(mock_item_opener));
        });
        // Compute the window title through core's neutral template renderer (the
        // real assembly layer fills `WindowTitleContext` from `Project`; here it
        // is a fixed stand-in) and host the result via core's title-bar item seam.
        let title = render_window_title_format(
            "${projectName}${separator}${fileName}",
            " - ",
            &WindowTitleContext {
                project_name: "zed-example".into(),
                file_name: Some("buffer 0".into()),
                ..Default::default()
            },
        );
        workspace.update(cx, |workspace, cx| {
            let view = cx.new(|_cx| MockTitlebarView {
                title: title.into(),
            });
            workspace.set_titlebar_item(AnyView::from(view), cx);
        });

        // Build a status bar over the initial active pane; core re-broadcasts the
        // pane's active item to each StatusItemView as items are added/closed.
        let status_pane = workspace.read(cx).active_pane().clone();
        let status_bar = cx.new(|cx| StatusBar::new(status_pane, window, cx));
        status_bar.update(cx, |bar, cx| {
            bar.add_left_item(
                cx.new(|_cx| MockStatusItem { active_label: None }),
                window,
                cx,
            );
            bar.add_right_item(
                cx.new(|_cx| MockStatusItem { active_label: None }),
                window,
                cx,
            );
        });
        // Instantiate the mock account/auto-updater services and subscribe so
        // their lifecycle events surface as toasts, exactly as the real
        // `client::Client`/auto-updater events drive the workspace notification
        // layer in production.
        let services = cx.new(|_cx| MockZedServices::new());
        // The pane toolbar now lives at window level: source it from the
        // active pane and re-render when focus crosses a split.
        let _active_pane_subscription =
            cx.subscribe(&workspace, |_: &mut Root, _, event, cx| match event {
                workspace_core::workspace::Event::ActivePaneChanged => cx.notify(),
                _ => {}
            });
        let _service_subscription =
            cx.subscribe(&services, |this: &mut Root, _services, event, cx| {
                let message = match event {
                    ZedServiceEvent::SignedIn { username } => format!("signed in as {username}"),
                    ZedServiceEvent::SignedOut => "signed out".into(),
                    ZedServiceEvent::UpdateAvailable { version } => {
                        format!("update {version} available")
                    }
                    ZedServiceEvent::UpdateReadyToInstall { version } => {
                        format!("update {version} ready to install")
                    }
                };
                this.workspace.update(cx, |workspace, cx| {
                    let toast = cx.new(|cx| MockToastView::new(message, cx));
                    workspace.show_toast(toast, cx);
                });
            });
        let mut this = Self {
            workspace,
            next_index: 0,
            status_bar,
            services,
            _service_subscription,
            _active_pane_subscription,
            dock_panels: (
                cx.new(|cx| LeftPanel::new(cx)),
                cx.new(|cx| BottomPanel::new(cx)),
                cx.new(|cx| RightPanel::new(cx)),
            ),
        };
        this.add_item(window, cx);
        this.add_item(window, cx);
        let (left, bottom, right) = this.dock_panels.clone();
        this.workspace.update(cx, |workspace, cx| {
            workspace.add_panel(left, window, cx);
            workspace.add_panel(bottom, window, cx);
            workspace.add_panel(right, window, cx);
        });
        // Register a mock toolbar item view into the initial active pane's
        // toolbar so core's Toolbar→Pane active-item sync is exercised in the
        // running window (the assembly layer would do the same for the search bar).
        let active_pane = this
            .workspace
            .update(cx, |workspace, _cx| workspace.active_pane().clone());
        let toolbar_view = cx.new(|_cx| MockToolbarView {
            active_item_label: None,
        });
        let search_view = cx.new(|_cx| MockSearchToolbarView {
            searchable: None,
            match_count: 0,
        });
        active_pane.update(cx, |pane, cx| {
            pane.toolbar().update(cx, |toolbar, cx| {
                toolbar.add_item(toolbar_view, window, cx);
                toolbar.add_item(search_view, window, cx);
            });
        });
        this
    }

    fn add_item(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = format!("buffer {}", self.next_index);
        self.next_index += 1;
        let item: Box<dyn ItemHandle> = Box::new(cx.new(|cx| MockItem::new(name, cx)));
        self.workspace.update(cx, |workspace, cx| {
            workspace.add_item_to_active_pane(item, None, true, window, cx)
        });
    }

    fn on_new_item(&mut self, _event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.add_item(window, cx);
    }

    /// Shows a mock notification through core's `show_notification`, which wires
    /// the view's Dismiss/Suppress events back to the workspace stack.
    fn on_show_notification(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            workspace.show_notification(mock_notification_id(), cx, |cx| {
                cx.new(|cx| MockNotification {
                    focus_handle: cx.focus_handle(),
                    message: "hello from the core notification stack".into(),
                })
            });
        });
    }

    fn on_dismiss_notification(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            let id = mock_notification_id();
            workspace.dismiss_notification(&id, cx);
        });
    }

    /// Add a searchable item so the toolbar's search view lights up: activating
    /// it runs the `Item::as_searchable` bridge inside core's toolbar.
    fn on_add_search_item(
        &mut self,
        _event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let item = cx.new(|cx| BufferSearchItem::new("foo bar foo baz foo", cx));
        self.workspace.update(cx, |workspace, cx| {
            workspace.add_item_to_active_pane(Box::new(item), None, true, window, cx);
        });
    }

    fn on_split(&mut self, _event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, cx| {
            let pane = workspace.active_pane().clone();
            workspace.split_pane(pane, SplitDirection::Right, window, cx);
        });
    }

    fn on_toggle_dock(
        &mut self,
        position: DockPosition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            workspace.toggle_dock(position, window, cx);
        });
    }

    fn on_zoom(&mut self, _event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, cx| {
            let pane = workspace.active_pane().clone();
            pane.update(cx, |pane, cx| pane.toggle_zoom(window, cx));
        });
    }

    fn on_pin(&mut self, _event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, cx| {
            let pane = workspace.active_pane().clone();
            let index = pane.read(cx).active_item_index();
            pane.update(cx, |pane, cx| pane.pin_tab_at(index, window, cx));
        });
    }

    fn on_close(&mut self, _event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, cx| {
            let pane = workspace.active_pane().clone();
            let id = pane.read(cx).active_item().map(|item| item.item_id());
            if let Some(id) = id {
                pane.update(cx, |pane, cx| {
                    pane.close_item_by_id(id, SaveIntent::Close, window, cx)
                        .detach_and_log_err(cx);
                });
            }
        });
    }

    fn on_close_all(&mut self, _event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, cx| {
            if let Some(task) =
                workspace.close_all_items_and_panes(false, SaveIntent::Close, window, cx)
            {
                task.detach_and_log_err(cx);
            }
        });
    }

    fn on_next_pane(&mut self, _event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, cx| {
            workspace.activate_next_pane(window, cx);
        });
    }

    fn on_previous_pane(
        &mut self,
        _event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            workspace.activate_previous_pane(window, cx);
        });
    }

    fn on_centered_layout(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            workspace.toggle_centered_layout(cx);
        });
    }

    /// Focuses the pane to the right of the active one, splitting to create one
    /// when the active pane is already the rightmost (core's `adjacent_pane`).
    fn on_adjacent_pane(
        &mut self,
        _event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            let pane = workspace.adjacent_pane(window, cx);
            window.focus(&pane.focus_handle(cx), cx);
        });
    }

    /// Slides the active pane to the right border of the split tree.
    fn on_move_pane_to_border(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            let _moved = workspace
                .move_pane_to_border(SplitDirection::Right, cx)
                .log_err();
        });
    }

    fn on_reset_pane_sizes(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            workspace.reset_pane_sizes(cx);
        });
    }

    /// Splits the active pane and opens a fresh item in the new pane.
    fn on_split_item(&mut self, _event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, cx| {
            let item: Box<dyn ItemHandle> = Box::new(cx.new(|cx| MockItem::new("split item", cx)));
            workspace.split_item(SplitDirection::Right, item, window, cx);
        });
    }

    /// Splits the active pane by moving its active item into the new pane.
    fn on_split_and_move(
        &mut self,
        _event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            let pane = workspace.active_pane().clone();
            workspace.split_and_move(pane, SplitDirection::Right, window, cx);
        });
    }

    /// Moves the active pane's active item into the next pane, creating a split
    /// first when there is nowhere to move it to.
    fn on_move_active_to_next(
        &mut self,
        _event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            if workspace.panes().len() < 2 {
                let active = workspace.active_pane().clone();
                workspace.split_pane(active, SplitDirection::Right, window, cx);
            }
            let source = workspace.active_pane().clone();
            let destination = workspace
                .panes()
                .iter()
                .find(|pane| **pane != source)
                .cloned();
            if let Some(destination) = destination {
                move_active_item(&source, &destination, true, false, window, cx);
            }
        });
    }

    /// Clones the active pane's active item into the next pane (source keeps its
    /// copy), split first when there is nowhere to clone into.
    fn on_clone_active_to_next(
        &mut self,
        _event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            if workspace.panes().len() < 2 {
                let active = workspace.active_pane().clone();
                workspace.split_pane(active, SplitDirection::Right, window, cx);
            }
            let source = workspace.active_pane().clone();
            let destination = workspace
                .panes()
                .iter()
                .find(|pane| **pane != source)
                .cloned();
            if let Some(destination) = destination {
                clone_active_item(None, &source, &destination, true, window, cx);
            }
        });
    }

    /// Moves the active pane's active item to the *front* of the next pane by
    /// id + destination index — the primitive behind tab drag-and-drop.
    fn on_move_active_to_front(
        &mut self,
        _event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            if workspace.panes().len() < 2 {
                let active = workspace.active_pane().clone();
                workspace.split_pane(active, SplitDirection::Right, window, cx);
            }
            let source = workspace.active_pane().clone();
            let destination = workspace
                .panes()
                .iter()
                .find(|pane| **pane != source)
                .cloned();
            let moved_item_id = source
                .read(cx)
                .active_item()
                .map(|item: Box<dyn ItemHandle>| item.item_id());
            if let (Some(destination), Some(item_id)) = (destination, moved_item_id) {
                move_item(&source, &destination, item_id, 0, true, window, cx);
            }
        });
    }

    /// Splits the active pane and opens a *clone* of its active item in the new
    /// pane (the item stays put — unlike `split_and_move`).
    fn on_split_and_clone(
        &mut self,
        _event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            let pane = workspace.active_pane().clone();
            workspace
                .split_and_clone(pane, SplitDirection::Right, window, cx)
                .detach();
        });
    }

    /// Closes every open dock at once.
    fn on_close_all_docks(
        &mut self,
        _event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            workspace.close_all_docks(window, cx);
        });
    }

    fn on_restore_dock_layout(
        &mut self,
        _event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            let docks = DockStructure {
                left: DockData {
                    visible: true,
                    active_panel: None,
                    zoom: false,
                },
                ..Default::default()
            };
            workspace.set_dock_structure(docks, window, cx);
        });
    }

    fn on_show_toast(&mut self, _event: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let toast = cx.new(|cx| MockToastView::new("example toast", cx));
        self.workspace.update(cx, |workspace, cx| {
            workspace.show_toast(toast, cx);
        });
    }

    fn on_sign_in(&mut self, _event: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.services
            .update(cx, |services, cx| services.sign_in("ada", cx))
            .detach();
    }

    /// Runs the mock auto-updater flow: check, then download whatever is found.
    /// Both transitions announce themselves as toasts.
    fn on_check_update(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let services = self.services.clone();
        let check = services.update(cx, |services, cx| services.check_for_update("0.200.0", cx));
        cx.spawn(async move |_this, cx| {
            if check.await.is_some() {
                services
                    .update(cx, |services, cx| services.download_update(cx))
                    .await
                    .log_err();
            }
        })
        .detach();
    }

    fn on_back(&mut self, _event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, cx| {
            let pane = workspace.active_pane().downgrade();
            workspace.go_back(pane, window, cx).detach_and_log_err(cx);
        });
    }

    fn on_forward(&mut self, _event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, cx| {
            let pane = workspace.active_pane().downgrade();
            workspace
                .go_forward(pane, window, cx)
                .detach_and_log_err(cx);
        });
    }

    fn on_reopen(&mut self, _event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, cx| {
            workspace
                .reopen_closed_item(window, cx)
                .detach_and_log_err(cx);
        });
    }

    fn on_save_active(&mut self, _event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, cx| {
            workspace
                .save_active_item(SaveIntent::Save, window, cx)
                .detach_and_log_err(cx);
        });
    }

    // fn stop_follow(&mut self, cx: &mut Context<Self>) {
    //     self.workspace.update(cx, |workspace, cx| {
    //         workspace.set_leader_decorator(None, cx);
    //     });
    // }

    fn on_show_modal(&mut self, _event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, cx| {
            workspace.modal_layer().update(cx, |modal_layer, cx| {
                modal_layer
                    .toggle_modal(window, cx, |_, cx| MockModalView::new("example modal", cx));
            });
        });
    }

    fn on_dismiss_modal(
        &mut self,
        _event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.update(cx, |workspace, cx| {
            workspace
                .modal_layer()
                .update(cx, |modal_layer, cx| modal_layer.hide_modal(window, cx));
        });
    }
}

fn tool_button(
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label: SharedString = label.into();
    div()
        .id(label.clone())
        .px_3()
        .py_1()
        .rounded_md()
        .bg(rgb(0x0a84ff))
        .text_color(rgb(0xffffff))
        .child(label)
        .on_click(on_click)
}

impl Render for Root {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("root")
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .id("toolbar")
                    .flex()
                    .flex_row()
                    .gap_2()
                    .p_2()
                    .bg(rgb(0x333333))
                    .child(tool_button("New Item", cx.listener(Self::on_new_item)))
                    .child(tool_button(
                        "Add Searchable",
                        cx.listener(Self::on_add_search_item),
                    ))
                    .child(tool_button("Split Right", cx.listener(Self::on_split)))
                    .child(tool_button("Toggle Zoom", cx.listener(Self::on_zoom)))
                    .child(tool_button("Pin Active", cx.listener(Self::on_pin)))
                    .child(tool_button(
                        "Save Active",
                        cx.listener(Self::on_save_active),
                    ))
                    .child(tool_button("Close Active", cx.listener(Self::on_close)))
                    .child(tool_button("Close All", cx.listener(Self::on_close_all)))
                    .child(tool_button("Go Back", cx.listener(Self::on_back)))
                    .child(tool_button("Go Forward", cx.listener(Self::on_forward)))
                    .child(tool_button("Reopen Closed", cx.listener(Self::on_reopen)))
                    .child(tool_button("Next Pane", cx.listener(Self::on_next_pane)))
                    .child(tool_button(
                        "Previous Pane",
                        cx.listener(Self::on_previous_pane),
                    ))
                    .child(tool_button(
                        "Center Layout",
                        cx.listener(Self::on_centered_layout),
                    ))
                    .child(tool_button(
                        "Adjacent Pane",
                        cx.listener(Self::on_adjacent_pane),
                    ))
                    .child(tool_button(
                        "Pane To Border",
                        cx.listener(Self::on_move_pane_to_border),
                    ))
                    .child(tool_button(
                        "Reset Pane Sizes",
                        cx.listener(Self::on_reset_pane_sizes),
                    ))
                    .child(tool_button("Split Item", cx.listener(Self::on_split_item)))
                    .child(tool_button(
                        "Split And Move",
                        cx.listener(Self::on_split_and_move),
                    ))
                    .child(tool_button(
                        "Move Active",
                        cx.listener(Self::on_move_active_to_next),
                    ))
                    .child(tool_button(
                        "Clone Active",
                        cx.listener(Self::on_clone_active_to_next),
                    ))
                    .child(tool_button(
                        "Move To Front",
                        cx.listener(Self::on_move_active_to_front),
                    ))
                    .child(tool_button(
                        "Split And Clone",
                        cx.listener(Self::on_split_and_clone),
                    ))
                    .child(tool_button(
                        "Close Docks",
                        cx.listener(Self::on_close_all_docks),
                    ))
                    .child(tool_button(
                        "Restore Docks",
                        cx.listener(Self::on_restore_dock_layout),
                    ))
                    // .child(tool_button(
                    //     "Start Follow",
                    //     cx.listener(|this, _event, _window, cx| this.start_follow(cx)),
                    // ))
                    // .child(tool_button(
                    //     "Stop Follow",
                    //     cx.listener(|this, _event, _window, cx| this.stop_follow(cx)),
                    // ))
                    .child(tool_button("Show Toast", cx.listener(Self::on_show_toast)))
                    .child(tool_button("Sign In", cx.listener(Self::on_sign_in)))
                    .child(tool_button(
                        "Check Update",
                        cx.listener(Self::on_check_update),
                    ))
                    .child(tool_button("Hide Toast", {
                        let workspace_handle = self.workspace.clone();
                        move |_event, _window, cx| {
                            workspace_handle.update(cx, |workspace, cx| {
                                workspace.hide_toast(cx);
                            });
                        }
                    }))
                    .child(tool_button("Show Modal", cx.listener(Self::on_show_modal)))
                    .child(tool_button(
                        "Dismiss Modal",
                        cx.listener(Self::on_dismiss_modal),
                    ))
                    .child(tool_button(
                        "Show Notification",
                        cx.listener(Self::on_show_notification),
                    ))
                    .child(tool_button(
                        "Dismiss Notification",
                        cx.listener(Self::on_dismiss_notification),
                    ))
                    .child(tool_button("Toggle Left Dock", {
                        cx.listener(|this, _event, window, cx| {
                            this.on_toggle_dock(DockPosition::Left, window, cx)
                        })
                    }))
                    .child(tool_button("Toggle Bottom Dock", {
                        cx.listener(|this, _event, window, cx| {
                            this.on_toggle_dock(DockPosition::Bottom, window, cx)
                        })
                    }))
                    .child(tool_button("Toggle Right Dock", {
                        cx.listener(|this, _event, window, cx| {
                            this.on_toggle_dock(DockPosition::Right, window, cx)
                        })
                    })),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(rgb(0x444444))
                    .child(
                        self.workspace
                            .read(cx)
                            .active_pane()
                            .read(cx)
                            .toolbar()
                            .clone(),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.workspace.clone()))
            .child(
                div()
                    .flex_shrink_0()
                    .bg(rgb(0x222222))
                    .text_color(rgb(0xdddddd))
                    .child(self.status_bar.clone()),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        // Install the assembly search-bar seam + session-restore registration,
        // mirroring how `zed.rs` wires `PaneSearchBarCallbacks` at startup.
        workspace_zed::init(cx);
        let bounds = Bounds::centered(None, size(px(1000.), px(700.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Root::new(window, cx)),
        )
        .expect("failed to open the example window");
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use std::sync::Arc;
    use util::path_list::PathList;
    use workspace_core::item::SerializableItemHandle;
    use workspace_core::item::register_serializable_item;
    use workspace_core::layout::{
        SerializedPaneGroup, SerializedWindowBounds, SerializedWorkspace, serialize_pane_group,
    };
    use workspace_core::nav_history::NavigationMode;
    use workspace_core::pane::Pane;
    use workspace_core::panel::PanelSizeState;
    use workspace_sqlite::WorkspaceLayoutDb;
    use workspace_zed::register_buffer_search_item;

    fn tab_texts(pane: &Entity<Pane>, window_cx: &mut VisualTestContext) -> Vec<SharedString> {
        window_cx.update(|_window, cx| {
            pane.read(cx)
                .items()
                .map(|item| item.tab_content_text(0, cx))
                .collect()
        })
    }

    #[gpui::test]
    async fn example_reads_workspace_config_from_the_settings_bridge(cx: &mut TestAppContext) {
        // Install a settings store whose preview-tabs key differs from the
        // default BEFORE building Root; Root::new must source its PaneConfig
        // from the bridge, which assembles the config from the keys.
        cx.update(|cx| {
            settings::init_with_backend(
                std::sync::Arc::new(settings::MemBackend::new(std::collections::BTreeMap::new())),
                cx,
            );
            cx.set_global(workspace_zed::SettingsBridge);
            workspace_zed::keys::workspace::settings()
                .preview_tabs
                .enabled
                .set(false, cx);
        });
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let preview_tabs = window_cx.update(|_window, cx| {
            root.read(cx)
                .workspace
                .read(cx)
                .active_pane()
                .read(cx)
                .config()
                .preview_tabs_enabled
        });
        assert!(
            !preview_tabs,
            "the running example adopted the bridge's preview-tabs setting"
        );
    }

    #[gpui::test]
    async fn example_save_active_item_runs_the_item_save(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        // Add and focus a distinct item so the active item's label is knowable.
        let label = window_cx.update(|window, cx| {
            root.update(cx, |this, cx| this.add_item(window, cx));
            root.read(cx)
                .workspace
                .read(cx)
                .active_pane()
                .read(cx)
                .active_item()
                .expect("the new item is active")
                .tab_content_text(0, cx)
                .to_string()
        });

        let task = window_cx.update(|window, cx| {
            let workspace = root.read(cx).workspace.clone();
            workspace.update(cx, |workspace, cx| {
                workspace.save_active_item(SaveIntent::Save, window, cx)
            })
        });
        task.await.expect("the active item saved cleanly");

        let saved = SAVED_ITEMS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        assert_eq!(
            saved,
            vec![label],
            "Workspace::save_active_item reached the active item's save"
        );
    }

    #[gpui::test]
    async fn example_take_active_item_returns_and_removes_handle(cx: &mut TestAppContext) {
        let (root, mut window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let pane = window_cx.update(|_window, cx| workspace.read(cx).panes()[0].clone());
        assert_eq!(
            tab_texts(&pane, &mut window_cx),
            vec!["buffer 0", "buffer 1"]
        );

        // take_active_item synchronously removes the active tab and hands back its
        // handle (unlike the close_* family it bypasses the save-on-close flow).
        let taken = window_cx
            .update(|window, cx| pane.update(cx, |pane, cx| pane.take_active_item(window, cx)))
            .expect("there was an active item to take");
        let taken_label = window_cx.update(|_window, cx| taken.tab_content_text(0, cx).to_string());
        assert_eq!(
            taken_label, "buffer 1",
            "take_active_item returned the previously active tab"
        );
        assert_eq!(
            tab_texts(&pane, &mut window_cx),
            vec!["buffer 0"],
            "the taken item was removed from the pane"
        );

        // remove_item by id with close_pane_if_empty=false empties the pane.
        let remaining_id = window_cx.update(|_window, cx| {
            pane.read(cx)
                .active_item()
                .expect("one item remains")
                .item_id()
        });
        window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| {
                pane.remove_item(remaining_id, false, false, window, cx);
            });
        });
        window_cx.update(|_window, cx| {
            assert_eq!(
                pane.read(cx).items_len(),
                0,
                "remove_item emptied the pane without a save prompt"
            );
        });
    }

    #[gpui::test]
    async fn example_close_active_then_other_items(cx: &mut TestAppContext) {
        let (root, mut window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let pane = window_cx.update(|_window, cx| workspace.read(cx).panes()[0].clone());

        window_cx.update(|window, cx| {
            let item: Box<dyn ItemHandle> = Box::new(cx.new(|cx| MockItem::new("buffer 2", cx)));
            workspace.update(cx, |ws, cx| {
                ws.add_item(pane.clone(), item, None, false, false, window, cx);
            });
            pane.update(cx, |pane, cx| {
                pane.activate_item(1, false, false, window, cx)
            });
        });
        assert_eq!(
            tab_texts(&pane, &mut window_cx),
            vec!["buffer 0", "buffer 1", "buffer 2"]
        );

        // close_active_item removes the middle ("buffer 1") tab.
        let close_active = window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| {
                pane.close_active_item(None, false, window, cx)
            })
        });
        close_active
            .await
            .expect("close_active_item removed the active tab");
        window_cx.run_until_parked();
        assert_eq!(
            tab_texts(&pane, &mut window_cx),
            vec!["buffer 0", "buffer 2"],
            "close_active_item removed only the active tab"
        );

        // close_other_items keeps the current active tab and removes the rest.
        let close_other = window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| {
                pane.close_other_items(None, None, false, window, cx)
            })
        });
        close_other
            .await
            .expect("close_other_items kept only the active tab");
        window_cx.run_until_parked();
        window_cx.update(|_window, cx| {
            assert_eq!(
                pane.read(cx).items_len(),
                1,
                "close_other_items left only the active tab"
            );
        });
    }

    #[gpui::test]
    async fn example_close_items_to_the_left_and_right_of_active(cx: &mut TestAppContext) {
        let (root, mut window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let pane = window_cx.update(|_window, cx| workspace.read(cx).panes()[0].clone());

        // Seed a third item so the middle tab can be made active, leaving a left
        // neighbour ("buffer 0") and a right neighbour ("buffer 2"). add_item makes
        // the newly added item active, so re-activate the middle tab explicitly.
        window_cx.update(|window, cx| {
            let item: Box<dyn ItemHandle> = Box::new(cx.new(|cx| MockItem::new("buffer 2", cx)));
            workspace.update(cx, |ws, cx| {
                ws.add_item(pane.clone(), item, None, false, false, window, cx);
            });
            pane.update(cx, |pane, cx| {
                pane.activate_item(1, false, false, window, cx)
            });
        });
        assert_eq!(
            tab_texts(&pane, &mut window_cx),
            vec!["buffer 0", "buffer 1", "buffer 2"]
        );

        let right_task = window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| {
                pane.close_items_to_the_right_by_id(None, false, window, cx)
            })
        });
        right_task
            .await
            .expect("closing items to the right of the active tab succeeded");
        window_cx.run_until_parked();
        assert_eq!(
            tab_texts(&pane, &mut window_cx),
            vec!["buffer 0", "buffer 1"],
            "close_items_to_the_right removed only the tab after the active one"
        );

        let left_task = window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| {
                pane.close_items_to_the_left_by_id(None, false, window, cx)
            })
        });
        left_task
            .await
            .expect("closing items to the left of the active tab succeeded");
        window_cx.run_until_parked();
        assert_eq!(
            tab_texts(&pane, &mut window_cx),
            vec!["buffer 1"],
            "close_items_to_the_left removed only the tab before the active one"
        );
    }

    #[gpui::test]
    async fn example_close_all_items_and_panes_empties_every_pane(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));

        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        // Root::new seeds two items in the active (left) pane. Split right (the
        // active pane stays on the left) and seed the right pane by handle so
        // BOTH panes hold items before closing.
        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let pane = ws.active_pane().clone();
                ws.split_pane(pane, SplitDirection::Right, window, cx);
            });
        });
        window_cx.update(|window, cx| {
            let item: Box<dyn ItemHandle> = Box::new(cx.new(|cx| MockItem::new("pane b item", cx)));
            let right_pane = workspace.read(cx).panes()[1].clone();
            workspace.update(cx, |ws, cx| {
                ws.add_item(right_pane, item, None, false, true, window, cx)
            });
        });

        let (left, right) = window_cx.update(|_window, cx| {
            let panes = workspace.read(cx).panes();
            (panes[0].clone(), panes[1].clone())
        });
        assert_eq!(left.read_with(window_cx, |pane, _| pane.items_len()), 2);
        assert_eq!(right.read_with(window_cx, |pane, _| pane.items_len()), 1);

        let task = window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.close_all_items_and_panes(false, SaveIntent::Close, window, cx)
            })
        });
        task.expect("there were items to close")
            .await
            .expect("closing every pane succeeded");

        // Every item is gone. An empty pane collapses out of the layout as its
        // last item closes (the "and_panes" half), so assert the total item count
        // across whatever panes remain rather than per-pane handles.
        let total_items = window_cx.update(|_window, cx| {
            workspace
                .read(cx)
                .panes()
                .iter()
                .map(|pane| pane.read(cx).items_len())
                .sum::<usize>()
        });
        assert_eq!(total_items, 0, "closing all items emptied every pane");
    }

    #[gpui::test]
    async fn example_close_all_items_retaining_active_pane_keeps_its_item(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));

        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let pane = ws.active_pane().clone();
                ws.split_pane(pane, SplitDirection::Right, window, cx);
            });
        });
        window_cx.update(|window, cx| {
            let item: Box<dyn ItemHandle> = Box::new(cx.new(|cx| MockItem::new("pane b item", cx)));
            let right_pane = workspace.read(cx).panes()[1].clone();
            workspace.update(cx, |ws, cx| {
                ws.add_item(right_pane, item, None, false, true, window, cx)
            });
        });

        // The active pane (whichever one item-activation made active) keeps its
        // active item; every other item is closed.
        let active_label = window_cx.update(|_window, cx| {
            workspace
                .read(cx)
                .active_item(cx)
                .expect("the workspace has an active item")
                .tab_content_text(0, cx)
                .to_string()
        });

        let task = window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.close_all_items_and_panes(true, SaveIntent::Close, window, cx)
            })
        });
        task.expect("there were items to close")
            .await
            .expect("retain-active close succeeded");

        let (total_items, active_after) = window_cx.update(|_window, cx| {
            let ws = workspace.read(cx);
            let total: usize = ws
                .panes()
                .iter()
                .map(|pane| pane.read(cx).items_len())
                .sum();
            let active = ws
                .active_item(cx)
                .map(|item| item.tab_content_text(0, cx).to_string());
            (total, active)
        });
        assert_eq!(total_items, 1, "only the retained active item survives");
        assert_eq!(
            active_after.as_deref(),
            Some(active_label.as_str()),
            "the surviving item is the one that was active"
        );
    }

    #[gpui::test]
    async fn example_adjacent_pane_splits_when_no_laid_out_neighbor(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let before = window_cx.update(|_window, cx| workspace.read(cx).panes().len());
        assert_eq!(before, 1, "Root::new starts with a single pane");

        // Headless windows have no laid-out frame, so the directional lookup
        // finds no neighbor and `adjacent_pane` falls through to splitting —
        // the documented seam of the ported method.
        let new_pane = window_cx
            .update(|window, cx| workspace.update(cx, |ws, cx| ws.adjacent_pane(window, cx)));
        let (after, returned_is_new) = window_cx.update(|_window, cx| {
            let ws = workspace.read(cx);
            (
                ws.panes().len(),
                new_pane.entity_id() != ws.active_pane().entity_id(),
            )
        });
        assert_eq!(after, 2, "adjacent pane split created a second pane");
        assert!(returned_is_new, "the newly split pane was returned");
    }

    #[gpui::test]
    async fn example_move_pane_to_border_reorders_tree(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let pane = ws.active_pane().clone();
                ws.split_pane(pane, SplitDirection::Right, window, cx);
            });
        });

        let (active_id, first, second) = window_cx.update(|_window, cx| {
            let ws = workspace.read(cx);
            let panes = ws.center().panes();
            (
                ws.active_pane().entity_id(),
                panes[0].entity_id(),
                panes[1].entity_id(),
            )
        });
        assert_eq!(
            active_id, first,
            "the leftmost pane stays active after split"
        );

        let moved = window_cx.update(|_window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.move_pane_to_border(SplitDirection::Right, cx)
            })
        });
        assert!(
            moved.expect("border move ran"),
            "active pane moved off its border"
        );

        let (new_first, new_second) = window_cx.update(|_window, cx| {
            let panes = workspace.read(cx).center().panes();
            (panes[0].entity_id(), panes[1].entity_id())
        });
        assert_eq!(new_first, second, "the other pane became leftmost");
        assert_eq!(
            new_second, active_id,
            "the active pane moved to the right border"
        );
    }

    #[gpui::test]
    async fn example_reset_pane_sizes_preserves_panes(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let pane = ws.active_pane().clone();
                ws.split_pane(pane, SplitDirection::Right, window, cx);
            });
        });
        window_cx.update(|_window, cx| {
            workspace.update(cx, |ws, cx| ws.reset_pane_sizes(cx));
        });
        let count = window_cx.update(|_window, cx| workspace.read(cx).center().panes().len());
        assert_eq!(count, 2, "resetting sizes keeps every pane in the layout");
    }

    #[gpui::test]
    async fn example_split_item_opens_new_pane_with_item(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let (seeded_items, seeded_panes) = window_cx.update(|_window, cx| {
            let ws = workspace.read(cx);
            let total: usize = ws
                .center()
                .panes()
                .iter()
                .map(|p| p.read(cx).items_len())
                .sum();
            (total, ws.center().panes().len())
        });
        assert_eq!(seeded_panes, 1, "Root::new starts with a single pane");

        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let item: Box<dyn ItemHandle> =
                    Box::new(cx.new(|cx| MockItem::new("split item", cx)));
                ws.split_item(SplitDirection::Right, item, window, cx);
            });
        });

        let (panes_after, left_items, right_items) = window_cx.update(|_window, cx| {
            let panes = workspace.read(cx).center().panes();
            (
                panes.len(),
                panes[0].read(cx).items_len(),
                panes[1].read(cx).items_len(),
            )
        });
        assert_eq!(panes_after, 2, "split_item created a second pane");
        assert_eq!(
            left_items, seeded_items,
            "the original pane keeps its items"
        );
        assert_eq!(right_items, 1, "the new pane holds the freshly split item");
    }

    #[gpui::test]
    async fn example_split_and_move_relocates_active_item(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let seeded_items = window_cx.update(|_window, cx| {
            workspace
                .read(cx)
                .center()
                .panes()
                .iter()
                .map(|p| p.read(cx).items_len())
                .sum::<usize>()
        });
        assert!(seeded_items >= 2, "Root::new seeds items to move");

        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let pane = ws.active_pane().clone();
                ws.split_and_move(pane, SplitDirection::Right, window, cx);
            });
        });

        let (panes_after, left_items, right_items) = window_cx.update(|_window, cx| {
            let panes = workspace.read(cx).center().panes();
            (
                panes.len(),
                panes[0].read(cx).items_len(),
                panes[1].read(cx).items_len(),
            )
        });
        assert_eq!(panes_after, 2, "split_and_move created a second pane");
        assert_eq!(
            left_items + right_items,
            seeded_items,
            "no items are gained or lost, only relocated"
        );
        assert_eq!(
            right_items, 1,
            "exactly the active item moved to the new pane"
        );
    }

    #[gpui::test]
    async fn example_move_active_item_transfers_to_next_pane(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let pane = ws.active_pane().clone();
                ws.split_pane(pane, SplitDirection::Right, window, cx);
            });
        });

        let before = window_cx.update(|_window, cx| {
            workspace
                .read(cx)
                .center()
                .panes()
                .iter()
                .map(|p| p.read(cx).items_len())
                .collect::<Vec<_>>()
        });
        assert_eq!(
            before,
            vec![2, 0],
            "left pane seeded, right pane empty after split"
        );

        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let source = ws.active_pane().clone();
                let destination = ws.panes()[1].clone();
                move_active_item(&source, &destination, false, false, window, cx);
            });
        });

        let after = window_cx.update(|_window, cx| {
            workspace
                .read(cx)
                .center()
                .panes()
                .iter()
                .map(|p| p.read(cx).items_len())
                .collect::<Vec<_>>()
        });
        assert_eq!(
            after,
            vec![1, 1],
            "active item moved from the seeded pane into the empty one"
        );
    }

    #[gpui::test]
    async fn example_move_item_places_at_destination_index(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let pane = ws.active_pane().clone();
                ws.split_pane(pane, SplitDirection::Right, window, cx);
            });
        });
        // Seed the right pane with one item so index-0 placement is observable.
        window_cx.update(|window, cx| {
            let item: Box<dyn ItemHandle> =
                Box::new(cx.new(|cx| MockItem::new("existing in b", cx)));
            let right_pane = workspace.read(cx).panes()[1].clone();
            workspace.update(cx, |ws, cx| {
                ws.add_item(right_pane, item, None, false, false, window, cx)
            });
        });

        let moved_id = window_cx.update(|_window, cx| {
            workspace
                .read(cx)
                .active_pane()
                .read(cx)
                .active_item()
                .expect("active pane has an active item")
                .item_id()
        });

        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let source = ws.active_pane().clone();
                let destination = ws.panes()[1].clone();
                move_item(&source, &destination, moved_id, 0, false, window, cx);
            });
        });

        let (source_has_moved, dest_first_id, total) = window_cx.update(|_window, cx| {
            let ws = workspace.read(cx);
            let panes = ws.center().panes();
            let source_has = panes[0].read(cx).items().any(|i| i.item_id() == moved_id);
            let dest_first = panes[1].read(cx).items().next().map(|i| i.item_id());
            let total: usize = panes.iter().map(|p| p.read(cx).items_len()).sum();
            (source_has, dest_first, total)
        });
        assert!(!source_has_moved, "the moved item left the source pane");
        assert_eq!(
            dest_first_id,
            Some(moved_id),
            "the moved item landed at destination index 0"
        );
        assert_eq!(total, 3, "items are conserved across the move");
    }

    #[gpui::test]
    async fn example_clone_active_item_duplicates_into_next_pane(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let pane = ws.active_pane().clone();
                ws.split_pane(pane, SplitDirection::Right, window, cx);
            });
        });

        let before = window_cx.update(|_window, cx| {
            workspace
                .read(cx)
                .center()
                .panes()
                .iter()
                .map(|p| p.read(cx).items_len())
                .collect::<Vec<_>>()
        });
        assert_eq!(
            before,
            vec![2, 0],
            "left pane seeded, right pane empty after split"
        );

        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let source = ws.active_pane().clone();
                let destination = ws.panes()[1].clone();
                clone_active_item(None, &source, &destination, false, window, cx);
            });
        });
        // clone_active_item detaches its add onto the window spawn, so the clone
        // is only visible once the scheduler has run the pending task.
        window_cx.run_until_parked();

        let after = window_cx.update(|_window, cx| {
            workspace
                .read(cx)
                .center()
                .panes()
                .iter()
                .map(|p| p.read(cx).items_len())
                .collect::<Vec<_>>()
        });
        assert_eq!(
            after,
            vec![2, 1],
            "the source keeps its item and the destination gains a clone"
        );
    }

    #[gpui::test]
    async fn example_split_and_clone_keeps_source_and_adds_clone(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let seeded = window_cx
            .update(|_window, cx| workspace.read(cx).center().panes()[0].read(cx).items_len());
        assert_eq!(seeded, 2, "Root::new seeds two items in the single pane");

        let new_pane = window_cx
            .update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    let pane = ws.active_pane().clone();
                    ws.split_and_clone(pane, SplitDirection::Right, window, cx)
                })
            })
            .await
            .expect("the active item was cloned into a new pane");

        let (panes_after, clone_items, source_items) = window_cx.update(|_window, cx| {
            let ws = workspace.read(cx);
            let panes = ws.center().panes();
            (
                panes.len(),
                new_pane.read(cx).items_len(),
                panes[0].read(cx).items_len(),
            )
        });
        assert_eq!(panes_after, 2, "split_and_clone added a second pane");
        assert_eq!(clone_items, 1, "the new pane holds the clone");
        assert_eq!(
            source_items, seeded,
            "the source pane kept its original items (clone, not move)"
        );
    }

    #[gpui::test]
    async fn example_close_all_docks_closes_every_dock(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        for position in [
            DockPosition::Left,
            DockPosition::Bottom,
            DockPosition::Right,
        ] {
            window_cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| ws.toggle_dock(position, window, cx));
            });
        }

        let open_after_toggles = window_cx.update(|_window, cx| {
            let ws = workspace.read(cx);
            ws.all_docks()
                .iter()
                .map(|dock| dock.read(cx).is_open())
                .collect::<Vec<_>>()
        });
        assert_eq!(
            open_after_toggles,
            vec![true, true, true],
            "toggling opened all three docks"
        );

        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.close_all_docks(window, cx));
        });

        let open_after_close = window_cx.update(|_window, cx| {
            let ws = workspace.read(cx);
            ws.all_docks()
                .iter()
                .map(|dock| dock.read(cx).is_open())
                .collect::<Vec<_>>()
        });
        assert_eq!(
            open_after_close,
            vec![false, false, false],
            "close_all_docks collapsed every dock"
        );
    }

    #[gpui::test]
    async fn example_unpin_all_tabs_clears_multiple_pins(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let pane = window_cx.update(|_window, cx| workspace.read(cx).panes()[0].clone());

        // Pin both seeded tabs; index 0 and index 1 each hit the no-reorder
        // branch (destination == ix), so pinned_count tracks synchronously.
        window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| {
                pane.pin_tab_at(0, window, cx);
                pane.pin_tab_at(1, window, cx);
            });
        });
        window_cx.update(|_window, cx| {
            let pane = pane.read(cx);
            assert_eq!(pane.pinned_count(), 2);
            assert!(pane.is_tab_pinned(0) && pane.is_tab_pinned(1));
        });

        // unpin_all_tabs clears every pin in one call.
        window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| pane.unpin_all_tabs(window, cx));
        });
        window_cx.run_until_parked();
        window_cx.update(|_window, cx| {
            let pane = pane.read(cx);
            assert_eq!(
                pane.pinned_count(),
                0,
                "unpin_all_tabs cleared both pinned tabs"
            );
            assert_eq!(pane.items_len(), 2, "unpinning never removes items");
        });
    }

    #[gpui::test]
    async fn example_swap_item_left_and_right_reorders_active_tab(cx: &mut TestAppContext) {
        let (root, mut window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let pane = window_cx.update(|_window, cx| workspace.read(cx).panes()[0].clone());

        // Root::new seeds ["buffer 0", "buffer 1"] with the last one active.
        assert_eq!(
            tab_texts(&pane, &mut window_cx),
            vec!["buffer 0", "buffer 1"]
        );

        window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| pane.swap_item_left(window, cx));
        });
        assert_eq!(
            tab_texts(&pane, &mut window_cx),
            vec!["buffer 1", "buffer 0"],
            "swap_item_left moved the active tab one slot left"
        );

        window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| pane.swap_item_right(window, cx));
        });
        assert_eq!(
            tab_texts(&pane, &mut window_cx),
            vec!["buffer 0", "buffer 1"],
            "swap_item_right moved it back to the original order"
        );
    }

    #[gpui::test]
    async fn example_tab_pin_toggle_tracks_pinned_count(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let pane = window_cx.update(|_window, cx| workspace.read(cx).panes()[0].clone());

        let (count_before, tab0_pinned_before) = window_cx.update(|_window, cx| {
            let pane = pane.read(cx);
            (pane.pinned_count(), pane.is_tab_pinned(0))
        });
        assert_eq!(count_before, 0, "no tabs start pinned");
        assert!(!tab0_pinned_before, "the first tab is unpinned initially");

        window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| pane.toggle_pin_tab(window, cx));
        });
        // The physical reorder is `window.defer`red, so settle it before reading.
        window_cx.run_until_parked();
        let (count_after_pin, tab0_pinned_after) = window_cx.update(|_window, cx| {
            let pane = pane.read(cx);
            (pane.pinned_count(), pane.is_tab_pinned(0))
        });
        assert_eq!(
            count_after_pin, 1,
            "pinning the active tab grew the pinned prefix"
        );
        assert!(tab0_pinned_after, "the front tab is now pinned");

        window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| pane.toggle_pin_tab(window, cx));
        });
        window_cx.run_until_parked();
        let (count_after_unpin, item_total) = window_cx.update(|_window, cx| {
            let pane = pane.read(cx);
            (pane.pinned_count(), pane.items_len())
        });
        assert_eq!(count_after_unpin, 0, "toggling again unpinned it");
        assert_eq!(item_total, 2, "pinning never added or removed an item");
    }

    #[gpui::test]
    async fn example_activate_next_and_previous_item_cycles_active_tab(cx: &mut TestAppContext) {
        let (root, mut window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let pane = window_cx.update(|_window, cx| workspace.read(cx).panes()[0].clone());

        let read_active_label =
            |pane: &Entity<Pane>, window_cx: &mut VisualTestContext| -> String {
                window_cx.update(|_window, cx| {
                    pane.read(cx)
                        .active_item()
                        .map(|item| item.tab_content_text(0, cx).to_string())
                        .unwrap_or_default()
                })
            };
        let initial = read_active_label(&pane, &mut window_cx);

        // Two items: activate_next_item with wrap always flips to the other one.
        window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| pane.activate_next_item(true, window, cx));
        });
        let after_next = read_active_label(&pane, &mut window_cx);
        assert_ne!(
            after_next, initial,
            "activate_next_item moved the active tab"
        );

        window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| pane.activate_previous_item(true, window, cx));
        });
        let after_previous = read_active_label(&pane, &mut window_cx);
        assert_eq!(
            after_previous, initial,
            "activate_previous_item stepped back to the original active tab"
        );
    }

    #[gpui::test]
    async fn example_activate_item_by_index_selects_target_tab(cx: &mut TestAppContext) {
        let (root, mut window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let pane = window_cx.update(|_window, cx| workspace.read(cx).panes()[0].clone());

        let read_active_label =
            |pane: &Entity<Pane>, window_cx: &mut VisualTestContext| -> String {
                window_cx.update(|_window, cx| {
                    pane.read(cx)
                        .active_item()
                        .map(|item| item.tab_content_text(0, cx).to_string())
                        .unwrap_or_default()
                })
            };

        // Absolute by-index activation: index 0 selects the first seeded tab.
        window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| {
                pane.activate_item(0, true, false, window, cx)
            });
        });
        assert_eq!(
            read_active_label(&pane, &mut window_cx),
            "buffer 0",
            "activate_item(0) made the first tab active"
        );

        window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| {
                pane.activate_item(1, true, false, window, cx)
            });
        });
        assert_eq!(
            read_active_label(&pane, &mut window_cx),
            "buffer 1",
            "activate_item(1) made the second tab active"
        );

        // Out-of-range index is ignored, leaving the active tab unchanged.
        window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| {
                pane.activate_item(99, true, false, window, cx)
            });
        });
        assert_eq!(
            read_active_label(&pane, &mut window_cx),
            "buffer 1",
            "activate_item with an out-of-range index is a no-op"
        );
    }

    #[gpui::test]
    async fn example_item_query_accessors_scan_all_panes(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        // Split right, then add one item to the right pane so items live in both.
        let right_pane = window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let pane = ws.active_pane().clone();
                ws.split_pane(pane, SplitDirection::Right, window, cx);
                ws.panes()[1].clone()
            })
        });
        window_cx.update(|window, cx| {
            let item: Box<dyn ItemHandle> = Box::new(cx.new(|cx| MockItem::new("pane b item", cx)));
            workspace.update(cx, |ws, cx| {
                ws.add_item(right_pane.clone(), item, None, false, false, window, cx);
            });
        });

        let (total_items, typed_count, left_owner, right_owner) =
            window_cx.update(|_window, cx| {
                let ws = workspace.read(cx);
                let total = ws.items(cx).count();
                let typed = ws.items_of_type::<MockItem>(cx).count();
                let left = ws.panes()[0].clone();
                let left_id = left.read(cx).items().next().map(|item| item.item_id());
                let left_owner = left_id
                    .and_then(|id| ws.pane_for_item_id(id, cx))
                    .map(|pane| pane.entity_id());
                let right_id = right_pane
                    .read(cx)
                    .items()
                    .next()
                    .map(|item| item.item_id());
                let right_owner = right_id
                    .and_then(|id| ws.pane_for_item_id(id, cx))
                    .map(|pane| pane.entity_id());
                (total, typed, left_owner, right_owner)
            });

        assert_eq!(total_items, 3, "items() flattens across every pane");
        assert_eq!(
            typed_count, 3,
            "items_of_type::<MockItem>() sees every seeded item and the added one"
        );
        assert_eq!(
            left_owner,
            Some(window_cx.update(|_window, cx| workspace.read(cx).panes()[0].entity_id())),
            "pane_for_item_id resolves the pane that holds a left-pane item"
        );
        assert_eq!(
            right_owner,
            Some(right_pane.entity_id()),
            "pane_for_item_id resolves the pane that holds a right-pane item"
        );
    }

    #[gpui::test]
    async fn example_dock_position_accessors_route_and_report_open(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let (routing_ok, all_closed) = window_cx.update(|_window, cx| {
            workspace.update(cx, |ws, cx| {
                let routes = [
                    ws.dock_at_position(DockPosition::Left).entity_id()
                        == ws.left_dock().entity_id(),
                    ws.dock_at_position(DockPosition::Bottom).entity_id()
                        == ws.bottom_dock().entity_id(),
                    ws.dock_at_position(DockPosition::Right).entity_id()
                        == ws.right_dock().entity_id(),
                ]
                .into_iter()
                .all(|same| same);
                let closed = [
                    DockPosition::Left,
                    DockPosition::Bottom,
                    DockPosition::Right,
                ]
                .into_iter()
                .all(|position| !ws.is_dock_at_position_open(position, cx));
                (routes, closed)
            })
        });
        assert!(
            routing_ok,
            "dock_at_position returns the dock owned by that position"
        );
        assert!(all_closed, "the example starts with every dock closed");

        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.toggle_dock(DockPosition::Left, window, cx));
        });

        let open_flags = window_cx.update(|_window, cx| {
            workspace.update(cx, |ws, cx| {
                [
                    DockPosition::Left,
                    DockPosition::Bottom,
                    DockPosition::Right,
                ]
                .into_iter()
                .map(|position| ws.is_dock_at_position_open(position, cx))
                .collect::<Vec<_>>()
            })
        });
        assert_eq!(
            open_flags,
            vec![true, false, false],
            "only the toggled dock reports open"
        );
    }

    #[gpui::test]
    async fn example_set_dock_structure_activates_panel_by_name(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        // `set_dock_structure` with a name-matching `active_panel` runs
        // `apply_serialized_state`'s activate-panel branch (`zoom` is left off:
        // the captured `zoom` reads `Workspace::zoomed_position`, synced by a
        // panel event rather than applied synchronously).
        let restored = DockStructure {
            left: DockData {
                visible: true,
                active_panel: Some("left panel".into()),
                zoom: false,
            },
            ..Default::default()
        };
        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.set_dock_structure(restored.clone(), window, cx)
            });
        });

        let after =
            window_cx.update(|window, cx| workspace.read(cx).capture_dock_state(window, cx));
        assert!(after.left.visible, "the left dock opened");
        assert_eq!(
            after.left.active_panel.as_deref(),
            Some("left panel"),
            "set_dock_structure activated the panel whose persistent name matched"
        );
    }

    #[gpui::test]
    async fn example_capture_and_set_dock_structure_round_trips(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let initial =
            window_cx.update(|window, cx| workspace.read(cx).capture_dock_state(window, cx));
        assert!(
            !initial.left.visible && !initial.right.visible && !initial.bottom.visible,
            "the example starts with every dock closed"
        );

        let restored = DockStructure {
            left: DockData {
                visible: true,
                active_panel: None,
                zoom: false,
            },
            ..Default::default()
        };
        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.set_dock_structure(restored.clone(), window, cx)
            });
        });

        let after =
            window_cx.update(|window, cx| workspace.read(cx).capture_dock_state(window, cx));
        assert!(
            after.left.visible,
            "set_dock_structure reopened the left dock"
        );
        assert!(
            !after.right.visible && !after.bottom.visible,
            "the docks not marked visible stay closed"
        );
    }

    #[gpui::test]
    async fn example_drives_full_lifecycle(cx: &mut TestAppContext) {
        let (root, mut window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));

        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let first_pane = window_cx.update(|_window, cx| workspace.read(cx).panes()[0].clone());

        // Root::new seeds two items into the active pane.
        assert_eq!(
            tab_texts(&first_pane, &mut window_cx),
            vec!["buffer 0", "buffer 1"]
        );

        // Split adds an adjacent empty pane.
        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let pane = ws.active_pane().clone();
                ws.split_pane(pane, SplitDirection::Right, window, cx);
            });
        });
        assert_eq!(
            window_cx.update(|_window, cx| workspace.read(cx).panes().len()),
            2
        );

        // Zoom toggles at the workspace level.
        window_cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let pane = ws.active_pane().clone();
                pane.update(cx, |pane, cx| pane.toggle_zoom(window, cx));
            });
        });
        window_cx.run_until_parked();
        assert!(
            window_cx
                .update(|_window, cx| workspace.read(cx).zoomed_pane())
                .is_some()
        );

        // Closing the active tab removes the newest item.
        let task = window_cx.update(|window, cx| {
            first_pane.update(cx, |pane, cx| {
                let id = pane.active_item().map(|item| item.item_id()).unwrap();
                pane.close_item_by_id(id, SaveIntent::Close, window, cx)
            })
        });
        task.await.unwrap();
        window_cx.run_until_parked();
        assert_eq!(tab_texts(&first_pane, &mut window_cx), vec!["buffer 0"]);
    }

    #[gpui::test]
    async fn example_drives_dock_lifecycle(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let left_panel = window_cx.update(|_window, cx| root.read(cx).dock_panels.0.clone());

        window_cx.update(|window, cx| {
            let arena_clear = window.draw(cx);
            arena_clear.clear(cx);
        });

        // Root::new registers one panel per dock; docks start closed.
        assert!(!window_cx.update(|_window, cx| workspace.read(cx).left_dock().read(cx).is_open()));

        window_cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.toggle_dock(DockPosition::Left, window, cx)
            });
        });
        window_cx.update(|_window, cx| {
            let dock = workspace.read(cx).left_dock().read(cx);
            assert!(dock.is_open());
            assert_eq!(
                dock.visible_panel().map(|panel| panel.panel_id()),
                Some(left_panel.entity_id())
            );
        });

        // Zooming the panel zooms the whole left dock region.
        window_cx.update(|_window, cx| {
            left_panel.update(cx, |_panel, cx| cx.emit(PanelEvent::ZoomIn));
        });
        assert!(window_cx.update(|_window, cx| left_panel.read(cx).zoomed));

        // Toggling again closes the region.
        window_cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.toggle_dock(DockPosition::Left, window, cx)
            });
        });
        assert!(!window_cx.update(|_window, cx| workspace.read(cx).left_dock().read(cx).is_open()));

        // Reopening restores the same panel as active.
        window_cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.toggle_dock(DockPosition::Left, window, cx)
            });
        });
        window_cx.update(|_window, cx| {
            let dock = workspace.read(cx).left_dock().read(cx);
            assert!(dock.is_open());
            assert_eq!(
                dock.active_panel().map(|panel| panel.panel_id()),
                Some(left_panel.entity_id())
            );
        });
    }

    /// Collects the labels each item rebuilds to on restore, walking the tree in
    /// the same order the deserializer fills its item slots.
    fn expected_item_labels(group: &SerializedPaneGroup, out: &mut Vec<String>) {
        match group {
            SerializedPaneGroup::Group { children, .. } => {
                for child in children {
                    expected_item_labels(child, out);
                }
            }
            SerializedPaneGroup::Pane(pane) => {
                for item in &pane.children {
                    out.push(format!("item {}", item.item_id));
                }
            }
        }
    }

    /// End-to-end proof that the core layout model and the SQLite store compose:
    /// a live workspace is captured, written to disk, read back, and restored
    /// into a second live workspace, with panes, items and the open dock
    /// surviving the trip.
    #[gpui::test]
    async fn example_persists_layout_to_sqlite_and_restores(cx: &mut TestAppContext) {
        cx.update(|cx| register_serializable_item::<MockItem>(cx));

        // Scope the source window so its borrow of `cx` ends before the restore
        // window is opened.
        let serialized = {
            let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
            let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

            // `Root::new` seeds two items in pane A. Split right, open the left
            // dock, then seed pane B last so focus lands in the center: the
            // store records a pane as active only when it holds focus at
            // capture time, so seeding after the dock toggle proves the
            // active-pane bit round-trips too.
            window_cx.update(|window, cx| {
                workspace.update(cx, |workspace, cx| {
                    let pane = workspace.active_pane().clone();
                    workspace.split_pane(pane, SplitDirection::Right, window, cx);
                });
            });
            window_cx.update(|window, cx| {
                workspace.update(cx, |workspace, cx| {
                    workspace.toggle_dock(DockPosition::Left, window, cx)
                });
            });
            window_cx.update(|window, cx| {
                let item: Box<dyn ItemHandle> =
                    Box::new(cx.new(|cx| MockItem::new("pane b item", cx)));
                // Seed the right-hand pane by handle: after a split the active
                // pane stays on the left, and an empty pane is dropped by the
                // store on read (matching the original persistence filter), so
                // both panes need items to prove the split survives.
                let right_pane = workspace.read(cx).panes()[1].clone();
                workspace.update(cx, |workspace, cx| {
                    workspace.add_item(right_pane, item, None, false, true, window, cx)
                });
            });
            window_cx.run_until_parked();

            window_cx.update(|window, cx| SerializedWorkspace {
                id: WorkspaceId(7),
                paths: PathList::new(&["/demo/root"]),
                identity_paths: None,
                remote_connection_id: None,
                center_group: serialize_pane_group(&workspace.read(cx).center().root, window, cx),
                window_bounds: Some(SerializedWindowBounds(gpui::WindowBounds::Windowed(
                    gpui::Bounds {
                        origin: gpui::point(px(0.), px(0.)),
                        size: size(px(1000.), px(700.)),
                    },
                ))),
                centered_layout: false,
                display: None,
                docks: workspace.read(cx).capture_dock_state(window, cx),
                session_id: None,
                window_id: Some(3),
            })
        };

        let db =
            WorkspaceLayoutDb::open_test_db("example_persists_layout_to_sqlite_and_restores").await;
        db.save_workspace(serialized.clone()).await.unwrap();
        // The layout and the window geometry are separate writes in the original
        // store: `save_workspace` records the tree and docks, while bounds are
        // persisted by `set_window_open_status` as the window state changes.
        db.set_window_open_status(serialized.id, serialized.window_bounds.unwrap(), None)
            .await
            .unwrap();
        let reloaded = db
            .workspace_for_roots(&["/demo/root"])
            .expect("the workspace is restored from disk by its paths");

        assert_eq!(reloaded.id, WorkspaceId(7));
        assert_eq!(reloaded.paths, serialized.paths);
        assert_eq!(
            reloaded.center_group, serialized.center_group,
            "the whole split tree, items and flags survive the database"
        );
        assert_eq!(reloaded.docks, serialized.docks);
        assert_eq!(reloaded.window_id, Some(3));
        assert_eq!(
            reloaded.window_bounds.unwrap().parts(),
            serialized.window_bounds.unwrap().parts()
        );

        // Restore the on-disk model into a second live workspace.
        let (fresh_root, fresh_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let fresh_workspace = fresh_cx.update(|_window, cx| fresh_root.read(cx).workspace.clone());

        let task = fresh_workspace.update_in(fresh_cx, |_workspace, window, cx| {
            let workspace_weak = cx.entity().downgrade();
            let group = reloaded.center_group.clone();
            window.spawn(cx, async move |cx| {
                group.deserialize(workspace_weak, WorkspaceId(7), cx).await
            })
        });
        let restored = task
            .await
            .expect("the persisted split restores as a pane group");
        let (_member, active_pane, items) = restored;
        assert_eq!(
            items.len(),
            3,
            "the two pane-A items and the pane-B item are rebuilt"
        );
        assert!(items.iter().all(|item| item.is_some()));
        assert!(active_pane.is_some(), "an active pane is restored");

        let mut actual_labels = fresh_cx.update(|_window, cx| {
            items
                .iter()
                .filter_map(|item| item.as_ref())
                .map(|handle| handle.tab_content_text(0, cx).to_string())
                .collect::<Vec<_>>()
        });
        let mut expected_labels = Vec::new();
        expected_item_labels(&reloaded.center_group, &mut expected_labels);
        actual_labels.sort();
        expected_labels.sort();
        assert_eq!(
            actual_labels, expected_labels,
            "each restored item carries its persisted id, as `deserialize` builds it"
        );

        fresh_cx.update(|window, cx| {
            fresh_workspace.update(cx, |workspace, cx| {
                workspace.set_dock_structure(reloaded.docks.clone(), window, cx);
                workspace.finish_dock_restoration(cx);
            });
        });
        fresh_cx.run_until_parked();
        fresh_cx.update(|_window, cx| {
            let left = fresh_workspace.read(cx).left_dock().read(cx);
            assert!(left.is_open(), "the open left dock is restored from disk");
            assert!(
                left.visible_panel().is_some(),
                "its panel is reactivated by its persisted name"
            );
        });
    }

    /// Proves the assembly crate's [`BufferSearchItem`] is reconstructable by
    /// core's real session-restore path, not just an example-local mock: a live
    /// buffer item is captured into the serialized pane group, its text persisted
    /// through the `workspace_zed` store, and the group restored into a fresh
    /// workspace whose rebuilt adapter carries the original buffer text. This is
    /// the "reopen last session" flow wired through the workspace-zed seam.
    #[gpui::test]
    async fn example_restores_an_assembly_buffer_item(cx: &mut TestAppContext) {
        cx.update(|cx| register_buffer_search_item(cx));

        let serialized = {
            let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
            let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
            window_cx.update(|_window, cx| {
                workspace.update(cx, |workspace, _cx| {
                    workspace.set_database_id(WorkspaceId(9))
                })
            });
            let item = window_cx.update(|window, cx| {
                let item = cx.new(|cx| BufferSearchItem::new("assembly restored body", cx));
                workspace.update(cx, |workspace, cx| {
                    workspace.add_item_to_active_pane(
                        Box::new(item.clone()),
                        None,
                        true,
                        window,
                        cx,
                    )
                });
                item
            });
            window_cx.run_until_parked();

            // The pane group records each item's kind + id; the item's own
            // contents are persisted by the `SerializableItemHandle` seam. Drive
            // it here so the restore path's `deserialize` finds the text.
            let persist = window_cx.update(|_window, cx| {
                workspace.update(cx, |workspace, cx| {
                    let handle: Box<dyn SerializableItemHandle> = Box::new(item.clone());
                    handle.serialize(workspace, false, cx)
                })
            });
            persist.expect("the buffer item serializes").await.unwrap();

            window_cx.update(|window, cx| {
                serialize_pane_group(&workspace.read(cx).center().root, window, cx)
            })
        };

        let (fresh_root, fresh_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let fresh_workspace = fresh_cx.update(|_window, cx| fresh_root.read(cx).workspace.clone());
        let task = fresh_workspace.update_in(fresh_cx, |_workspace, window, cx| {
            let workspace_weak = cx.entity().downgrade();
            let group = serialized.clone();
            window.spawn(cx, async move |cx| {
                group.deserialize(workspace_weak, WorkspaceId(9), cx).await
            })
        });
        let (_member, _active_pane, items) = task.await.expect("the persisted pane group restores");

        let restored_text = fresh_cx.update(|_window, cx| {
            items
                .iter()
                .filter_map(|item| item.as_ref())
                .find_map(|handle| handle.to_any().downcast::<BufferSearchItem>().ok())
                .map(|item| item.read(cx).text().to_string())
        });
        assert_eq!(
            restored_text.as_deref(),
            Some("assembly restored body"),
            "the assembly adapter round-trips its buffer text through the registry"
        );
    }

    /// Drives the pane-navigation cluster through the public API: focus order
    /// follows the center tree, and the "previous from the first pane" step
    /// reproduces the original's `wrapping_sub(..).min(len - 1)` clamp.
    #[gpui::test]
    async fn example_navigates_between_panes(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        window_cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                let pane = workspace.active_pane().clone();
                workspace.split_pane(pane, SplitDirection::Right, window, cx);
            });
        });
        // Seed both panes with items so each is a focusable target: an empty pane
        // has no active item to route focus to, so `window.focus` on its bare handle
        // would not move activation in a headless window.
        window_cx.update(|window, cx| {
            let item: Box<dyn ItemHandle> = Box::new(cx.new(|cx| MockItem::new("left", cx)));
            let left_pane = workspace.read(cx).panes()[0].clone();
            workspace.update(cx, |workspace, cx| {
                workspace.add_item(left_pane, item, None, false, true, window, cx)
            });
        });
        window_cx.update(|window, cx| {
            let item: Box<dyn ItemHandle> = Box::new(cx.new(|cx| MockItem::new("right", cx)));
            let right_pane = workspace.read(cx).panes()[1].clone();
            workspace.update(cx, |workspace, cx| {
                workspace.add_item(right_pane, item, None, false, true, window, cx)
            });
        });
        window_cx.run_until_parked();
        let (left_handle, right_handle) = window_cx.update(|_window, cx| {
            let panes = workspace.read(cx).panes();
            assert_eq!(panes.len(), 2, "the split produced a second pane");
            (panes[0].focus_handle(cx), panes[1].focus_handle(cx))
        });

        // With the right pane seeded last it is active. `activate_next_pane` walks the
        // center tree and wraps from the last pane to the first, focusing that pane's
        // handle. `window.focus` updates the focused handle immediately; routing focus
        // into `active_pane` only happens on the next draw's `focus_in` listeners, so
        // each navigation is exercised from a freshly seeded active state.
        window_cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.activate_next_pane(window, cx));
            assert_eq!(
                window.focused(cx),
                Some(left_handle),
                "next from the last pane wraps to the first"
            );
        });

        // Re-seed the first pane so it becomes active; from index 0 both
        // `activate_previous_pane` (clamp) and `activate_last_pane` resolve to the last
        // pane.
        window_cx.update(|window, cx| {
            let item: Box<dyn ItemHandle> = Box::new(cx.new(|cx| MockItem::new("left", cx)));
            let left_pane = workspace.read(cx).panes()[0].clone();
            workspace.update(cx, |workspace, cx| {
                workspace.add_item(left_pane, item, None, false, true, window, cx)
            });
        });
        window_cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.activate_previous_pane(window, cx)
            });
            assert_eq!(
                window.focused(cx),
                Some(right_handle.clone()),
                "previous from the first pane clamps to the last"
            );
        });
        window_cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.activate_last_pane(window, cx));
            assert_eq!(
                window.focused(cx),
                Some(right_handle),
                "last focuses the final pane in the tree"
            );
        });
    }

    #[gpui::test]
    async fn example_sign_in_surfaces_a_toast(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let (workspace, services) = window_cx.update(|_window, cx| {
            let root = root.read(cx);
            (root.workspace.clone(), root.services.clone())
        });
        assert!(
            !window_cx.update(|_window, cx| workspace.read(cx).has_active_toast(cx)),
            "no toast before any service activity"
        );

        let signed_in =
            window_cx.update(|_window, cx| services.update(cx, |s, cx| s.sign_in("ada", cx)));
        assert_eq!(
            signed_in.await,
            workspace_zed::AccountState::SignedIn {
                username: "ada".into()
            }
        );
        window_cx.run_until_parked();

        assert!(
            window_cx.update(|_window, cx| workspace.read(cx).has_active_toast(cx)),
            "the completed sign-in event surfaced a toast through the Root subscription"
        );
    }

    #[gpui::test]
    async fn example_update_flow_surfaces_ready_to_install(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let (workspace, services) = window_cx.update(|_window, cx| {
            let root = root.read(cx);
            (root.workspace.clone(), root.services.clone())
        });

        let found = window_cx
            .update(|_window, cx| services.update(cx, |s, cx| s.check_for_update("0.200.0", cx)));
        assert_eq!(found.await, Some(SharedString::from("0.200.0")));
        window_cx.run_until_parked();

        let downloaded =
            window_cx.update(|_window, cx| services.update(cx, |s, cx| s.download_update(cx)));
        assert_eq!(downloaded.await.unwrap(), SharedString::from("0.200.0"));
        window_cx.run_until_parked();

        assert!(
            window_cx.update(|_window, cx| workspace.read(cx).has_active_toast(cx)),
            "the ready-to-install event surfaced a toast in the running window"
        );
    }

    #[gpui::test]
    async fn example_centered_layout_toggle_emits_persistence_event(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        // Core has no DB dependency; it reports centered-layout changes through this
        // event so the assembly layer (here, the test) is the one that persists.
        let changes: std::sync::Arc<std::sync::Mutex<Vec<bool>>> = Default::default();
        let _subscription = window_cx.update(|_window, cx| {
            let changes = changes.clone();
            cx.subscribe(&workspace, move |_workspace, event, _cx| {
                if let workspace_core::workspace::Event::CenteredLayoutChanged(value) = event {
                    changes.lock().unwrap().push(*value);
                }
            })
        });

        assert!(!window_cx.update(|_window, cx| workspace.read(cx).centered_layout()));
        window_cx.update(|_window, cx| {
            workspace.update(cx, |workspace, cx| workspace.toggle_centered_layout(cx))
        });
        assert!(window_cx.update(|_window, cx| workspace.read(cx).centered_layout()));
        // Re-applying the current value must not churn the persistence event.
        window_cx.update(|_window, cx| {
            workspace.update(cx, |workspace, cx| workspace.set_centered_layout(true, cx))
        });
        window_cx.update(|_window, cx| {
            workspace.update(cx, |workspace, cx| workspace.toggle_centered_layout(cx))
        });

        assert_eq!(
            *changes.lock().unwrap(),
            vec![true, false],
            "one event per real transition, none for the no-op set"
        );
    }

    #[gpui::test]
    async fn example_shows_toggles_and_hides_toast(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let check = workspace.clone();
        let has_toast = move |window_cx: &mut VisualTestContext| {
            window_cx.update(|_window, cx| check.read(cx).has_active_toast(cx))
        };

        assert!(!has_toast(window_cx), "no toast before we push one");

        let toast = window_cx.update(|_window, cx| {
            let toast = cx.new(|cx| MockToastView::new("saved", cx));
            workspace.update(cx, |workspace, cx| workspace.show_toast(toast.clone(), cx));
            toast
        });
        window_cx.run_until_parked();
        assert!(has_toast(window_cx), "show_toast surfaces the active toast");

        // Re-showing the currently-active toast toggles it off (ToastLayer dedups
        // by entity id), so hide and toggle share one obvious affordance.
        window_cx.update(|_window, cx| {
            workspace.update(cx, |workspace, cx| workspace.toggle_toast(toast, cx))
        });
        assert!(!has_toast(window_cx), "toggling the active toast hides it");

        window_cx.update(|_window, cx| {
            let toast = cx.new(|cx| MockToastView::new("second", cx));
            workspace.update(cx, |workspace, cx| workspace.show_toast(toast, cx));
        });
        assert!(has_toast(window_cx));
        window_cx.update(|_window, cx| {
            workspace.update(cx, |workspace, cx| workspace.hide_toast(cx));
        });
        assert!(!has_toast(window_cx), "hide_toast clears the overlay");
    }

    /// Proves the `ModalLayer` is wired into the workspace frame: toggling a modal
    /// surfaces it and a `draw()` paints it. Before this wiring `Workspace::render`
    /// owned the layer but never added it as a child, so modals were invisible.
    #[gpui::test]
    async fn example_modal_layer_renders_and_toggles_modal(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let modal_layer = window_cx.update(|_window, cx| workspace.read(cx).modal_layer().clone());

        let has_modal = {
            let modal_layer = modal_layer.clone();
            move |window_cx: &mut VisualTestContext| {
                window_cx.update(|_window, cx| modal_layer.read(cx).has_active_modal())
            }
        };

        assert!(!has_modal(window_cx), "no modal before toggling one on");

        window_cx.update(|window, cx| {
            modal_layer.update(cx, |layer, cx| {
                layer.toggle_modal(window, cx, |_window, cx| {
                    MockModalView::new("example modal", cx)
                })
            })
        });
        window_cx.run_until_parked();
        assert!(
            has_modal(window_cx),
            "toggle_modal surfaces the active modal"
        );

        // Forcing a full window draw walks the workspace render tree, so the
        // modal-layer overlay is actually built and painted here.
        window_cx.update(|window, cx| {
            let arena_clear = window.draw(cx);
            arena_clear.clear(cx);
        });

        window_cx.update(|window, cx| {
            modal_layer.update(cx, |layer, cx| layer.hide_modal(window, cx));
        });
        assert!(!has_modal(window_cx), "hide_modal clears the overlay");
    }

    // /// Drives the collaboration seam the way the window's toolbar buttons do:
    // /// `workspace-collab`'s decorator installs over core's no-op one, a frame
    // /// paints with it, the status box's join request reports through core's toast
    // /// layer, and uninstalling returns to plain rendering.
    // #[gpui::test]
    // async fn example_follow_decorator_paints_and_reports_join(cx: &mut TestAppContext) {
    //     let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
    //     let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
    //     let has_decorator = {
    //         let workspace = workspace.clone();
    //         move |window_cx: &mut VisualTestContext| {
    //             window_cx.update(|_window, cx| workspace.read(cx).has_leader_decorator())
    //         }
    //     };
    //     let draw = |window_cx: &mut VisualTestContext| {
    //         window_cx.update(|window, cx| {
    //             let arena_clear = window.draw(cx);
    //             arena_clear.clear(cx);
    //         })
    //     };
    //
    //     assert!(!has_decorator(window_cx), "core renders plain by default");
    //
    //     window_cx.update(|_window, cx| root.update(cx, |root, cx| root.start_follow(cx)));
    //     draw(window_cx);
    //     assert!(
    //         has_decorator(window_cx),
    //         "the injected decorator renders without panicking"
    //     );
    //
    //     let join = window_cx.update(|_window, cx| root.read(cx).join_request.clone());
    //     window_cx.update(|window, cx| join(MOCK_LEADER_PROJECT, window, cx));
    //     let joined = JOINED_PROJECTS
    //         .lock()
    //         .unwrap_or_else(|poisoned| poisoned.into_inner())
    //         .clone();
    //     assert_eq!(
    //         joined,
    //         vec![MOCK_LEADER_PROJECT],
    //         "the request the status box dispatches is recorded"
    //     );
    //     assert!(
    //         window_cx.update(|_window, cx| workspace.read(cx).has_active_toast(cx)),
    //         "the mock join reports through core's toast layer"
    //     );
    //
    //     window_cx.update(|_window, cx| root.update(cx, |root, cx| root.stop_follow(cx)));
    //     assert!(
    //         !has_decorator(window_cx),
    //         "stopping follow restores core's plain decorator"
    //     );
    //     draw(window_cx);
    // }

    /// Installs a title-bar view through core's title-bar item seam and checks
    /// the `WindowTitleContext` core's neutral template renderer resolved, then
    /// paints a full frame so the ARIA-toolbar region runs without panicking.
    #[gpui::test]
    async fn example_titlebar_item_renders_the_window_title(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let title = window_cx.update(|_window, cx| {
            workspace
                .read(cx)
                .titlebar_item()
                .and_then(|item| item.downcast::<MockTitlebarView>().ok())
                .map(|view| view.read(cx).title.clone())
        });
        assert_eq!(
            title.as_deref(),
            Some("zed-example - buffer 0"),
            "core's renderer resolved projectName and fileName around the separator"
        );

        window_cx.update(|window, cx| {
            let arena_clear = window.draw(cx);
            arena_clear.clear(cx);
        });
    }

    /// Drives core's notification stack the way the toolbar buttons do: show
    /// mounts the view (and paints the overlay), the view's own `DismissEvent`
    /// removes it, `SuppressEvent` both removes and records the id so a re-show
    /// is skipped, and `unsuppress` re-arms it.
    #[gpui::test]
    async fn example_notification_stack_shows_dismisses_and_suppresses(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let show = |window_cx: &mut VisualTestContext, workspace: &Entity<Workspace>| {
            window_cx.update(|_window, cx| {
                workspace.update(cx, |workspace, cx| {
                    workspace.show_notification(mock_notification_id(), cx, |cx| {
                        cx.new(|cx| MockNotification {
                            focus_handle: cx.focus_handle(),
                            message: "hello".into(),
                        })
                    });
                });
            })
        };

        show(window_cx, &workspace);
        assert!(
            window_cx
                .update(|_window, cx| workspace.read(cx).has_notification(&mock_notification_id())),
            "showing mounts the notification under its id"
        );

        // Paint a full frame so the overlay stack renders without panicking.
        window_cx.update(|window, cx| {
            let arena_clear = window.draw(cx);
            arena_clear.clear(cx);
        });

        // Emitting the view's DismissEvent must remove it — proving show_notification
        // wired the subscription, since nothing else calls dismiss here. gpui defers
        // event dispatch to the end of the update, so the read happens in the next one.
        window_cx.update(|_window, cx| {
            let view = workspace
                .read(cx)
                .notification_views()
                .into_iter()
                .next()
                .and_then(|view| view.downcast::<MockNotification>().ok())
                .expect("a mock notification view is mounted");
            view.update(cx, |_, cx| cx.emit(DismissEvent));
        });
        assert!(
            window_cx.update(|_window, cx| !workspace
                .read(cx)
                .has_notification(&mock_notification_id())),
            "the view's DismissEvent removes it from the stack"
        );

        // Re-show, then suppress: the id leaves the stack and is remembered.
        show(window_cx, &workspace);
        window_cx.update(|_window, cx| {
            let view = workspace
                .read(cx)
                .notification_views()
                .into_iter()
                .next()
                .and_then(|view| view.downcast::<MockNotification>().ok())
                .expect("a mock notification view is mounted");
            view.update(cx, |_, cx| cx.emit(SuppressEvent));
        });
        let suppressed = window_cx.update(|_window, cx| {
            (
                !workspace.read(cx).has_notification(&mock_notification_id()),
                workspace
                    .read(cx)
                    .is_notification_suppressed(mock_notification_id()),
            )
        });
        assert!(
            suppressed.0 && suppressed.1,
            "SuppressEvent dismisses and records the id"
        );

        // While suppressed, a re-show is skipped entirely.
        show(window_cx, &workspace);
        assert_eq!(
            window_cx.update(|_window, cx| workspace.read(cx).notification_ids().len()),
            0,
            "a suppressed notification is not shown again"
        );

        // Unsuppressing re-arms it, so the next show lands.
        window_cx.update(|_window, cx| {
            workspace.update(cx, |workspace, _cx| {
                workspace.unsuppress(mock_notification_id())
            })
        });
        show(window_cx, &workspace);
        assert_eq!(
            window_cx.update(|_window, cx| workspace.read(cx).notification_ids().len()),
            1,
            "unsuppressing lets the notification show again"
        );
    }
    /// A navigation entry recorded in the *forward* stack (an item the user
    /// stepped away from via go_back) should be reactivated by go_forward when
    /// it is still open. The forward entry is seeded by hand because — as in
    /// the real editor — items push their own history, which the mock item
    /// does not. Pushing under `GoingBack` mode is what lands an entry in the
    /// forward stack, exactly as a real go_back does for the item it leaves.
    #[gpui::test]
    async fn example_go_forward_reactivates_a_newer_item_still_open(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let newer_id = window_cx.update(|window, cx| {
            let pane = workspace.read(cx).active_pane().clone();
            let older = cx.new(|cx| MockItem::new("nav-older", cx));
            let newer = cx.new(|cx| MockItem::new("nav-newer", cx));
            let newer_id = newer.entity_id();
            workspace.update(cx, |workspace, cx| {
                workspace.add_item_to_active_pane(Box::new(older.clone()), None, true, window, cx);
                workspace.add_item_to_active_pane(Box::new(newer.clone()), None, true, window, cx);
            });
            // Record `newer` as the item go_back stepped away from: pushing it
            // while the history is in GoingBack mode places it on the forward
            // stack rather than the backward stack.
            pane.update(cx, |pane, cx| {
                pane.nav_history_mut().set_mode(NavigationMode::GoingBack);
                pane.nav_history_mut().push::<u32>(
                    None,
                    Arc::new(newer.downgrade()),
                    false,
                    None,
                    cx,
                );
                pane.nav_history_mut().set_mode(NavigationMode::Normal);
                // The user is currently on the older item.
                pane.activate_item(2, false, false, window, cx);
            });
            newer_id
        });

        window_cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                let pane = workspace.active_pane().downgrade();
                workspace
                    .go_forward(pane, window, cx)
                    .detach_and_log_err(cx);
            });
        });
        window_cx.run_until_parked();

        window_cx.update(|_window, cx| {
            let active = workspace
                .read(cx)
                .active_pane()
                .read(cx)
                .active_item()
                .expect("an item is active");
            assert_eq!(
                active.item_id(),
                newer_id,
                "going forward reactivates the newer still-open item"
            );
        });
    }

    /// The `can_navigate_*` predicates are pure reads of the nav stacks, distinct
    /// from the command-level go_back/go_forward tests above (which exercise
    /// activation). A Normal-mode push lands on the backward stack and a
    /// GoingBack-mode push lands on the forward stack — the harness seeds them
    /// directly because MockItem, unlike the real editor, pushes no history.
    #[gpui::test]
    async fn example_nav_history_predicates_track_the_stacks(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        window_cx.update(|_window, cx| {
            let pane = workspace.read(cx).active_pane().clone();
            let item = cx.new(|cx| MockItem::new("nav-pred", cx));
            let item = Arc::new(item.downgrade());

            assert!(
                !pane.read(cx).can_navigate_backward(),
                "no backward entries on a fresh pane"
            );
            assert!(
                !pane.read(cx).can_navigate_forward(),
                "no forward entries on a fresh pane"
            );

            pane.update(cx, |pane, cx| {
                pane.nav_history_mut()
                    .push::<u32>(None, item.clone(), false, None, cx);
            });
            assert!(
                pane.read(cx).can_navigate_backward(),
                "a Normal-mode push arms going back"
            );
            assert!(
                !pane.read(cx).can_navigate_forward(),
                "a backward push leaves going forward disarmed"
            );

            pane.update(cx, |pane, cx| {
                pane.nav_history_mut().set_mode(NavigationMode::GoingBack);
                pane.nav_history_mut()
                    .push::<u32>(None, item, false, None, cx);
                pane.nav_history_mut().set_mode(NavigationMode::Normal);
            });
            assert!(
                pane.read(cx).can_navigate_forward(),
                "a GoingBack-mode push arms going forward"
            );
        });
    }

    /// `activate_last_item` selects the final tab by index (`items.len() - 1`)
    /// through the synchronous `activate_item` path, so it is observable headless.
    #[gpui::test]
    async fn example_activate_last_item_selects_final_tab(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        window_cx.update(|window, cx| {
            let pane = workspace.read(cx).active_pane().clone();
            let third = cx.new(|cx| MockItem::new("buffer 2", cx));
            workspace.update(cx, |workspace, cx| {
                workspace.add_item_to_active_pane(Box::new(third), None, true, window, cx);
            });
            pane.update(cx, |pane, cx| {
                pane.activate_item(0, false, false, window, cx)
            });
            assert_eq!(
                pane.read(cx)
                    .active_item()
                    .expect("an item is active")
                    .tab_content_text(0, cx)
                    .to_string(),
                "buffer 0",
                "seeded on the first tab before activating the last"
            );
            pane.update(cx, |pane, cx| pane.activate_last_item(window, cx));
            assert_eq!(
                pane.read(cx)
                    .active_item()
                    .expect("an item is active")
                    .tab_content_text(0, cx)
                    .to_string(),
                "buffer 2",
                "activate_last_item selects the final tab"
            );
        });
    }

    /// `close_clean_items` closes only the items reporting `is_dirty == false` and
    /// keeps the dirty ones, so seeding one dirty tab among the two clean items
    /// added by `Root::new` leaves exactly the dirty tab standing.
    #[gpui::test]
    async fn example_close_clean_items_keeps_the_dirty_tab(cx: &mut TestAppContext) {
        let (root, mut window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let pane = window_cx.update(|_window, cx| workspace.read(cx).panes()[0].clone());

        window_cx.update(|window, cx| {
            let dirty: Box<dyn ItemHandle> =
                Box::new(cx.new(|cx| MockItem::with_dirty("dirty-tab", cx)));
            workspace.update(cx, |ws, cx| {
                ws.add_item(pane.clone(), dirty, None, false, false, window, cx);
            });
        });
        assert_eq!(
            tab_texts(&pane, &mut window_cx),
            vec!["buffer 0", "buffer 1", "dirty-tab"]
        );

        let close_clean = window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| pane.close_clean_items(false, window, cx))
        });
        close_clean
            .await
            .expect("close_clean_items closed the clean tabs");
        window_cx.run_until_parked();
        assert_eq!(
            tab_texts(&pane, &mut window_cx),
            vec!["dirty-tab"],
            "close_clean_items keeps the dirty tab and closes the clean ones"
        );
    }

    /// `zoom_in`/`zoom_out` emit the pane events the `Workspace` answers by calling
    /// `Pane::set_zoomed` (workspace.rs:1728/1738) whenever the emitting pane is the
    /// active one, so `is_zoomed` flips synchronously once the deferred event
    /// settles. This is distinct from the lifecycle test's workspace-level
    /// `zoomed_pane` assertion, which additionally depends on pane focus.
    #[gpui::test]
    async fn example_zoom_in_and_out_toggle_pane_zoom_state(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let pane = window_cx.update(|_window, cx| workspace.read(cx).active_pane().clone());

        assert!(
            !window_cx.update(|_window, cx| pane.read(cx).is_zoomed()),
            "the pane starts unzoomed"
        );

        window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| pane.zoom_in(window, cx));
        });
        window_cx.run_until_parked();
        assert!(
            window_cx.update(|_window, cx| pane.read(cx).is_zoomed()),
            "zoom_in marks the pane zoomed"
        );

        window_cx.update(|_window, cx| {
            pane.update(cx, |pane, cx| pane.zoom_out(cx));
        });
        window_cx.run_until_parked();
        assert!(
            !window_cx.update(|_window, cx| pane.read(cx).is_zoomed()),
            "zoom_out clears the pane's zoomed state"
        );
    }

    /// Pure positional/pin lookups on `Pane`: `item_for_index` and
    /// `index_for_item_id` are bounds-safe accessors, and `is_active_item_pinned`
    /// reports the active tab's pin state. No mutation, so all reads are
    /// deterministic without parking.
    #[gpui::test]
    async fn example_pane_index_and_pin_lookups(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        window_cx.update(|_window, cx| {
            let pane = workspace.read(cx).active_pane().clone();
            let second_id = pane
                .read(cx)
                .item_for_index(1)
                .expect("the seeded pane has a second item")
                .item_id();
            assert_eq!(
                pane.read(cx).index_for_item_id(second_id),
                Some(1),
                "index_for_item_id resolves a present item"
            );

            let outsider = cx.new(|cx| MockItem::new("not-added", cx));
            assert_eq!(
                pane.read(cx).index_for_item_id(outsider.entity_id()),
                None,
                "an item that was never added has no index"
            );
            assert!(
                pane.read(cx).item_for_index(99).is_none(),
                "item_for_index is bounds-safe past the end"
            );
            assert!(
                !pane.read(cx).is_active_item_pinned(),
                "the active tab starts unpinned"
            );
        });
    }

    /// `Workspace::{panel_size_state, set_panel_size_state}` round-trip a
    /// `PanelSizeState` through the dock entry that owns the panel. Both are
    /// pure field store + `cx.notify()`, so the value is observable immediately
    /// without parking. A freshly added panel starts at `PanelSizeState::default()`.
    #[gpui::test]
    async fn example_panel_size_state_round_trips(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        assert_eq!(
            window_cx.update(|_window, cx| workspace.read(cx).panel_size_state::<LeftPanel>(cx)),
            Some(PanelSizeState::default()),
            "a freshly added panel starts at the default size state"
        );

        let custom = PanelSizeState {
            size: None,
            flex: Some(3.0),
        };
        let did_set = window_cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.set_panel_size_state::<LeftPanel>(custom, window, cx)
            })
        });
        assert!(
            did_set,
            "set_panel_size_state finds the LeftPanel dock entry"
        );

        assert_eq!(
            window_cx.update(|_window, cx| workspace.read(cx).panel_size_state::<LeftPanel>(cx)),
            Some(custom),
            "the stored state round-trips back unchanged"
        );
    }

    /// `Workspace::pane_for_entity_id` resolves a pane from the flat pane list by
    /// the *pane's own* `EntityId` — distinct from `pane_for`/`pane_for_item_id`,
    /// which look up by item. It's a pure `self.panes` scan, so deterministic.
    #[gpui::test]
    async fn example_pane_for_entity_id_resolves_by_pane_id(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        window_cx.update(|_window, cx| {
            let active = workspace.read(cx).active_pane().clone();
            let pane_id = active.entity_id();

            let resolved = workspace
                .read(cx)
                .pane_for_entity_id(pane_id)
                .expect("a pane's own EntityId resolves back to it");
            assert_eq!(
                resolved.entity_id(),
                pane_id,
                "pane_for_entity_id returns the matching pane"
            );

            // An item's id never equals a pane's id, so keying on the pane misses.
            let item_id = active
                .read(cx)
                .item_for_index(0)
                .expect("the seeded pane has an item")
                .item_id();
            assert!(
                workspace.read(cx).pane_for_entity_id(item_id).is_none(),
                "pane_for_entity_id keys on the pane id, not item ids"
            );
        });
    }

    /// `Workspace::default_dock_flex` is a pure per-axis rule: side docks
    /// (horizontal) get a default flex of `1.0`; the bottom dock (vertical) has
    /// no flex. No bounds/layout involved, so fully deterministic.
    #[gpui::test]
    async fn example_default_dock_flex_is_per_axis(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        window_cx.update(|_window, cx| {
            let workspace = workspace.read(cx);
            assert_eq!(
                workspace.default_dock_flex(DockPosition::Left),
                Some(1.0),
                "the left dock defaults to unit flex"
            );
            assert_eq!(
                workspace.default_dock_flex(DockPosition::Right),
                Some(1.0),
                "the right dock defaults to unit flex"
            );
            assert_eq!(
                workspace.default_dock_flex(DockPosition::Bottom),
                None,
                "the bottom dock is vertical and has no flex"
            );
        });
    }

    /// `Dock`'s pure panel-entry lookup accessors: `position`, `panels_len`, and
    /// the `panel_index_for_*` family resolve by panel type / persistent name with
    /// no layout or focus dependency, so every read is deterministic.
    #[gpui::test]
    async fn example_dock_panel_lookups_resolve_by_type_and_name(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let left_dock = window_cx.update(|_window, cx| {
            workspace
                .read(cx)
                .dock_at_position(DockPosition::Left)
                .clone()
        });

        window_cx.update(|_window, cx| {
            let dock = left_dock.read(cx);
            assert_eq!(dock.position(), DockPosition::Left);
            assert_eq!(
                dock.panels_len(),
                1,
                "the left dock registers only the LeftPanel"
            );
            assert_eq!(
                dock.panel_index_for_type::<LeftPanel>(),
                Some(0),
                "panel_index_for_type finds the panel of that type"
            );
            assert_eq!(
                dock.panel_index_for_type::<BottomPanel>(),
                None,
                "a panel type belonging to another dock is absent here"
            );
            assert_eq!(
                dock.panel_index_for_persistent_name("left panel"),
                Some(0),
                "lookup by persistent name hits the registered panel"
            );
            assert_eq!(
                dock.panel_index_for_persistent_name("no such panel"),
                None,
                "unknown persistent names miss"
            );
        });
    }

    /// `Dock::panel_for_id` resolves a registered panel handle by its `EntityId`
    /// (which is exactly `PanelHandle::panel_id`). Deterministic regardless of
    /// open/active state: the left dock holds LeftPanel but not BottomPanel, so
    /// the former resolves and the latter misses.
    #[gpui::test]
    async fn example_dock_panel_for_id_resolves_registered_panel(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let (left_dock, left_id, bottom_id) = window_cx.update(|_window, cx| {
            let root = root.read(cx);
            let left_dock = workspace
                .read(cx)
                .dock_at_position(DockPosition::Left)
                .clone();
            (
                left_dock,
                root.dock_panels.0.entity_id(),
                root.dock_panels.1.entity_id(),
            )
        });

        window_cx.update(|_window, cx| {
            let dock = left_dock.read(cx);
            assert!(
                dock.panel_for_id(left_id).is_some(),
                "the left dock resolves its registered LeftPanel by id"
            );
            assert!(
                dock.panel_for_id(bottom_id).is_none(),
                "a panel registered in another dock does not resolve here"
            );
        });
    }

    /// `PaneGroup`'s pure tree accessors `last_pane` and
    /// `full_height_column_count` (reached via `Workspace::center`). On the
    /// fresh single-pane center the tree is one leaf, so first == last == the
    /// active pane and the column count is 1 — no mutation, no layout needed.
    #[gpui::test]
    async fn example_center_pane_group_tree_accessors(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        window_cx.update(|_window, cx| {
            let active_id = workspace.read(cx).active_pane().entity_id();
            let center = workspace.read(cx).center();
            assert_eq!(
                center.full_height_column_count(),
                1,
                "a single unsplit pane is one full-height column"
            );
            assert_eq!(
                center.first_pane().entity_id(),
                active_id,
                "first_pane is the only pane"
            );
            assert_eq!(
                center.last_pane().entity_id(),
                active_id,
                "last_pane is the only pane"
            );
        });
    }

    /// The `Toolbar`'s public state surface: `can_navigate` (starts true) is
    /// toggled by the pure-store `set_can_navigate`, and `hidden` (starts false
    /// with no active item) reads the toolbar's visibility flag. Both are field
    /// reads; `set_can_navigate` only stores + notifies, so all deterministic.
    #[gpui::test]
    async fn example_toolbar_can_navigate_and_hidden_accessors(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let toolbar = window_cx
            .update(|_window, cx| workspace.read(cx).active_pane().read(cx).toolbar().clone());

        window_cx.update(|_window, cx| {
            assert!(
                toolbar.read(cx).can_navigate(),
                "a fresh toolbar starts navigable"
            );
            assert!(
                !toolbar.read(cx).hidden(),
                "a fresh toolbar with no hidden-item state is visible"
            );
        });

        window_cx.update(|_window, cx| {
            toolbar.update(cx, |toolbar, cx| toolbar.set_can_navigate(false, cx));
        });

        window_cx.update(|_window, cx| {
            assert!(
                !toolbar.read(cx).can_navigate(),
                "set_can_navigate round-trips through the getter"
            );
        });
    }

    /// Two more pure `Pane` bits: `index_for_item` is the by-reference sibling of
    /// `index_for_item_id` (delegates through `item.item_id()`), and
    /// `drag_split_direction` / `set_drag_split_direction` round-trip an
    /// `Option<SplitDirection>` field with no notify or layout dependency.
    #[gpui::test]
    async fn example_pane_index_for_item_and_drag_split_direction(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let pane = window_cx.update(|_window, cx| workspace.read(cx).active_pane().clone());

        window_cx.update(|_window, cx| {
            let first = pane
                .read(cx)
                .item_for_index(0)
                .expect("the seeded pane has an item");
            assert_eq!(
                pane.read(cx).index_for_item(first),
                Some(0),
                "index_for_item resolves a present item by reference"
            );
            assert_eq!(
                pane.read(cx).drag_split_direction(),
                None,
                "no drag split is pending initially"
            );
        });

        window_cx.update(|_window, cx| {
            pane.update(cx, |pane, _cx| {
                pane.set_drag_split_direction(Some(SplitDirection::Right))
            });
            assert_eq!(
                pane.read(cx).drag_split_direction(),
                Some(SplitDirection::Right),
                "set_drag_split_direction round-trips through the getter"
            );

            pane.update(cx, |pane, _cx| pane.set_drag_split_direction(None));
            assert_eq!(
                pane.read(cx).drag_split_direction(),
                None,
                "clearing the pending drag split restores None"
            );
        });
    }

    /// `is_tab_pinned(ix)` is a pure `pinned_count > ix` read, and
    /// `unpin_tab_at` is the single-tab counterpart of the bulk
    /// `unpin_all_tabs`. Pinning index 0 keeps the front stable, so the pin
    /// count and per-index answers are observable synchronously.
    #[gpui::test]
    async fn example_is_tab_pinned_and_unpin_tab_at(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let pane = window_cx.update(|_window, cx| workspace.read(cx).active_pane().clone());

        window_cx.update(|window, cx| {
            assert!(
                !pane.read(cx).is_tab_pinned(0) && !pane.read(cx).is_tab_pinned(1),
                "no tabs start pinned"
            );

            pane.update(cx, |pane, cx| pane.pin_tab_at(0, window, cx));
            assert!(
                pane.read(cx).is_tab_pinned(0),
                "index 0 now falls within pinned_count"
            );
            assert!(
                !pane.read(cx).is_tab_pinned(1),
                "only one tab is pinned, so index 1 is not"
            );

            pane.update(cx, |pane, cx| pane.unpin_tab_at(0, window, cx));
            assert!(
                !pane.read(cx).is_tab_pinned(0),
                "unpin_tab_at clears the pin at that index"
            );
        });
    }

    #[gpui::test]
    async fn example_go_back_activates_an_item_still_open(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let first_id = window_cx.update(|window, cx| {
            let pane = workspace.read(cx).active_pane().clone();
            let back_target = cx.new(|cx| MockItem::new("nav-target", cx));
            let newest = cx.new(|cx| MockItem::new("nav-newest", cx));
            workspace.update(cx, |workspace, cx| {
                workspace.add_item_to_active_pane(
                    Box::new(back_target.clone()),
                    None,
                    true,
                    window,
                    cx,
                );
                workspace.add_item_to_active_pane(Box::new(newest), None, true, window, cx);
            });
            pane.update(cx, |pane, cx| {
                pane.nav_history_mut().push::<u32>(
                    None,
                    Arc::new(back_target.downgrade()),
                    false,
                    None,
                    cx,
                );
            });
            back_target.entity_id()
        });

        window_cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                let pane = workspace.active_pane().downgrade();
                workspace.go_back(pane, window, cx).detach_and_log_err(cx);
            });
        });
        window_cx.run_until_parked();

        window_cx.update(|_window, cx| {
            let active = workspace
                .read(cx)
                .active_pane()
                .read(cx)
                .active_item()
                .expect("an item is active");
            assert_eq!(
                active.item_id(),
                first_id,
                "going back reactivates the still-open item"
            );
        });
    }

    /// Drives the seam half: popping an entry whose item was *closed* must hand the
    /// recorded [`WorkspacePath`] to the installed [`Workspace::set_item_opener`] and
    /// rebuild the item. The mock item reports a path (pathless items are purged from
    /// history on close), so its entry survives closing and the opener re-adds it.
    #[gpui::test]
    async fn example_go_back_reopens_a_closed_item_via_the_opener(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let closed_path =
            WorkspacePath::parse(1, "closed.rs", util::paths::PathStyle::local()).expect("valid");
        let expected_path = closed_path.clone();

        window_cx.update(|window, cx| {
            let pane = workspace.read(cx).active_pane().clone();
            let closed = cx.new(|cx| MockItem::with_path("closed", closed_path, cx));
            let closed_id = closed.entity_id();
            workspace.update(cx, |workspace, cx| {
                workspace.add_item_to_active_pane(Box::new(closed.clone()), None, true, window, cx);
            });
            pane.update(cx, |pane, cx| {
                pane.nav_history_mut().push::<u32>(
                    None,
                    Arc::new(closed.downgrade()),
                    false,
                    None,
                    cx,
                );
            });
            pane.update(cx, |pane, cx| {
                pane.remove_item(closed_id, false, false, window, cx);
            });
            assert_eq!(
                pane.read(cx).items_len(),
                2,
                "only the two seeded items remain after closing"
            );
        });

        window_cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                let pane = workspace.active_pane().downgrade();
                workspace.go_back(pane, window, cx).detach_and_log_err(cx);
            });
        });
        window_cx.run_until_parked();

        window_cx.update(|_window, cx| {
            let pane = workspace.read(cx).active_pane().clone();
            let active = pane
                .read(cx)
                .active_item()
                .expect("the opener rebuilt and activated an item");
            assert_eq!(
                active.workspace_path(cx).as_ref(),
                Some(&expected_path),
                "the reopened item carries the closed item's path"
            );
            assert_eq!(pane.read(cx).items_len(), 3, "the item was added back");
        });
    }

    #[gpui::test]
    async fn example_toolbar_view_follows_the_active_pane_item(cx: &mut TestAppContext) {
        let (root, mut window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));

        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let pane = window_cx.update(|_window, cx| workspace.read(cx).active_pane().clone());

        // Root::new registers a MockToolbarView whose label mirrors the active item.
        let label = |window_cx: &mut VisualTestContext| {
            window_cx.update(|_window, cx| {
                pane.read(cx)
                    .toolbar()
                    .read(cx)
                    .item_of_type::<MockToolbarView>()
                    .map(|view| view.read(cx).active_item_label.clone())
            })
        };

        // The newest item ("buffer 1") is active on startup.
        assert_eq!(label(&mut window_cx), Some(Some("buffer 1".into())));

        // Activating the first tab pushes "buffer 0" into the toolbar view.
        window_cx.update(|window, cx| {
            pane.update(cx, |pane, cx| pane.activate_item(0, true, true, window, cx));
        });
        assert_eq!(label(&mut window_cx), Some(Some("buffer 0".into())));

        // Emptying the pane hides the view: it receives no active item.
        while window_cx.update(|_window, cx| pane.read(cx).items_len()) > 0 {
            window_cx.update(|window, cx| {
                pane.update(cx, |pane, cx| {
                    let id = pane.active_item().map(|item| item.item_id()).unwrap();
                    pane.remove_item(id, false, false, window, cx);
                });
            });
            window_cx.run_until_parked();
        }
        assert_eq!(label(&mut window_cx), Some(None));
    }

    /// Proves the `Item -> SearchableItemHandle` bridge end-to-end through the
    /// toolbar: activating a searchable item lets the view capture an erased
    /// handle via `Item::as_searchable`, and the view's Find button drives that
    /// handle back into the concrete item — the same path the real search bar
    /// takes, with no project dependency anywhere.
    #[gpui::test]
    async fn example_search_toolbar_view_bridges_to_searchable_item(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());
        let pane = window_cx.update(|_window, cx| workspace.read(cx).active_pane().clone());

        let search_view = window_cx.update(|_window, cx| {
            pane.read(cx)
                .toolbar()
                .read(cx)
                .item_of_type::<MockSearchToolbarView>()
                .expect("Root::new registers the search view")
        });
        let match_count = |window_cx: &mut VisualTestContext| {
            window_cx.update(|_window, cx| search_view.read(cx).match_count)
        };

        // The seeded items are plain MockItems, so no find has run yet.
        assert_eq!(match_count(window_cx), 0, "the view starts with no matches");

        // Adding a searchable item activates it; core's toolbar fan-out lets the
        // view bridge it into a handle through Item::as_searchable.
        let search_item = window_cx.update(|window, cx| {
            let item = cx.new(|cx| BufferSearchItem::new("foo bar foo baz foo", cx));
            workspace.update(cx, |workspace, cx| {
                workspace.add_item_to_active_pane(Box::new(item.clone()), None, true, window, cx);
            });
            item
        });

        // The view's Find button runs a search through the erased handle; matches
        // travel as an `AnyVec`, so neither this nor the view names the item type.
        window_cx.update(|window, cx| {
            search_view.update(cx, |view, cx| view.run_find("foo", window, cx));
        });
        window_cx.run_until_parked();

        assert_eq!(
            match_count(window_cx),
            3,
            "the view recorded the match count"
        );
        search_item.read_with(cx, |item, _cx| {
            assert_eq!(
                item.matches().to_vec(),
                vec![0..3, 8..11, 16..19],
                "find reached the item through the bridge"
            );
            assert_eq!(item.active_index(), Some(0), "the first match is activated");
        });
    }

    /// Proves find-and-replace runs end-to-end through the erased bridge using
    /// the assembly crate's query: the view's Replace button finds matches, then
    /// `replace_all` (core's default, looping the item's `replace`) rewrites the
    /// concrete item's text byte-accurately — no project dependency, no item
    /// type named on the caller side.
    #[gpui::test]
    async fn example_search_toolbar_replaces_all_matches(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let search_view = window_cx.update(|_window, cx| {
            let pane = workspace.read(cx).active_pane().clone();
            pane.read(cx)
                .toolbar()
                .read(cx)
                .item_of_type::<MockSearchToolbarView>()
                .expect("Root::new registers the search view")
        });

        let search_item = window_cx.update(|window, cx| {
            let item = cx.new(|cx| BufferSearchItem::new("foo bar foo baz foo", cx));
            workspace.update(cx, |workspace, cx| {
                workspace.add_item_to_active_pane(Box::new(item.clone()), None, true, window, cx);
            });
            item
        });

        window_cx.update(|window, cx| {
            search_view.update(cx, |view, cx| view.run_replace("foo", "FOO", window, cx));
        });
        window_cx.run_until_parked();

        search_item.read_with(cx, |item, _cx| {
            assert_eq!(
                item.text(),
                "FOO bar FOO baz FOO",
                "replace_all rewrote every match through the bridge"
            );
        });
    }

    /// Proves the production assembly wiring: `workspace_zed::init` installs the
    /// `PaneSearchBarCallbacks` global, and a pane host calls `setup_search_bar` to
    /// reveal the assembly `BufferSearchBar` in the pane toolbar. `Toolbar::add_item`
    /// runs `ToolbarItemView::set_active_pane_item`, so the bar adopts the active
    /// item's erased searchable handle and finds through core — the same seam the
    /// terminal panel uses, with no concrete item type named on the host side.
    #[gpui::test]
    async fn example_installs_assembly_search_bar_via_seam(cx: &mut TestAppContext) {
        cx.update(|cx| workspace_zed::init(cx));
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let workspace = window_cx.update(|_window, cx| root.read(cx).workspace.clone());

        let search_item = window_cx.update(|window, cx| {
            let item = cx.new(|cx| BufferSearchItem::new("foo bar foo baz foo", cx));
            workspace.update(cx, |workspace, cx| {
                workspace.add_item_to_active_pane(Box::new(item.clone()), None, true, window, cx);
            });
            item
        });
        window_cx.run_until_parked();

        let bar = window_cx.update(|window, cx| {
            let toolbar = workspace.read(cx).active_pane().read(cx).toolbar().clone();
            (cx.global::<workspace_zed::PaneSearchBarCallbacks>()
                .setup_search_bar)(&toolbar, window, cx);
            toolbar
                .read(cx)
                .item_of_type::<workspace_zed::BufferSearchBar>()
        });
        let bar = bar.expect("the seam installed a BufferSearchBar in the toolbar");

        window_cx.update(|window, cx| {
            bar.update(cx, |bar, cx| {
                bar.set_query("foo".into(), Some("FOO".into()));
                bar.set_case_sensitive(true);
                bar.search(window, cx);
            });
        });
        window_cx.run_until_parked();

        let count = window_cx.update(|_window, cx| bar.read(cx).match_count());
        assert_eq!(
            count, 3,
            "the seam-installed bar found matches through core"
        );
        search_item.read_with(cx, |item, _cx| {
            assert_eq!(
                item.matches().to_vec(),
                vec![0..3, 8..11, 16..19],
                "find reached the item through the erased bridge"
            );
        });
    }

    /// Proves core's [`StatusBar`] fan-out: it observes the active pane and
    /// re-broadcasts that pane's active item to every [`StatusItemView`], so the
    /// view reflects the current tab label and drops back to `None` when the pane
    /// empties — without the view ever naming the concrete item type.
    #[gpui::test]
    async fn example_status_bar_fans_out_active_item(cx: &mut TestAppContext) {
        let (root, window_cx) = cx.add_window_view(|window, cx| Root::new(window, cx));
        let (workspace, status_bar) = window_cx.update(|_window, cx| {
            let root = root.read(cx);
            (root.workspace.clone(), root.status_bar.clone())
        });
        let active_label = |window_cx: &mut VisualTestContext| {
            window_cx.update(|_window, cx| {
                status_bar
                    .read(cx)
                    .item_of_type::<MockStatusItem>()
                    .expect("Root::new adds a status item")
                    .read(cx)
                    .active_label
                    .clone()
            })
        };

        // Root seeds two items, so the view already reflects an active item.
        assert!(
            active_label(window_cx).is_some(),
            "the active item fans out to the status view on construction"
        );

        // Closing every item empties the pane; core re-broadcasts None to the view.
        for _ in 0..2 {
            window_cx.update(|window, cx| {
                workspace.update(cx, |workspace, cx| {
                    let pane = workspace.active_pane().clone();
                    let id = pane.read(cx).active_item().map(|item| item.item_id());
                    if let Some(id) = id {
                        pane.update(cx, |pane, cx| {
                            pane.close_item_by_id(id, SaveIntent::Close, window, cx)
                                .detach_and_log_err(cx);
                        });
                    }
                });
            });
            window_cx.run_until_parked();
        }

        assert!(
            active_label(window_cx).is_none(),
            "an empty pane fans out None to the status view"
        );
    }
}

use ely_core::buttons::{Button, ButtonVariant};
use ely_core::feedback::EmptyState;
use ely_core::lists::{List, ListItem};
use ely_core::primitives::{Icon, IconName};
use ely_core::typography::Caption;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, Styled, Task, WeakEntity, Window, div, px,
};
use gpui_kit::component::{h_flex, v_flex};

use ui::components::responsive::{ContainerSize, Responsive};
use workspace_core::item::{Item, ItemEvent, SaveOptions, SerializableItem};
use workspace_core::layout::ItemId;
use workspace_core::workspace::Workspace;
use workspace_core::{ModelHandle, WorkspaceId, WorkspacePath};

pub(crate) struct WelcomeScreen {
    focus_handle: FocusHandle,
}

impl WelcomeScreen {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
        }
    }
}

impl Focusable for WelcomeScreen {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

pub(crate) enum WelcomeScreenEvent {}

impl EventEmitter<WelcomeScreenEvent> for WelcomeScreen {}

impl Item for WelcomeScreen {
    type Event = WelcomeScreenEvent;

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        SharedString::new_static("新建标签页")
    }

    fn to_item_events(event: &Self::Event, _f: &mut dyn FnMut(ItemEvent)) {
        match *event {}
    }

    fn workspace_path(&self, _cx: &App) -> Option<WorkspacePath> {
        None
    }

    fn is_dirty(&self, _cx: &App) -> bool {
        false
    }

    // The empty state holds nothing saveable; reporting false keeps it out of
    // `Pane::save_item`'s `can_save` gate entirely.
    fn can_save(&self, _cx: &App) -> bool {
        false
    }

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

    fn can_split(&self) -> bool {
        false
    }

    fn clone_on_split(
        &self,
        _workspace_id: Option<WorkspaceId>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Task<Option<Entity<Self>>> {
        Task::ready(None)
    }
}

/// Making the item serializable lets the layout registry round-trip it by kind.
/// A restored item is a fresh entity, so its id only survives as the payload
/// handed to `deserialize` — the label rebuilds from it, which is exactly what
/// the persistence test compares against.
impl SerializableItem for WelcomeScreen {
    fn serialized_item_kind() -> &'static str {
        "Mock"
    }

    fn cleanup(
        _workspace_id: WorkspaceId,
        _alive_items: Vec<ItemId>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<anyhow::Result<()>> {
        Task::ready(Ok(()))
    }

    fn deserialize(
        _model: Box<dyn ModelHandle>,
        _workspace: WeakEntity<Workspace>,
        _workspace_id: WorkspaceId,
        _item_id: ItemId,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Entity<Self>>> {
        Task::ready(Ok(cx.new(|cx| WelcomeScreen::new(cx))))
    }

    fn serialize(
        &mut self,
        _workspace: &mut Workspace,
        _item_id: ItemId,
        _closing: bool,
        _cx: &mut Context<Self>,
    ) -> Option<Task<anyhow::Result<()>>> {
        None
    }

    fn should_serialize(&self, _event: &Self::Event) -> bool {
        false
    }
}

/// The shared welcome visual: the empty-state placeholder (CONTEXT.md 空态).
/// Rendered by the welcome tab item and by document windows before an
/// archive loads. Action buttons are wired to the open/new flow by the
/// assembly layer once the components step lands.
/// Container width at which the recents list moves beside the actions
/// (CONTEXT.md 空态: narrow stacks actions above recents, wide puts recents
/// on the right).
const RECENTS_SIDE_BY_SIDE_MIN_WIDTH: f32 = 520.0;

/// The actions block of the empty state: ely's EmptyState (icon disc, title,
/// one-line help) with 打开 / 新建 wired to their actions.
fn welcome_actions() -> gpui::AnyElement {
    EmptyState::new("welcome-empty", IconName::FolderOpen, "欢迎")
        .body("打开一个压缩包开始使用。")
        .action(
            Button::new("open-archive", "打开压缩包…")
                .primary()
                .on_click(|_event, window, cx| {
                    window.dispatch_action(Box::new(app_action::OpenArchiveDialog), cx);
                }),
        )
        .action(
            Button::new("new-archive", "新建压缩包…")
                .variant(ButtonVariant::Secondary)
                .on_click(|_event, window, cx| {
                    window.dispatch_action(Box::new(app_action::NewArchiveDialog), cx);
                }),
        )
        .into_any_element()
}

/// The recents block: real entries from settings, ely's List/ListItem rows,
/// click to open. The section header shows even when the list is empty.
fn recents_list(cx: &App) -> gpui::AnyElement {
    let recents: Vec<String> = crate::keys::recents::settings().archives.get(cx);

    v_flex()
        .w(px(280.0))
        .gap_1()
        .child(Caption::new("最近打开"))
        .child(List::new().children(recents.into_iter().map(|entry| {
            let path = entry.clone();
            ListItem::new(SharedString::from(format!("recent-{entry}")), entry)
                .leading(Icon::new(IconName::FileArchive))
                .on_click(move |_event, window, cx| {
                    window.dispatch_action(
                        Box::new(app_action::OpenArchive(path.clone().into())),
                        cx,
                    );
                })
        })))
        .into_any_element()
}

/// The shared welcome visual: the empty-state placeholder (CONTEXT.md 空态).
/// Rendered by the welcome tab item and by document windows before an
/// archive loads. Responsive: narrow stacks actions above recents; wide puts
/// recents on the right.
pub(crate) fn welcome_empty_state() -> impl IntoElement {
    Responsive::new("welcome-empty-state", |size: ContainerSize, _window, cx| {
        if size.at_least(RECENTS_SIDE_BY_SIDE_MIN_WIDTH) {
            h_flex()
                .size_full()
                .justify_center()
                .gap_8()
                .p_8()
                .child(welcome_actions())
                .child(recents_list(cx))
                .into_any_element()
        } else {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_6()
                .p_8()
                .child(welcome_actions())
                .child(recents_list(cx))
                .into_any_element()
        }
    })
}

impl Render for WelcomeScreen {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        // Track the item's focus handle so the welcome tab participates in
        // focus dispatch (Ctrl-W's tab close) like any other item.
        div()
            .flex_1()
            .track_focus(&self.focus_handle)
            .child(welcome_empty_state())
    }
}

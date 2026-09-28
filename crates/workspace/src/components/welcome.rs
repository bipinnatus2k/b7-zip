use gpui::{div, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Task, WeakEntity, Window, px};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle};
use gpui_kit::component::{h_flex, v_flex};
use settings;
use ui::components::responsive::{ContainerSize, Responsive};
use workspace_core::item::{Item, ItemEvent, SaveOptions, SerializableItem};
use workspace_core::{ModelHandle, WorkspaceId, WorkspacePath};
use workspace_core::layout::ItemId;
use workspace_core::workspace::Workspace;

pub(crate) struct WelcomeScreen {
    focus_handle: FocusHandle,
}

impl WelcomeScreen {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle()
        }
    }
}

impl Focusable for WelcomeScreen {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

pub(crate) enum WelcomeScreenEvent {

}

impl EventEmitter<WelcomeScreenEvent> for WelcomeScreen {

}

impl Item for WelcomeScreen {
    type Event = WelcomeScreenEvent;

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        SharedString::new_static("New Tab")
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

/// The actions block of the empty state: 打开 / 新建 wired to their actions.
fn welcome_actions() -> gpui::AnyElement {
    Empty::new()
        .header(
            EmptyHeader::new()
                .media(
                    EmptyMedia::new()
                        .with_variant(EmptyMediaVariant::Icon)
                        .child(Icon::new(IconName::FolderOpen)),
                )
                .title(EmptyTitle::new().child("欢迎"))
                .description(EmptyDescription::new().child("打开一个压缩包开始使用。")),
        )
        .content(
            EmptyContent::new()
                .flex_row()
                .flex_wrap()
                .justify_center()
                .gap_2()
                .child(
                    Button::new("open-archive")
                        .label("打开压缩包")
                        .on_click(|_event, window, cx| {
                            window.dispatch_action(Box::new(app_action::OpenArchiveDialog), cx);
                        }),
                )
                .child(
                    Button::new("new-archive")
                        .secondary()
                        .label("新建压缩包")
                        .on_click(|_event, window, cx| {
                            window.dispatch_action(Box::new(app_action::NewArchiveDialog), cx);
                        }),
                ),
        )
        .into_any_element()
}

/// The recents block: real entries from settings, click to open.
fn recents_list(cx: &App) -> gpui::AnyElement {
    let recents: Vec<String> = settings::global(cx).recent_archives.clone();

    v_flex()
        .w(px(280.0))
        .gap_1()
        .child(div().px_2().text_size(px(12.)).child("最近打开"))
        .children(recents.into_iter().map(|entry| {
            let path = entry.clone();
            div()
                .id(SharedString::from(format!("recent-{entry}")))
                .px_2()
                .py_1()
                .rounded_sm()
                .hover(|this| this.bg(gpui::hsla(0.0, 0.0, 0.5, 0.12)))
                .child(entry)
                .on_click(move |_event, window, cx| {
                    window.dispatch_action(
                        Box::new(app_action::OpenArchive(path.clone().into())),
                        cx,
                    );
                })
        }))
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
        div().flex_1().child(welcome_empty_state())
    }
}
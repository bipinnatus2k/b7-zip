use gpui::{div, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement, Render, SharedString, Styled, Task, WeakEntity, Window};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::button::Button;
use gpui_kit::component::empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle};
use gpui_kit::component::link::Link;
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

enum WelcomeScreenEvent {

}

impl EventEmitter<WelcomeScreenEvent> for WelcomeScreen {

}

impl Item for WelcomeScreen {
    type Event = WelcomeScreenEvent;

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
    ) -> Task<anyhow::Result<()>> {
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
    ) -> Task<anyhow::Result<()>> {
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
        Task::ready(Some(cx.new(move |cx| WelcomeScreen {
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
        item_id: ItemId,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Entity<Self>>> {
        Task::ready(Ok(cx.new(|cx| WelcomeScreen::new(format!("item {item_id}"), cx))))
    }

    fn serialize(
        &mut self,
        _workspace: &mut Workspace,
        _item_id: ItemId,
        _closing: bool,
        _cx: &mut Context<Self>,
    ) -> Option<Task<anyhow::Result<()>>> {
        Some(Task::ready(Ok(())))
    }

    fn should_serialize(&self, _event: &Self::Event) -> bool {
        false
    }
}

impl Render for WelcomeScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().flex_1().child(
            Empty::new()
                .header(
                    EmptyHeader::new()
                        .media(
                            EmptyMedia::new()
                                .with_variant(EmptyMediaVariant::Icon)
                                .child(Icon::new(IconName::Folder)),
                        )
                        .title(EmptyTitle::new().child("No projects yet"))
                        .description(
                            EmptyDescription::new()
                                .child("Create your first project to get started."),
                        ),
                )
                .content(
                    EmptyContent::new()
                        .flex_row()
                        .flex_wrap()
                        .justify_center()
                        .gap_2()
                        .child(Button::new("create-project").label("Create project…"))
                        .child(
                            Button::new("import-project")
                                .outline()
                                .label("Import project…"),
                        ),
                )
                .child(
                    Link::new("empty-help")
                        .href("https://gpui-kit.com/docs/getting-started")
                        .text_sm()
                        .child("Learn more"),
                )
        )
    }
}
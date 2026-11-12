//! Generalized `Item` trait family, ported from `crates/workspace/src/item.rs`.
//!
//! This is the Phase-1 feasibility spike for the trait generalization: every
//! signature that leaked `Entity<Project>` / `ProjectPath` / language types in
//! the original now goes through [`ModelHandle`] / [`WorkspacePath`] /
//! [`ItemCapability`] so the trait family compiles without the project,
//! language, or collab crates.

use gpui::{
    AnyElement, AnyEntity, AnyView, App, Context, Entity, EntityId, EventEmitter, FocusHandle,
    Focusable, Pixels, Point, Render, SharedString, Subscription, Task, TaskExt, WeakEntity,
    Window,
};
use std::any::Any;
use std::sync::Arc;

use gpui::AppContext as _;

use crate::{ModelEntryId, ModelHandle, WorkspaceId, path::WorkspacePath};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemEvent {
    CloseItem,
    UpdateTab,
    UpdateBreadcrumbs,
    Edit,
}

/// Replaces `language::Capability` on the original `Item::capability`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemCapability {
    ReadOnly,
    ReadWrite,
}

/// Ported from `pane.rs`; the original's serde/JsonSchema derives arrive with
/// the save actions in the assembly layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveIntent {
    /// write all files (even if unchanged)
    /// prompt before overwriting on-disk changes
    Save,
    /// same as Save, but always formats regardless of the format_on_save setting
    FormatAndSave,
    /// same as Save, but without auto formatting
    SaveWithoutFormat,
    /// write any files that have local changes
    /// prompt before overwriting on-disk changes
    SaveAll,
    /// always prompt for a new path
    SaveAs,
    /// prompt "you have unsaved changes" before writing
    Close,
    /// write all dirty files, don't prompt on conflict
    Overwrite,
    /// skip all save-related behavior
    Skip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemBufferKind {
    Multibuffer,
    Singleton,
    None,
}

pub trait Item: Focusable + EventEmitter<Self::Event> + Render + Sized {
    type Event;

    fn tab_content_text(&self, detail: usize, cx: &App) -> SharedString;

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent));

    fn include_in_nav_history() -> bool {
        true
    }

    /// Replaces `ItemHandle::project_path` used by navigation history; the
    /// original lived on the handle trait only because items asked the
    /// project for their `ProjectPath`.
    fn workspace_path(&self, _cx: &App) -> Option<WorkspacePath> {
        None
    }

    fn is_dirty(&self, _cx: &App) -> bool {
        false
    }

    fn can_save(&self, _cx: &App) -> bool {
        false
    }

    fn save(
        &mut self,
        model: Box<dyn ModelHandle>,
        options: SaveOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>>;

    fn save_as(
        &mut self,
        model: Box<dyn ModelHandle>,
        path: WorkspacePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>>;

    fn capability(&self, _cx: &App) -> ItemCapability {
        ItemCapability::ReadWrite
    }

    /// Replaces `Option<(Vec<HighlightedText>, Option<Font>)>` from the
    /// language crate with erased elements.
    fn breadcrumbs(&self, _cx: &App) -> Option<Vec<AnyElement>> {
        None
    }

    fn buffer_kind(&self, _cx: &App) -> ItemBufferKind {
        ItemBufferKind::None
    }

    /// Generalizes `ItemHandle::project_paths`: every model path this item
    /// is displaying, used for singleton deduplication.
    fn workspace_paths(&self, cx: &App) -> Vec<WorkspacePath> {
        self.workspace_path(cx).into_iter().collect()
    }

    fn entry_ids(&self, _cx: &App) -> Vec<ModelEntryId> {
        Vec::new()
    }

    fn suggested_filename(&self, cx: &App) -> SharedString {
        self.tab_content_text(0, cx)
    }

    fn preserve_preview(&self, _cx: &App) -> bool {
        false
    }

    fn can_split(&self) -> bool {
        false
    }

    fn clone_on_split(
        &self,
        _workspace_id: Option<WorkspaceId>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Task<Option<Entity<Self>>>
    where
        Self: Sized,
    {
        unimplemented!("clone_on_split() must be implemented if can_split() returns true")
    }

    fn navigate(
        &mut self,
        _data: Arc<dyn Any + Send>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> bool {
        false
    }

    fn deactivated(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}

    fn workspace_deactivated(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}

    fn on_removed(&self, _cx: &mut Context<Self>) {}

    fn pane_changed(&mut self, _new_pane_id: EntityId, _cx: &mut Context<Self>) {}

    /// Whether the workspace toolbar should be shown while this item is active.
    /// Items that want the full window height (e.g. a terminal) return false.
    fn show_toolbar(&self) -> bool {
        true
    }

    /// Downcast hook from the erased [`Item`] world into the search world: a
    /// searchable item returns a [`SearchableItemHandle`] for itself so the
    /// toolbar/pane can drive find/next/prev without naming the concrete type.
    /// Non-searchable items return `None`. The default is `None`; search-capable
    /// items override it in their `impl Item`.
    ///
    /// [`SearchableItemHandle`]: crate::search::SearchableItemHandle
    fn as_searchable(
        &self,
        _item: &Entity<Self>,
        _cx: &App,
    ) -> Option<Box<dyn crate::search::SearchableItemHandle>>
    where
        Self: Sized,
    {
        None
    }

    fn pixel_position_of_cursor(&self, _cx: &App) -> Option<Point<Pixels>> {
        None
    }

    fn has_conflict(&self, _cx: &App) -> bool {
        false
    }

    fn has_deleted_file(&self, _cx: &App) -> bool {
        false
    }

    fn can_save_as(&self, _cx: &App) -> bool {
        false
    }

    fn toggle_read_only(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}

    fn reload(
        &mut self,
        _model: Box<dyn ModelHandle>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        unimplemented!("reload() must be implemented if can_save() returns true")
    }

    /// Renamed from the original `telemetry_event_text`: core never emits
    /// telemetry, the assembly layer subscribes and reports instead.
    fn analytics_event_text(&self) -> Option<&'static str> {
        None
    }

    /// Hook called when the item is added to a pane, letting items subscribe
    /// to pane-scoped events. Mirrors the original `Item::added_to_pane`.
    fn added_to_pane(
        &mut self,
        _workspace: &mut crate::workspace::Workspace,
        _pane: Entity<crate::pane::Pane>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }
}

/// Options for the next call to save.
#[derive(Debug)]
pub struct SaveOptions {
    pub format: bool,
    pub force_format: bool,
    pub autosave: bool,
}

pub trait ItemHandle: 'static + Send {
    fn item_focus_handle(&self, cx: &App) -> FocusHandle;

    fn subscribe_to_item_events(
        &self,
        window: &mut Window,
        cx: &mut App,
        handler: Box<dyn Fn(ItemEvent, &mut Window, &mut App)>,
    ) -> Subscription;

    fn item_id(&self) -> EntityId;

    fn to_any(&self) -> AnyEntity;

    fn to_any_view(&self) -> AnyView;

    /// The layout-persistence view of this item: `Some` only when the item's
    /// type is registered in the [`SerializableItemRegistry`].
    fn to_serializable_item_handle(&self, cx: &App) -> Option<Box<dyn SerializableItemHandle>>;

    fn boxed_clone(&self) -> Box<dyn ItemHandle>;

    fn downgrade_item(&self) -> Box<dyn WeakItemHandle>;

    fn tab_content_text(&self, detail: usize, cx: &App) -> SharedString;

    fn include_in_nav_history(&self) -> bool;

    fn workspace_path(&self, cx: &App) -> Option<WorkspacePath>;

    fn is_dirty(&self, cx: &App) -> bool;

    fn can_save(&self, cx: &App) -> bool;

    fn save(
        &self,
        model: Box<dyn ModelHandle>,
        options: SaveOptions,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<()>>;

    fn save_as(
        &self,
        model: Box<dyn ModelHandle>,
        path: WorkspacePath,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<()>>;

    fn capability(&self, cx: &App) -> ItemCapability;

    fn show_toolbar(&self, cx: &App) -> bool;

    /// Erased accessor for [`Item::as_searchable`]; `Some` when the underlying
    /// item supports search. Lets a toolbar view obtain a
    /// [`SearchableItemHandle`] from a `&dyn ItemHandle`.
    ///
    /// [`SearchableItemHandle`]: crate::search::SearchableItemHandle
    fn to_searchable_item_handle(
        &self,
        cx: &App,
    ) -> Option<Box<dyn crate::search::SearchableItemHandle>>;

    fn breadcrumbs(&self, cx: &App) -> Option<Vec<AnyElement>>;

    fn buffer_kind(&self, cx: &App) -> ItemBufferKind;

    fn workspace_paths(&self, cx: &App) -> Vec<WorkspacePath>;

    fn entry_ids(&self, cx: &App) -> Vec<ModelEntryId>;

    fn suggested_filename(&self, cx: &App) -> SharedString;

    fn preserve_preview(&self, cx: &App) -> bool;

    fn can_split(&self, cx: &App) -> bool;

    fn clone_on_split(
        &self,
        workspace_id: Option<WorkspaceId>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Option<Box<dyn ItemHandle>>>;

    fn navigate(&self, data: Arc<dyn Any + Send>, window: &mut Window, cx: &mut App) -> bool;

    fn deactivated(&self, window: &mut Window, cx: &mut App);

    fn workspace_deactivated(&self, window: &mut Window, cx: &mut App);

    fn on_removed(&self, cx: &mut App);

    fn pane_changed(&self, new_pane_id: EntityId, cx: &mut App);

    fn pixel_position_of_cursor(&self, cx: &App) -> Option<Point<Pixels>>;

    fn has_conflict(&self, cx: &App) -> bool;

    fn has_deleted_file(&self, cx: &App) -> bool;

    fn can_save_as(&self, cx: &App) -> bool;

    fn toggle_read_only(&self, window: &mut Window, cx: &mut App);

    fn reload(
        &self,
        model: Box<dyn ModelHandle>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<()>>;

    fn analytics_event_text(&self, cx: &App) -> Option<&'static str>;

    fn added_to_pane(
        &self,
        workspace: &mut crate::workspace::Workspace,
        pane: Entity<crate::pane::Pane>,
        window: &mut Window,
        cx: &mut Context<crate::workspace::Workspace>,
    );

    fn can_autosave(&self, cx: &App) -> bool {
        let is_deleted = self.entry_ids(cx).is_empty();
        self.is_dirty(cx) && !self.has_conflict(cx) && self.can_save(cx) && !is_deleted
    }
}

pub trait WeakItemHandle: Send + Sync {
    fn item_id(&self) -> EntityId;

    fn boxed_clone(&self) -> Box<dyn WeakItemHandle>;

    fn upgrade_to_item_handle(&self) -> Option<Box<dyn ItemHandle>>;
}

impl<T: Item> ItemHandle for Entity<T> {
    fn item_focus_handle(&self, cx: &App) -> FocusHandle {
        self.read(cx).focus_handle(cx)
    }

    fn subscribe_to_item_events(
        &self,
        window: &mut Window,
        cx: &mut App,
        handler: Box<dyn Fn(ItemEvent, &mut Window, &mut App)>,
    ) -> Subscription {
        window.subscribe(self, cx, move |_, event, window, cx| {
            T::to_item_events(event, &mut |item_event| handler(item_event, window, cx));
        })
    }

    fn item_id(&self) -> EntityId {
        self.entity_id()
    }

    fn to_any(&self) -> AnyEntity {
        self.clone().into()
    }

    fn to_any_view(&self) -> AnyView {
        AnyView::from(self.clone())
    }

    fn to_serializable_item_handle(&self, cx: &App) -> Option<Box<dyn SerializableItemHandle>> {
        SerializableItemRegistry::view_to_serializable_item_handle(self.to_any_view(), cx)
    }

    fn boxed_clone(&self) -> Box<dyn ItemHandle> {
        Box::new(self.clone())
    }

    fn downgrade_item(&self) -> Box<dyn WeakItemHandle> {
        Box::new(self.downgrade())
    }

    fn tab_content_text(&self, detail: usize, cx: &App) -> SharedString {
        self.read(cx).tab_content_text(detail, cx)
    }

    fn include_in_nav_history(&self) -> bool {
        T::include_in_nav_history()
    }

    fn workspace_path(&self, cx: &App) -> Option<WorkspacePath> {
        self.read(cx).workspace_path(cx)
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.read(cx).is_dirty(cx)
    }

    fn can_save(&self, cx: &App) -> bool {
        self.read(cx).can_save(cx)
    }

    fn save(
        &self,
        model: Box<dyn ModelHandle>,
        options: SaveOptions,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<()>> {
        self.update(cx, |item, cx| item.save(model, options, window, cx))
    }

    fn save_as(
        &self,
        model: Box<dyn ModelHandle>,
        path: WorkspacePath,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<()>> {
        self.update(cx, |item, cx| item.save_as(model, path, window, cx))
    }

    fn capability(&self, cx: &App) -> ItemCapability {
        self.read(cx).capability(cx)
    }

    fn show_toolbar(&self, cx: &App) -> bool {
        self.read(cx).show_toolbar()
    }

    fn to_searchable_item_handle(
        &self,
        cx: &App,
    ) -> Option<Box<dyn crate::search::SearchableItemHandle>> {
        self.read(cx).as_searchable(self, cx)
    }

    fn breadcrumbs(&self, cx: &App) -> Option<Vec<AnyElement>> {
        self.read(cx).breadcrumbs(cx)
    }

    fn buffer_kind(&self, cx: &App) -> ItemBufferKind {
        self.read(cx).buffer_kind(cx)
    }

    fn workspace_paths(&self, cx: &App) -> Vec<WorkspacePath> {
        self.read(cx).workspace_paths(cx)
    }

    fn entry_ids(&self, cx: &App) -> Vec<ModelEntryId> {
        self.read(cx).entry_ids(cx)
    }

    fn suggested_filename(&self, cx: &App) -> SharedString {
        self.read(cx).suggested_filename(cx)
    }

    fn preserve_preview(&self, cx: &App) -> bool {
        self.read(cx).preserve_preview(cx)
    }

    fn can_split(&self, cx: &App) -> bool {
        self.read(cx).can_split()
    }

    fn clone_on_split(
        &self,
        workspace_id: Option<WorkspaceId>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Option<Box<dyn ItemHandle>>> {
        let task = self.update(cx, |item, cx| item.clone_on_split(workspace_id, window, cx));
        // A foreground task is adapted on the foreground executor; crossing
        // to the background here would only add an executor hop.
        cx.spawn(async move |_cx| {
            task.await
                .map(|handle| Box::new(handle) as Box<dyn ItemHandle>)
        })
    }

    fn navigate(&self, data: Arc<dyn Any + Send>, window: &mut Window, cx: &mut App) -> bool {
        self.update(cx, |item, cx| item.navigate(data, window, cx))
    }

    fn deactivated(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |item, cx| item.deactivated(window, cx));
    }

    fn workspace_deactivated(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |item, cx| item.workspace_deactivated(window, cx));
    }

    fn on_removed(&self, cx: &mut App) {
        self.update(cx, |item, cx| item.on_removed(cx));
    }

    fn pane_changed(&self, new_pane_id: EntityId, cx: &mut App) {
        self.update(cx, |item, cx| item.pane_changed(new_pane_id, cx));
    }

    fn pixel_position_of_cursor(&self, cx: &App) -> Option<Point<Pixels>> {
        self.read(cx).pixel_position_of_cursor(cx)
    }

    fn has_conflict(&self, cx: &App) -> bool {
        self.read(cx).has_conflict(cx)
    }

    fn has_deleted_file(&self, cx: &App) -> bool {
        self.read(cx).has_deleted_file(cx)
    }

    fn can_save_as(&self, cx: &App) -> bool {
        self.read(cx).can_save_as(cx)
    }

    fn toggle_read_only(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |item, cx| item.toggle_read_only(window, cx));
    }

    fn reload(
        &self,
        model: Box<dyn ModelHandle>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<()>> {
        self.update(cx, |item, cx| item.reload(model, window, cx))
    }

    fn analytics_event_text(&self, cx: &App) -> Option<&'static str> {
        self.read(cx).analytics_event_text()
    }

    fn added_to_pane(
        &self,
        workspace: &mut crate::workspace::Workspace,
        pane: Entity<crate::pane::Pane>,
        window: &mut Window,
        cx: &mut Context<crate::workspace::Workspace>,
    ) {
        let item_id = self.item_id();

        // Upstream shape: one subscription per item, registered on the first
        // pane it enters. The mapping drives event forwarding and is cleared
        // when the item is released.
        if workspace
            .panes_by_item
            .insert(item_id, pane.downgrade())
            .is_none()
        {
            let mut subscription = Some(cx.subscribe_in(
                self,
                window,
                move |workspace, item: &Entity<T>, event, window, cx| {
                    let Some(pane) = workspace
                        .panes_by_item
                        .get(&item.item_id())
                        .and_then(|pane| pane.upgrade())
                    else {
                        return;
                    };

                    T::to_item_events(event, &mut |item_event| match item_event {
                        ItemEvent::UpdateTab => {
                            pane.update(cx, |_pane, cx| {
                                cx.emit(crate::pane::Event::ChangeItemTitle);
                                cx.notify();
                            });
                        }
                        ItemEvent::CloseItem => {
                            pane.update(cx, |pane, cx| {
                                pane.close_item_by_id(item_id, SaveIntent::Close, window, cx)
                            })
                            .detach_and_log_err(cx);
                        }
                        ItemEvent::UpdateBreadcrumbs => {
                            pane.update(cx, |_pane, cx| cx.notify());
                        }
                        ItemEvent::Edit => {}
                    });
                },
            ));

            cx.observe_release(self, move |workspace, _, _| {
                workspace.panes_by_item.remove(&item_id);
                subscription.take();
            })
            .detach();
        }

        // Keep the item-specific hook (default: no-op).
        self.update(cx, |item, cx| item.added_to_pane(workspace, pane, window, cx));
    }
}

impl<T: Item> WeakItemHandle for WeakEntity<T> {
    fn item_id(&self) -> EntityId {
        self.entity_id()
    }

    fn boxed_clone(&self) -> Box<dyn WeakItemHandle> {
        Box::new(self.clone())
    }

    fn upgrade_to_item_handle(&self) -> Option<Box<dyn ItemHandle>> {
        self.upgrade()
            .map(|entity| Box::new(entity) as Box<dyn ItemHandle>)
    }
}

/// Ported from `workspace::item`: the persistence half of the item family.
/// An item opts into session restore by implementing [`SerializableItem`] and
/// registering it with [`register_serializable_item`]; the registry is the
/// seam the layout store and the restore path resolve `SerializedItem::kind`
/// strings against.
///
/// Generalization from the original: where the original `deserialize` took
/// `Entity<Project>`, the core trait receives the erased
/// `Box<dyn ModelHandle>` for the workspace's model.
pub trait SerializableItem: Item {
    fn serialized_item_kind() -> &'static str;

    fn cleanup(
        workspace_id: WorkspaceId,
        alive_items: Vec<crate::layout::ItemId>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<()>>;

    fn deserialize(
        model: Box<dyn ModelHandle>,
        workspace: WeakEntity<crate::workspace::Workspace>,
        workspace_id: WorkspaceId,
        item_id: crate::layout::ItemId,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Entity<Self>>>;

    fn serialize(
        &mut self,
        workspace: &mut crate::workspace::Workspace,
        item_id: crate::layout::ItemId,
        closing: bool,
        cx: &mut Context<Self>,
    ) -> Option<Task<anyhow::Result<()>>>;

    fn should_serialize(&self, event: &Self::Event) -> bool;
}

pub trait SerializableItemHandle: ItemHandle {
    fn serialized_item_kind(&self) -> &'static str;

    fn serialize(
        &self,
        workspace: &mut crate::workspace::Workspace,
        closing: bool,
        cx: &mut App,
    ) -> Option<Task<anyhow::Result<()>>>;

    fn should_serialize(&self, event: &dyn Any, cx: &App) -> bool;
}

impl<T> SerializableItemHandle for Entity<T>
where
    T: SerializableItem,
{
    fn serialized_item_kind(&self) -> &'static str {
        T::serialized_item_kind()
    }

    fn serialize(
        &self,
        workspace: &mut crate::workspace::Workspace,
        closing: bool,
        cx: &mut App,
    ) -> Option<Task<anyhow::Result<()>>> {
        self.update(cx, |this, cx| {
            this.serialize(workspace, self.item_id().as_u64(), closing, cx)
        })
    }

    fn should_serialize(&self, event: &dyn Any, cx: &App) -> bool {
        event
            .downcast_ref::<T::Event>()
            .is_some_and(|event| self.read(cx).should_serialize(event))
    }
}

#[derive(Clone, Copy)]
struct SerializableItemDescriptor {
    deserialize: fn(
        Box<dyn ModelHandle>,
        WeakEntity<crate::workspace::Workspace>,
        WorkspaceId,
        crate::layout::ItemId,
        &mut Window,
        &mut Context<crate::pane::Pane>,
    ) -> Task<anyhow::Result<Box<dyn ItemHandle>>>,
    cleanup: fn(
        WorkspaceId,
        Vec<crate::layout::ItemId>,
        &mut Window,
        &mut App,
    ) -> Task<anyhow::Result<()>>,
    view_to_serializable_item: fn(AnyView) -> Box<dyn SerializableItemHandle>,
}

#[derive(Default)]
pub struct SerializableItemRegistry {
    descriptors_by_kind: std::collections::HashMap<Arc<str>, SerializableItemDescriptor>,
    descriptors_by_type: std::collections::HashMap<std::any::TypeId, SerializableItemDescriptor>,
}

impl gpui::Global for SerializableItemRegistry {}

impl SerializableItemRegistry {
    pub fn deserialize(
        item_kind: &str,
        model: Box<dyn ModelHandle>,
        workspace: WeakEntity<crate::workspace::Workspace>,
        workspace_id: WorkspaceId,
        item_id: crate::layout::ItemId,
        window: &mut Window,
        cx: &mut Context<crate::pane::Pane>,
    ) -> Task<anyhow::Result<Box<dyn ItemHandle>>> {
        let Some(descriptor) = Self::descriptor(item_kind, cx) else {
            return Task::ready(Err(anyhow::anyhow!(
                "cannot deserialize {}, descriptor not found",
                item_kind
            )));
        };

        (descriptor.deserialize)(model, workspace, workspace_id, item_id, window, cx)
    }

    pub fn cleanup(
        item_kind: &str,
        workspace_id: WorkspaceId,
        loaded_items: Vec<crate::layout::ItemId>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<()>> {
        let Some(descriptor) = Self::descriptor(item_kind, cx) else {
            return Task::ready(Err(anyhow::anyhow!(
                "cannot cleanup {}, descriptor not found",
                item_kind
            )));
        };

        (descriptor.cleanup)(workspace_id, loaded_items, window, cx)
    }

    pub fn view_to_serializable_item_handle(
        view: AnyView,
        cx: &App,
    ) -> Option<Box<dyn SerializableItemHandle>> {
        let this = cx.try_global::<Self>()?;
        let descriptor = this.descriptors_by_type.get(&view.entity_type())?;
        Some((descriptor.view_to_serializable_item)(view))
    }

    fn descriptor(item_kind: &str, cx: &App) -> Option<SerializableItemDescriptor> {
        let this = cx.try_global::<Self>()?;
        this.descriptors_by_kind.get(item_kind).copied()
    }
}

pub fn register_serializable_item<I: SerializableItem>(cx: &mut App) {
    let serialized_item_kind = I::serialized_item_kind();

    let registry = cx.default_global::<SerializableItemRegistry>();
    let descriptor = SerializableItemDescriptor {
        deserialize: |model, workspace, workspace_id, item_id, window, cx| {
            let task = I::deserialize(model, workspace, workspace_id, item_id, window, cx);
            cx.foreground_executor()
                .spawn(async { Ok(Box::new(task.await?) as Box<_>) })
        },
        cleanup: |workspace_id, loaded_items, window, cx| {
            I::cleanup(workspace_id, loaded_items, window, cx)
        },
        view_to_serializable_item: |view| Box::new(view.downcast::<I>().unwrap()),
    };
    registry
        .descriptors_by_kind
        .insert(Arc::from(serialized_item_kind), descriptor);
    registry
        .descriptors_by_type
        .insert(std::any::TypeId::of::<I>(), descriptor);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WorkspaceModel;
    use gpui::{IntoElement, TestAppContext, div};
    use std::{cell::Cell, path::Path, path::PathBuf, rc::Rc};
    use util::paths::PathStyle;

    struct ToyModel {
        root: PathBuf,
    }

    impl WorkspaceModel for ToyModel {
        fn roots(&self, _cx: &App) -> Vec<u64> {
            vec![1]
        }

        fn resolve_abs_path(&self, abs_path: &Path, _cx: &App) -> Option<WorkspacePath> {
            let relative = abs_path.strip_prefix(&self.root).ok()?;
            WorkspacePath::parse(1, &relative.to_string_lossy(), PathStyle::local()).ok()
        }
    }

    struct WindowHost;

    impl Render for WindowHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    struct ToyItem {
        focus_handle: FocusHandle,
        saved: Rc<Cell<bool>>,
    }

    impl ToyItem {
        fn new(saved: Rc<Cell<bool>>, cx: &mut Context<Self>) -> Self {
            Self {
                focus_handle: cx.focus_handle(),
                saved,
            }
        }
    }

    impl Focusable for ToyItem {
        fn focus_handle(&self, _cx: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl EventEmitter<ItemEvent> for ToyItem {}

    impl Render for ToyItem {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    impl Item for ToyItem {
        type Event = ItemEvent;

        fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
            "toy".into()
        }

        fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
            f(event.clone());
        }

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
            self.saved.set(true);
            Task::ready(Ok(()))
        }

        fn save_as(
            &mut self,
            model: Box<dyn ModelHandle>,
            path: WorkspacePath,
            window: &mut Window,
            cx: &mut Context<Self>,
        ) -> Task<anyhow::Result<()>> {
            let _ = (model, path, window, cx);
            Task::ready(Ok(()))
        }
    }

    #[derive(Default)]
    struct MiniPane {
        items: Vec<Box<dyn ItemHandle>>,
        active: usize,
    }

    impl MiniPane {
        fn add(&mut self, item: Box<dyn ItemHandle>) {
            self.items.push(item);
            self.active = self.items.len() - 1;
        }

        fn active(&self) -> &dyn ItemHandle {
            &*self.items[self.active]
        }

        fn tab_content_texts(&self, cx: &App) -> Vec<SharedString> {
            self.items
                .iter()
                .map(|item| item.tab_content_text(0, cx))
                .collect()
        }
    }

    #[gpui::test]
    async fn item_handles_work_through_erasure(cx: &mut TestAppContext) {
        let (host, window_cx) = cx.add_window_view(|_window, _cx| WindowHost);
        let saved = Rc::new(Cell::new(false));
        let item = window_cx.new({
            let saved = saved.clone();
            move |cx| ToyItem::new(saved, cx)
        });
        let model = window_cx.new(|_| ToyModel {
            root: PathBuf::from("/toy-root"),
        });

        let mut pane = MiniPane::default();
        pane.add(Box::new(item.clone()));
        let tab_texts = window_cx.update(|_window, cx| pane.tab_content_texts(cx));
        assert_eq!(tab_texts.len(), 1);
        assert_eq!(tab_texts[0], SharedString::from("toy"));

        let any = pane.active().to_any();
        assert_eq!(any.entity_id(), item.entity_id());
        assert!(any.downcast::<ToyItem>().is_ok());

        let weak = pane.active().downgrade_item();
        assert_eq!(weak.item_id(), item.entity_id());
        assert!(weak.upgrade_to_item_handle().is_some());

        let saved_task = host.update_in(window_cx, |_host, window, cx| {
            pane.active().save(
                Box::new(model.clone()),
                SaveOptions {
                    format: false,
                    force_format: false,
                    autosave: false,
                },
                window,
                cx,
            )
        });
        saved_task.await.unwrap();
        assert!(saved.get());

        let path = WorkspacePath::parse(1, "renamed.rs", PathStyle::local()).unwrap();
        let renamed_task = host.update_in(window_cx, |_host, window, cx| {
            pane.active()
                .save_as(Box::new(model.clone()), path.clone(), window, cx)
        });
        renamed_task.await.unwrap();
    }
}

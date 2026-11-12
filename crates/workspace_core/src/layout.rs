//! Layout-persistence data model, ported from
//! `crates/workspace/src/persistence.rs` + `persistence/model.rs`.
//!
//! This is the CORE half of the LayoutStore interface: the neutral data model
//! for session restore (pane-group tree, per-pane items, dock structure,
//! window bounds) plus the in-memory serialize/deserialize machinery. The
//! SQLite domain (`WorkspaceDb` migrations, `Bind`/`Column` rows) lives in the
//! separate `workspace-sqlite` crate so that this crate keeps zero database
//! dependencies.
//!
//! Generalizations from the original:
//! - `SerializedWorkspace::location` (`RemoteConnectionOptions`) and the
//!   `display` uuid are erased to `remote_connection_id: Option<i64>` /
//!   `display: Option<String>` pass-through columns; the assembly layer maps
//!   them to real locations.
//! - `bookmarks` / `breakpoints` / `user_toolchains` /
//!   `recent_navigation_history` are dropped from the layout row: they are
//!   project-side domains, not window-skeleton state.
//! - `SerializedPaneGroup::deserialize` no longer recurses through an
//!   `async_recursion` macro; the recursion is boxed directly, and item
//!   deserialization tasks are awaited sequentially — they still run
//!   concurrently because each is already spawned on the foreground executor
//!   by the item registry.
//! - `MultiWorkspaceState` / `SerializedProjectGroup` are not ported here:
//!   they key on `ProjectGroupKey`, which is workspace-project territory.

use anyhow::{Context as _, Result};
use gpui::{
    App, AsyncWindowContext, Axis, Bounds, Entity, SharedString, WeakEntity, Window, WindowBounds,
    point, px, size,
};
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use util::ResultExt as _;
use util::path_list::{PathList, SerializedPathList};

use crate::WorkspaceId;
use crate::dock::DockStructure;
use crate::item::{ItemHandle, SerializableItemRegistry};
use crate::pane::Pane;
use crate::pane_group::{Member, PaneAxis};
use crate::workspace::Workspace;

pub type GroupId = i64;
pub type PaneId = i64;
pub type ItemId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SerializedAxis(pub Axis);

impl SerializedAxis {
    pub fn as_str(&self) -> &'static str {
        match self.0 {
            Axis::Horizontal => "Horizontal",
            Axis::Vertical => "Vertical",
        }
    }

    pub fn from_str(text: &str) -> Option<Self> {
        match text {
            "Horizontal" => Some(Self(Axis::Horizontal)),
            "Vertical" => Some(Self(Axis::Vertical)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct SerializedWindowBounds(pub WindowBounds);

impl SerializedWindowBounds {
    /// The database form: a state tag plus rounded pixel corners. Mirrors the
    /// `Bind`/`Column` impls of the original `SerializedWindowBounds`.
    pub fn parts(&self) -> (&'static str, i32, i32, i32, i32) {
        let (state, bounds) = match self.0 {
            WindowBounds::Windowed(bounds) => ("Windowed", bounds),
            WindowBounds::Maximized(bounds) => ("Maximized", bounds),
            WindowBounds::Fullscreen(bounds) => ("FullScreen", bounds),
        };
        (
            state,
            f32::from(bounds.origin.x) as i32,
            f32::from(bounds.origin.y) as i32,
            f32::from(bounds.size.width) as i32,
            f32::from(bounds.size.height) as i32,
        )
    }

    pub fn from_parts(state: &str, x: i32, y: i32, width: i32, height: i32) -> Result<Self> {
        let bounds = Bounds {
            origin: point(px(x as f32), px(y as f32)),
            size: size(px(width as f32), px(height as f32)),
        };
        Ok(Self(match state {
            "Windowed" | "Fixed" => WindowBounds::Windowed(bounds),
            "Maximized" => WindowBounds::Maximized(bounds),
            "FullScreen" => WindowBounds::Fullscreen(bounds),
            _ => anyhow::bail!("Window State did not have a valid string"),
        }))
    }
}

/// JSON form used for key-value persistence of default window bounds, ported
/// verbatim from `persistence.rs`.
#[derive(Serialize, Deserialize)]
pub enum WindowBoundsJson {
    Windowed {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    Maximized {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    Fullscreen {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
}

impl From<WindowBounds> for WindowBoundsJson {
    fn from(b: WindowBounds) -> Self {
        match b {
            WindowBounds::Windowed(bounds) => {
                let origin = bounds.origin;
                let size = bounds.size;
                WindowBoundsJson::Windowed {
                    x: f32::from(origin.x).round() as i32,
                    y: f32::from(origin.y).round() as i32,
                    width: f32::from(size.width).round() as i32,
                    height: f32::from(size.height).round() as i32,
                }
            }
            WindowBounds::Maximized(bounds) => {
                let origin = bounds.origin;
                let size = bounds.size;
                WindowBoundsJson::Maximized {
                    x: f32::from(origin.x).round() as i32,
                    y: f32::from(origin.y).round() as i32,
                    width: f32::from(size.width).round() as i32,
                    height: f32::from(size.height).round() as i32,
                }
            }
            WindowBounds::Fullscreen(bounds) => {
                let origin = bounds.origin;
                let size = bounds.size;
                WindowBoundsJson::Fullscreen {
                    x: f32::from(origin.x).round() as i32,
                    y: f32::from(origin.y).round() as i32,
                    width: f32::from(size.width).round() as i32,
                    height: f32::from(size.height).round() as i32,
                }
            }
        }
    }
}

impl From<WindowBoundsJson> for WindowBounds {
    fn from(n: WindowBoundsJson) -> Self {
        match n {
            WindowBoundsJson::Windowed {
                x,
                y,
                width,
                height,
            } => WindowBounds::Windowed(Bounds {
                origin: point(px(x as f32), px(y as f32)),
                size: size(px(width as f32), px(height as f32)),
            }),
            WindowBoundsJson::Maximized {
                x,
                y,
                width,
                height,
            } => WindowBounds::Maximized(Bounds {
                origin: point(px(x as f32), px(y as f32)),
                size: size(px(width as f32), px(height as f32)),
            }),
            WindowBoundsJson::Fullscreen {
                x,
                y,
                width,
                height,
            } => WindowBounds::Fullscreen(Bounds {
                origin: point(px(x as f32), px(y as f32)),
                size: size(px(width as f32), px(height as f32)),
            }),
        }
    }
}

/// One item row: the registry kind string plus activation/preview flags. The
/// per-kind payload is owned by `SerializableItem` implementations in the
/// assembly layer (the original wrote those to item-specific tables).
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct SerializedItem {
    pub kind: Arc<str>,
    pub item_id: ItemId,
    pub active: bool,
    pub preview: bool,
}

impl SerializedItem {
    pub fn new(kind: impl AsRef<str>, item_id: ItemId, active: bool, preview: bool) -> Self {
        Self {
            kind: Arc::from(kind.as_ref()),
            item_id,
            active,
            preview,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Default, Clone)]
pub struct SerializedPane {
    pub active: bool,
    pub children: Vec<SerializedItem>,
    pub pinned_count: usize,
}

impl SerializedPane {
    pub fn new(children: Vec<SerializedItem>, active: bool, pinned_count: usize) -> Self {
        SerializedPane {
            children,
            active,
            pinned_count,
        }
    }

    /// Ported from `model.rs`. The original took `&Entity<Project>` for every
    /// item deserialization; core instead clones the workspace's erased model
    /// handle for each registered item. Item tasks are awaited in order; they
    /// still overlap because the registry spawns each on the foreground
    /// executor.
    pub async fn deserialize_to(
        &self,
        pane: &WeakEntity<Pane>,
        workspace: &WeakEntity<Workspace>,
        workspace_id: WorkspaceId,
        cx: &mut AsyncWindowContext,
    ) -> Result<Vec<Option<Box<dyn ItemHandle>>>> {
        let mut item_tasks = Vec::new();
        let mut active_item_index = None;
        let mut preview_item_index = None;
        for (index, item) in self.children.iter().enumerate() {
            let model = workspace
                .update(cx, |workspace, _cx| workspace.model())
                .context("workspace is gone")?
                .context("workspace has no model")?;
            let workspace = workspace.clone();
            let kind = SharedString::from(&*item.kind);
            item_tasks.push(pane.update_in(cx, |_, window, cx| {
                SerializableItemRegistry::deserialize(
                    kind.as_str(),
                    model,
                    workspace,
                    workspace_id,
                    item.item_id,
                    window,
                    cx,
                )
            })?);
            if item.active {
                active_item_index = Some(index);
            }
            if item.preview {
                preview_item_index = Some(index);
            }
        }

        let mut items = Vec::new();
        for item_task in item_tasks {
            let Some(item_handle) = item_task.await.log_err() else {
                items.push(None);
                continue;
            };
            let clone = item_handle.boxed_clone();
            pane.update_in(cx, |pane, window, cx| {
                pane.add_item(clone, true, true, None, window, cx);
            })?;
            items.push(Some(item_handle));
        }

        if let Some(active_item) =
            active_item_index.and_then(|index| Some(items.get(index)?.as_ref()?.boxed_clone()))
        {
            pane.update_in(cx, |pane, window, cx| {
                if let Some(index) = pane.index_for_item(active_item.as_ref()) {
                    pane.activate_item(index, false, false, window, cx);
                }
            })?;
        }

        if let Some(preview_item) =
            preview_item_index.and_then(|index| Some(items.get(index)?.as_ref()?.boxed_clone()))
        {
            pane.update(cx, |pane, _cx| {
                pane.set_preview_item_id(Some(preview_item.item_id()));
            })?;
        }

        // `items` keeps a `None` for every item that failed to deserialize, and those
        // were never added to the pane. Counting them would leave the pinned count
        // pointing past the pinned tabs and pin unpinned ones in their place.
        let pinned_count = items
            .iter()
            .take(self.pinned_count)
            .filter(|item| item.is_some())
            .count();
        pane.update(cx, |pane, _| {
            pane.set_pinned_count(pinned_count);
        })?;

        anyhow::Ok(items)
    }
}

type RestoreResult = Option<(
    Member,
    Option<Entity<Pane>>,
    Vec<Option<Box<dyn ItemHandle>>>,
)>;

#[derive(Debug, PartialEq, Clone)]
pub enum SerializedPaneGroup {
    Group {
        axis: SerializedAxis,
        flexes: Option<Vec<f32>>,
        children: Vec<SerializedPaneGroup>,
    },
    Pane(SerializedPane),
}

impl SerializedPaneGroup {
    /// Ported from the original `deserialize`, with the `Entity<Project>`
    /// parameter removed (the pane restore re-reads the workspace's model).
    /// The recursion is hand-boxed instead of using `async_recursion`.
    pub fn deserialize<'a>(
        self,
        workspace: WeakEntity<Workspace>,
        workspace_id: WorkspaceId,
        cx: &'a mut AsyncWindowContext,
    ) -> Pin<Box<dyn Future<Output = RestoreResult> + 'a>> {
        Box::pin(async move {
            match self {
                SerializedPaneGroup::Group {
                    axis,
                    children,
                    flexes,
                } => {
                    let mut current_active_pane = None;
                    let mut members = Vec::new();
                    let mut items = Vec::new();
                    for child in children {
                        if let Some((new_member, active_pane, new_items)) =
                            child.deserialize(workspace.clone(), workspace_id, cx).await
                        {
                            members.push(new_member);
                            items.extend(new_items);
                            current_active_pane = current_active_pane.or(active_pane);
                        }
                    }

                    if members.is_empty() {
                        return None;
                    }

                    if members.len() == 1 {
                        return Some((members.remove(0), current_active_pane, items));
                    }

                    Some((
                        Member::Axis(PaneAxis::load(axis.0, members, flexes)),
                        current_active_pane,
                        items,
                    ))
                }
                SerializedPaneGroup::Pane(serialized_pane) => {
                    let pane = workspace
                        .update_in(cx, |workspace, window, cx| {
                            workspace.add_pane(window, cx).downgrade()
                        })
                        .log_err()?;
                    let active = serialized_pane.active;
                    let new_items = serialized_pane
                        .deserialize_to(&pane, &workspace, workspace_id, cx)
                        .await
                        .context("Could not deserialize pane")
                        .log_err()?;

                    if pane
                        .read_with(cx, |pane, _| pane.items_len() != 0)
                        .log_err()?
                    {
                        let pane = pane.upgrade()?;
                        Some((
                            Member::Pane(pane.clone()),
                            active.then_some(pane),
                            new_items,
                        ))
                    } else {
                        let pane = pane.upgrade()?;
                        workspace
                            .update_in(cx, |workspace, window, cx| {
                                workspace.force_remove_pane(&pane, &None, window, cx)
                            })
                            .log_err()?;
                        None
                    }
                }
            }
        })
    }
}

/// Full session state of one workspace window. Mirrors the original
/// `SerializedWorkspace` with project-side fields removed (see module doc).
#[derive(Debug, PartialEq, Clone)]
pub struct SerializedWorkspace {
    pub id: WorkspaceId,
    pub paths: PathList,
    pub identity_paths: Option<PathList>,
    /// Opaque location key: the assembly layer maps it to its remote
    /// connection (or local) when restoring.
    pub remote_connection_id: Option<i64>,
    pub center_group: SerializedPaneGroup,
    pub window_bounds: Option<SerializedWindowBounds>,
    pub centered_layout: bool,
    /// Opaque display identifier (the original stored a UUID).
    pub display: Option<String>,
    pub docks: DockStructure,
    pub session_id: Option<String>,
    pub window_id: Option<u64>,
}

impl SerializedWorkspace {
    pub fn serialized_paths(&self) -> SerializedPathList {
        self.paths.serialize()
    }

    pub fn restore_paths(serialized: &SerializedPathList) -> PathList {
        PathList::deserialize(serialized)
    }
}

/// Ported from `workspace::serialize_pane_handle`: snapshots one pane's item
/// list, shrinking the pinned region past items that are not restorable.
pub fn serialize_pane_handle(
    pane_handle: &Entity<Pane>,
    window: &Window,
    cx: &App,
) -> SerializedPane {
    let (items, active, pinned_count) = {
        let pane = pane_handle.read(cx);
        let active_item_id = pane.active_item().map(|item| item.item_id());
        // Pinned tabs are the leading tabs of a pane, so the pinned count has to
        // shrink along with every pinned item that is dropped here. Otherwise a
        // tab that was not pinned would take the dropped item's slot and come
        // back pinned on the next restore.
        let pinned_region = 0..pane.pinned_count();
        let mut pinned_count = pane.pinned_count();
        let items = pane
            .items()
            .enumerate()
            .filter_map(|(index, handle)| {
                let Some(handle) = handle.to_serializable_item_handle(cx) else {
                    if pinned_region.contains(&index) {
                        pinned_count -= 1;
                    }
                    return None;
                };

                Some(SerializedItem {
                    kind: Arc::from(handle.serialized_item_kind()),
                    item_id: handle.item_id().as_u64(),
                    active: Some(handle.item_id()) == active_item_id,
                    preview: pane.is_active_preview_item(handle.item_id()),
                })
            })
            .collect::<Vec<_>>();
        (items, pane.has_focus(window, cx), pinned_count)
    };

    SerializedPane::new(items, active, pinned_count)
}

/// Ported from the `build_serialized_pane_group` closure inside the original
/// `serialize_workspace_internal`.
pub fn serialize_pane_group(pane_group: &Member, window: &Window, cx: &App) -> SerializedPaneGroup {
    match pane_group {
        Member::Axis(axis_group) => SerializedPaneGroup::Group {
            axis: SerializedAxis(axis_group.axis),
            children: axis_group
                .members
                .iter()
                .map(|member| serialize_pane_group(member, window, cx))
                .collect::<Vec<_>>(),
            flexes: Some(axis_group.flexes.lock().clone()),
        },
        Member::Pane(pane_handle) => {
            SerializedPaneGroup::Pane(serialize_pane_handle(pane_handle, window, cx))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::{Item, ItemEvent, SerializableItem, register_serializable_item};
    use crate::settings::PaneConfig;
    use crate::{ModelHandle, WorkspaceModel};
    use gpui::{
        Context, EventEmitter, FocusHandle, Focusable, Render, SharedString, Task, TestAppContext,
        VisualTestContext, div, prelude::*,
    };
    use std::path::Path;

    struct ToyModel;

    impl WorkspaceModel for ToyModel {
        fn roots(&self, _cx: &App) -> Vec<u64> {
            vec![1]
        }

        fn resolve_abs_path(&self, _abs_path: &Path, _cx: &App) -> Option<crate::WorkspacePath> {
            None
        }
    }

    /// A serializable item: the registry round-trips it by kind string and
    /// `deserialize` rebuilds it carrying the persisted item id in its label.
    struct RestorableItem {
        focus_handle: FocusHandle,
        label: SharedString,
    }

    impl RestorableItem {
        fn new(label: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
            Self {
                focus_handle: cx.focus_handle(),
                label: label.into(),
            }
        }

        fn text(&self) -> SharedString {
            self.label.clone()
        }
    }

    impl Focusable for RestorableItem {
        fn focus_handle(&self, _cx: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl EventEmitter<ItemEvent> for RestorableItem {}

    impl Render for RestorableItem {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().child(self.text())
        }
    }

    impl Item for RestorableItem {
        type Event = ItemEvent;

        fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
            self.label.clone()
        }

        fn to_item_events(_event: &Self::Event, _f: &mut dyn FnMut(ItemEvent)) {}

        fn save(
            &mut self,
            _model: Box<dyn ModelHandle>,
            _options: crate::item::SaveOptions,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> Task<Result<()>> {
            Task::ready(Ok(()))
        }

        fn save_as(
            &mut self,
            _model: Box<dyn ModelHandle>,
            _path: crate::WorkspacePath,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> Task<Result<()>> {
            Task::ready(Ok(()))
        }
    }

    impl SerializableItem for RestorableItem {
        fn serialized_item_kind() -> &'static str {
            "RestorableItem"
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
            Task::ready(Ok(
                cx.new(|cx| RestorableItem::new(format!("item {item_id}"), cx))
            ))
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

    fn build_workspace(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        // The pane tab strip renders through ui's EditorTabs (the ely port,
        // gpui-kit themed) beside
        // gpui-component's chrome; both libraries' theme globals are read at
        // draw time, and headless windows need them first.
        cx.update(gpui_kit::component::theme::init);
        cx.update(ely_core::init_for_tests);
        cx.add_window_view(|window, cx| {
            let model: Box<dyn ModelHandle> = Box::new(cx.new(|_| ToyModel));
            Workspace::new(Some(model), PaneConfig::default(), window, cx)
        })
    }

    #[gpui::test]
    async fn serialize_captures_pane_tree_items_and_flags(cx: &mut TestAppContext) {
        // Only registered kinds survive serialization, so the capture test
        // needs the same registry entry the restore test uses.
        cx.update(|cx| register_serializable_item::<RestorableItem>(cx));
        let (workspace, window_cx) = build_workspace(cx);

        let (pane_a, pane_b) = workspace.update_in(window_cx, |workspace, window, cx| {
            let pane_a = workspace.active_pane().clone();
            let pane_b = workspace.split_pane(
                pane_a.clone(),
                crate::split::SplitDirection::Right,
                window,
                cx,
            );
            (pane_a, pane_b)
        });

        let id_a1 = pane_a.update_in(window_cx, |pane, window, cx| {
            let first = cx.new(|cx| RestorableItem::new("first", cx));
            let second = cx.new(|cx| RestorableItem::new("second", cx));
            let second_id = second.entity_id();
            pane.add_item(Box::new(first), true, true, None, window, cx);
            pane.add_item(Box::new(second), true, true, None, window, cx);
            second_id
        });
        pane_a.update_in(window_cx, |pane, _window, _cx| {
            pane.set_preview_item_id(Some(id_a1));
        });
        pane_b.update_in(window_cx, |pane, window, cx| {
            let item = cx.new(|cx| RestorableItem::new("third", cx));
            pane.add_item(Box::new(item), true, true, None, window, cx);
        });

        let serialized = window_cx.update(|window, cx| {
            serialize_pane_group(&workspace.read(cx).center().root, window, cx)
        });

        let SerializedPaneGroup::Group {
            axis,
            flexes,
            children,
        } = &serialized
        else {
            panic!("split should serialize as a group");
        };
        assert_eq!(*axis, SerializedAxis(gpui::Axis::Horizontal));
        assert!(flexes.is_some());
        assert_eq!(children.len(), 2);

        let SerializedPaneGroup::Pane(first) = &children[0] else {
            panic!("expected a pane")
        };
        assert_eq!(first.children.len(), 2);
        assert_eq!(&*first.children[0].kind, "RestorableItem");
        assert!(!first.children[0].active);
        assert!(first.children[1].active);
        assert!(first.children[1].preview);

        let SerializedPaneGroup::Pane(second) = &children[1] else {
            panic!("expected a pane")
        };
        assert_eq!(second.children.len(), 1);
        assert!(second.children[0].active);
    }

    #[gpui::test]
    async fn registry_round_trips_items_into_a_restored_pane(cx: &mut TestAppContext) {
        cx.update(|cx| register_serializable_item::<RestorableItem>(cx));

        let (workspace, window_cx) = build_workspace(cx);

        let serialized_pane = workspace.update_in(window_cx, |workspace, window, cx| {
            let pane = workspace.active_pane().clone();
            for label in ["alpha", "beta"] {
                let item = cx.new(|cx| RestorableItem::new(label, cx));
                pane.update(cx, |pane, pane_cx| {
                    pane.add_item(Box::new(item), true, true, None, window, pane_cx)
                });
            }
            pane.update(cx, |pane, cx| {
                pane.activate_item(1, true, true, window, cx);
                let preview_id = pane.items().nth(1).unwrap().item_id();
                pane.set_preview_item_id(Some(preview_id));
                pane.set_pinned_count(1);
            });
            serialize_pane_handle(&pane, window, cx)
        });
        assert_eq!(serialized_pane.children.len(), 2);

        // Restore into a fresh pane of the same workspace: the item entities
        // are rebuilt through the registry by persisted item id.
        let expected_labels: Vec<SharedString> = serialized_pane
            .children
            .iter()
            .map(|item| format!("item {}", item.item_id).into())
            .collect();

        let (restored_pane, task) = workspace.update_in(window_cx, |workspace, window, cx| {
            let pane = workspace.add_pane(window, cx);
            let weak_pane = pane.downgrade();
            let workspace_weak = cx.entity().downgrade();
            let serialized = SerializedPane::new(
                serialized_pane.children.clone(),
                true,
                serialized_pane.pinned_count,
            );
            let task = window.spawn(cx, async move |cx| {
                serialized
                    .deserialize_to(&weak_pane, &workspace_weak, WorkspaceId(1), cx)
                    .await
            });
            (pane, task)
        });
        let restored = task.await.unwrap();
        assert_eq!(restored.len(), 2);

        window_cx.update(|_window, cx| {
            let pane = restored_pane.read(cx);
            let labels: Vec<SharedString> = pane
                .items()
                .map(|item| item.tab_content_text(0, cx))
                .collect();
            assert_eq!(labels, expected_labels);
            assert_eq!(pane.pinned_count(), 1);
            // A restored item is a fresh entity, so the persisted id only
            // survives as the payload handed to `deserialize`. Activation and
            // preview are therefore asserted positionally.
            let restored_ids: Vec<_> = pane.items().map(|item| item.item_id()).collect();
            assert_eq!(pane.active_item().unwrap().item_id(), restored_ids[1]);
            assert!(pane.is_active_preview_item(restored_ids[1]));
        });
    }
}

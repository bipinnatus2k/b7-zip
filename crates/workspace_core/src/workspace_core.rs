//! Window workspace skeleton, decoupled from Zed application services.
//!
//! Allowed dependencies are intentionally narrow: gpui, collections, util,
//! theme, and ui (a pure component kit). Anything project-, collaboration-,
//! remote-, or settings-store-related must enter through the traits in this
//! crate so other applications can substitute their own implementations.

pub mod dock;
pub mod focus_follows_mouse;
pub mod item;
pub mod layout;
pub mod leader;
pub mod modal_layer;
pub mod nav_history;
pub mod notifications;
pub mod pane;
pub mod pane_group;
pub mod panel;
pub mod path;
pub mod search;
pub mod settings;
pub mod split;
pub mod toast_layer;
pub mod window_title;
pub mod workspace;
pub mod status_bar;
pub mod toolbar;

use gpui::{AnyEntity, App, Entity, EntityId};
pub use path::{RootId, WorkspacePath};
use std::path::{Path, PathBuf};
use util::paths::PathStyle;

/// Identity of a file-system entry inside a [`WorkspaceModel`], replacing the
/// project crate's `ProjectEntryId` in pane/item deduplication.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModelEntryId(pub u64);

/// Named after `workspace::WorkspaceId`; the LayoutStore interface will take
/// over its persistence meaning. Core only needs it to thread through
/// `Item::clone_on_split`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkspaceId(pub i64);

/// A file-system-backed root of a [`WorkspaceModel`].
///
/// Mirrors what `Project` calls a worktree, without depending on the project
/// crate so that any entity managing roots can plug into panes and items.
pub trait ModelRoot {
    fn root_id(&self) -> u64;

    fn root_path(&self) -> &Path;
}

/// The project-like capability surface that panes, docks, and items need from
/// whatever owns the document model.
///
/// Implemented by an application's project entity via the blanket
/// [`ModelHandle`] impl, keeping the concrete type out of every signature.
pub trait WorkspaceModel: 'static {
    fn roots(&self, cx: &App) -> Vec<u64>;

    /// Map an absolute path onto the model's namespace, if a root contains it.
    fn resolve_abs_path(&self, abs_path: &Path, cx: &App) -> Option<WorkspacePath>;

    /// Resolve the model-relative path of an entry, as seen from a given root.
    fn path_for_entry(&self, _entry: ModelEntryId, _cx: &App) -> Option<WorkspacePath> {
        None
    }

    /// The path separator style the model's filesystem uses, used when
    /// formatting paths for user-facing messages.
    fn path_style(&self) -> PathStyle {
        PathStyle::local()
    }

    /// Absolute on-disk path for a model-relative path, if reachable.
    fn absolute_path(&self, _path: &WorkspacePath, _cx: &App) -> Option<PathBuf> {
        None
    }
}

/// Type-erased handle over an [`Entity<T: WorkspaceModel>`], following the same
/// erasure pattern the workspace uses for items (`Box<dyn ItemHandle>`).
///
/// Object-unsafe members are kept to the ones needed for identity and cloning;
/// capabilities are accessed by downcasting through [`ModelHandle::to_any_entity`].
pub trait ModelHandle: 'static + Send {
    fn model_id(&self) -> EntityId;

    fn to_any_entity(&self) -> AnyEntity;

    fn clone_boxed(&self) -> Box<dyn ModelHandle>;

    fn resolve_abs_path(&self, abs_path: &Path, cx: &mut App) -> Option<WorkspacePath>;

    fn path_for_entry(&self, entry: ModelEntryId, cx: &mut App) -> Option<WorkspacePath>;

    fn absolute_path(&self, path: &WorkspacePath, cx: &mut App) -> Option<PathBuf>;

    fn path_style(&self, cx: &mut App) -> PathStyle;
}

impl<T> ModelHandle for Entity<T>
where
    T: WorkspaceModel,
{
    fn model_id(&self) -> EntityId {
        self.entity_id()
    }

    fn to_any_entity(&self) -> AnyEntity {
        self.clone().into()
    }

    fn clone_boxed(&self) -> Box<dyn ModelHandle> {
        Box::new(self.clone())
    }

    fn resolve_abs_path(&self, abs_path: &Path, cx: &mut App) -> Option<WorkspacePath> {
        self.update(cx, |model, cx| model.resolve_abs_path(abs_path, cx))
    }

    fn path_for_entry(&self, entry: ModelEntryId, cx: &mut App) -> Option<WorkspacePath> {
        self.update(cx, |model, cx| model.path_for_entry(entry, cx))
    }

    fn absolute_path(&self, path: &WorkspacePath, cx: &mut App) -> Option<PathBuf> {
        self.update(cx, |model, cx| model.absolute_path(path, cx))
    }

    fn path_style(&self, cx: &mut App) -> PathStyle {
        self.read(cx).path_style()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, TestAppContext};
    use std::path::PathBuf;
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

    #[gpui::test]
    fn erased_model_handle_resolves_paths(cx: &mut TestAppContext) {
        let model = cx.new(|_| ToyModel {
            root: PathBuf::from("/toy-root"),
        });
        let boxed: Box<dyn ModelHandle> = Box::new(model.clone());

        assert_eq!(boxed.model_id(), model.entity_id());
        let resolved =
            cx.update(|cx| boxed.resolve_abs_path(std::path::Path::new("/toy-root/a/b.rs"), cx));
        let resolved = resolved.expect("path under root should resolve");
        assert_eq!(resolved.root_id, crate::path::RootId(1));
        assert!(resolved.path.to_string().ends_with("a/b.rs"));

        let clone = boxed.clone_boxed();
        assert_eq!(clone.to_any_entity().entity_id(), model.entity_id());
    }
}

//! A project-neutral [`WorkspaceModel`] backed by a plain list of root paths.
//!
//! Core keeps `Project` out of the skeleton and asks its model only for root
//! membership and absolute/root-relative path mapping (see
//! [`workspace_core::WorkspaceModel`]). This crate supplies a concrete,
//! filesystem- and VCS-free implementation of that contract: roots are known
//! absolute directories, and paths are resolved purely by prefix matching. Real
//! Zed wires `project::Project` in its place; applications without a project
//! crate — and the core example — can use this directly.

use std::path::{Path, PathBuf};

use gpui::App;
use util::paths::PathStyle;
use workspace_core::{ModelEntryId, ModelRoot, WorkspaceModel, WorkspacePath};

/// One attached root: an id plus the absolute directory it names.
#[derive(Debug, Clone)]
pub struct SimpleRoot {
    id: u64,
    abs_path: PathBuf,
}

impl ModelRoot for SimpleRoot {
    fn root_id(&self) -> u64 {
        self.id
    }

    fn root_path(&self) -> &Path {
        &self.abs_path
    }
}

/// A [`WorkspaceModel`] whose namespace is a set of absolute root directories.
#[derive(Debug, Clone)]
pub struct SimpleProjectModel {
    roots: Vec<SimpleRoot>,
    next_root_id: u64,
    path_style: PathStyle,
}

impl Default for SimpleProjectModel {
    fn default() -> Self {
        Self::new()
    }
}

impl SimpleProjectModel {
    pub fn new() -> Self {
        Self {
            roots: Vec::new(),
            next_root_id: 1,
            path_style: PathStyle::local(),
        }
    }

    /// Overrides the separator style used when parsing root-relative strings.
    pub fn with_path_style(mut self, path_style: PathStyle) -> Self {
        self.path_style = path_style;
        self
    }

    /// Attaches a root and returns its freshly allocated id.
    pub fn add_root(&mut self, abs_path: impl Into<PathBuf>) -> u64 {
        let id = self.next_root_id;
        self.next_root_id += 1;
        self.roots.push(SimpleRoot {
            id,
            abs_path: abs_path.into(),
        });
        id
    }

    pub fn root(&self, id: u64) -> Option<&SimpleRoot> {
        self.roots.iter().find(|root| root.id == id)
    }

    /// The root that contains `abs_path`, preferring the longest (most specific)
    /// match so nested roots resolve to their innermost owner.
    fn root_for_abs(&self, abs_path: &Path) -> Option<&SimpleRoot> {
        self.roots
            .iter()
            .filter(|root| abs_path.starts_with(&root.abs_path))
            .max_by_key(|root| root.abs_path.as_os_str().len())
    }
}

impl WorkspaceModel for SimpleProjectModel {
    fn roots(&self, _cx: &App) -> Vec<u64> {
        self.roots.iter().map(|root| root.id).collect()
    }

    fn resolve_abs_path(&self, abs_path: &Path, _cx: &App) -> Option<WorkspacePath> {
        let root = self.root_for_abs(abs_path)?;
        let relative = abs_path.strip_prefix(&root.abs_path).ok()?;
        // Normalize to '/' so `WorkspacePath::parse` sees the same layout on
        // every host; the separator style is the model's, not the OS's.
        let relative_string = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        WorkspacePath::parse(root.id, &relative_string, self.path_style).ok()
    }

    fn path_for_entry(&self, _entry: ModelEntryId, _cx: &App) -> Option<WorkspacePath> {
        // This model has no entry table; callers address paths directly.
        None
    }

    fn path_style(&self) -> PathStyle {
        self.path_style
    }

    fn absolute_path(&self, path: &WorkspacePath, _cx: &App) -> Option<PathBuf> {
        let root = self.root(path.root_id.0)?;
        Some(path.to_abs_path(&root.abs_path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use workspace_core::RootId;

    #[gpui::test]
    fn resolves_and_reconstructs_root_relative_paths(cx: &mut TestAppContext) {
        let mut model = SimpleProjectModel::new().with_path_style(PathStyle::Unix);
        let root = model.add_root("/home/user/project");
        assert_eq!(cx.update(|cx| model.roots(cx)), vec![root]);

        let resolved = cx.update(|cx| {
            model
                .resolve_abs_path(Path::new("/home/user/project/src/main.rs"), cx)
                .expect("a path under a root resolves")
        });
        assert_eq!(resolved.root_id, RootId(root));
        assert_eq!(
            resolved,
            WorkspacePath::parse(root, "src/main.rs", PathStyle::Unix).unwrap()
        );

        let absolute = cx
            .update(|cx| model.absolute_path(&resolved, cx))
            .expect("the resolved path maps back to disk");
        assert_eq!(absolute, PathBuf::from("/home/user/project/src/main.rs"));
    }

    #[gpui::test]
    fn paths_outside_every_root_and_nested_roots_resolve_correctly(cx: &mut TestAppContext) {
        let mut model = SimpleProjectModel::new().with_path_style(PathStyle::Unix);
        let outer = model.add_root("/work");
        let inner = model.add_root("/work/nested");

        // Nothing matches a path that shares a prefix string but not a component.
        assert!(
            cx.update(|cx| model.resolve_abs_path(Path::new("/workspace/a.rs"), cx))
                .is_none()
        );
        // Nested roots claim the most specific containing directory.
        let nested = cx
            .update(|cx| model.resolve_abs_path(Path::new("/work/nested/a.rs"), cx))
            .expect("the inner root wins");
        assert_eq!(nested.root_id, RootId(inner));
        let elsewhere = cx
            .update(|cx| model.resolve_abs_path(Path::new("/work/b.rs"), cx))
            .expect("the outer root still resolves");
        assert_eq!(elsewhere.root_id, RootId(outer));
    }
}

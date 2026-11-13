//! The document's working tree as a plain-value snapshot: the read seam for
//! surfaces that mirror the whole archive (the file-tree sidebar). The
//! session is crate-private, so cross-crate views get the tree through here
//! rather than reaching into it — one method answers "what does the archive
//! look like right now, and what is pending in it", with the overlay's
//! revision as the callers' refresh key so they cache instead of re-walking
//! every repaint.
//!
//! The snapshot mirrors the working tree, like the file table does: deleted
//! entries have left it (they live on in the change list), added/renamed
//! folders appear with nothing under them, empty folders always show.

use vfs::{DirtyState, NodeId, Overlay};

use crate::ArchiveDocument;

/// One node of the working tree: the facts a read-only mirror needs. Record
/// value across the seam (D10 exemption, like `ChangeEntry`).
pub struct ArchiveTreeNode {
    /// Full path inside the archive, forward slashes.
    pub path: String,
    pub name: String,
    pub is_directory: bool,
    pub dirty: Option<DirtyState>,
    /// This node or any descendant is dirty; computed once at snapshot time.
    pub changed: bool,
    pub children: Vec<ArchiveTreeNode>,
}

impl ArchiveTreeNode {
    /// Whether this node or anything under it is dirty (the folder's
    /// change dot). Precomputed during the snapshot walk.
    pub fn has_changes(&self) -> bool {
        self.changed
    }
}

/// The whole working tree at one moment, top level first, each level
/// ordered like the file table (directories first, natural names) so the
/// two surfaces read the same archive the same way. Seam type (D10): the
/// fields are private; readers expose the revision and the top-level rows.
pub struct ArchiveTreeSnapshot {
    /// The overlay's revision when this was built; mirrors key their caches
    /// and fold state on it.
    revision: u64,
    entries: Vec<ArchiveTreeNode>,
}

impl ArchiveTreeSnapshot {
    /// The overlay's revision when the snapshot was taken.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The top-level nodes (directories first, natural names).
    pub fn entries(&self) -> &[ArchiveTreeNode] {
        &self.entries
    }
}

/// Walks the working tree once under the caller's already-held session lock.
pub(crate) fn snapshot(overlay: &Overlay) -> ArchiveTreeSnapshot {
    let tree = overlay.working();
    let mut entries: Vec<ArchiveTreeNode> = tree
        .root_children()
        .iter()
        .filter_map(|&id| node(overlay, id))
        .collect();
    order_like_the_table(&mut entries);
    ArchiveTreeSnapshot {
        revision: overlay.revision(),
        entries,
    }
}

/// Directories first, then files, each in natural order — the file table's
/// own comparator, so tree and table agree (shared by every level).
fn order_like_the_table(children: &mut [ArchiveTreeNode]) {
    children.sort_by(|a, b| {
        b.is_directory
            .cmp(&a.is_directory)
            .then_with(|| explorer::model::natural_cmp(&a.name, &b.name))
    });
}

/// One subtree. Recursive on the same borrow; depth is bounded by the
/// archive's own nesting.
fn node(overlay: &Overlay, id: NodeId) -> Option<ArchiveTreeNode> {
    let tree = overlay.working();
    let vfs_node = tree.node(id)?;
    let path = tree.path_of(id).unwrap_or_else(|| vfs_node.name.clone());
    let children = if vfs_node.is_directory {
        let mut children: Vec<ArchiveTreeNode> = tree
            .children(id)
            .unwrap_or(&[])
            .iter()
            .filter_map(|&child| node(overlay, child))
            .collect();
        order_like_the_table(&mut children);
        children
    } else {
        Vec::new()
    };
    let dirty = overlay.dirty_state(id);
    let changed = dirty.is_some() || children.iter().any(|child| child.changed);
    Some(ArchiveTreeNode {
        path,
        name: vfs_node.name.clone(),
        is_directory: vfs_node.is_directory,
        dirty,
        changed,
        children,
    })
}

impl ArchiveDocument {
    /// The working tree snapshot. `None` while the document is opening/failed,
    /// or while a background session operation holds the lock — the caller
    /// keeps its previous snapshot and retries on the next document event.
    pub fn tree_snapshot(&self) -> Option<std::sync::Arc<ArchiveTreeSnapshot>> {
        let session = self.session()?;
        let session = session.try_lock().ok()?;
        Some(std::sync::Arc::new(snapshot(session.overlay())))
    }

    /// O(1) identity of the tree's current contents: the document snapshot's
    /// revision, no session lock. Mirrors compute their expensive rebuild only
    /// when this moves, then walk again via
    /// [`ArchiveDocument::tree_snapshot`].
    pub fn tree_revision(&self) -> Option<u64> {
        self.session().map(|_| self.session_snapshot.revision)
    }
}

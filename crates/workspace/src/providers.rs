//! Diff-panel content providers backed by open sessions. The panel owns the
//! presentation; these types decide where the bytes of one entry come from.

use std::sync::{Arc, Mutex};

use session::ArchiveSession;

use crate::panels::diff_panel::{DiffContentProvider, Side};

/// Serves diff-panel content out of two open sessions: the Base side is the
/// source workspace, the Working side the comparison target. Both sides read
/// from their archive (falling back from working to base for unmodified
/// entries), so this also works for entries the target never extracted.
pub(crate) struct CrossWorkspaceProvider {
    pub(crate) source: Arc<Mutex<ArchiveSession>>,
    pub(crate) target: Arc<Mutex<ArchiveSession>>,
    pub(crate) engine: Arc<dyn bit7z_rs::ArchiveEngine>,
}

impl DiffContentProvider for CrossWorkspaceProvider {
    fn content(&self, path: &str, side: Side) -> Option<Vec<u8>> {
        let session = match side {
            Side::Base => &self.source,
            Side::Working => &self.target,
        };
        let (archive_path, index, password) = {
            let session = session.lock().expect("session lock poisoned");
            let overlay = session.overlay();
            let node_id = overlay
                .working()
                .resolve_path(path)
                .or_else(|| overlay.base().resolve_path(path))?;
            let index = overlay
                .working()
                .node(node_id)
                .and_then(|n| n.archive_index())
                .or_else(|| overlay.base().node(node_id).and_then(|n| n.archive_index()))?;
            (
                session.archive_path().to_path_buf(),
                index,
                session.password().cloned(),
            )
        };
        self.engine
            .extract_to_buffer(&archive_path, index, password.as_ref())
            .ok()
    }
}

/// Serves diff-panel content requests out of one session: the base side is
/// extracted from the archive on demand, the working side is read from the
/// session's work directory (falling back to base content for entries that
/// were never extracted, which by definition are unchanged).
pub(crate) struct SessionDiffProvider {
    session: Arc<Mutex<ArchiveSession>>,
    engine: Arc<dyn bit7z_rs::ArchiveEngine>,
}

impl SessionDiffProvider {
    pub(crate) fn new(
        session: Arc<Mutex<ArchiveSession>>,
        engine: Arc<dyn bit7z_rs::ArchiveEngine>,
    ) -> Self {
        Self { session, engine }
    }

    /// The archive index of `path` in the base tree, if it is a file there.
    fn base_index(&self, path: &str) -> Option<u32> {
        let session = self.session.lock().expect("session lock poisoned");
        let id = session.overlay().base().resolve_path(path)?;
        session.overlay().base().node(id)?.archive_index()
    }
}

impl DiffContentProvider for SessionDiffProvider {
    fn content(&self, path: &str, side: Side) -> Option<Vec<u8>> {
        match side {
            Side::Base => {
                let index = self.base_index(path)?;
                let (archive_path, password) = {
                    let session = self.session.lock().expect("session lock poisoned");
                    (
                        session.archive_path().to_path_buf(),
                        session.password().cloned(),
                    )
                };
                self.engine
                    .extract_to_buffer(&archive_path, index, password.as_ref())
                    .ok()
            }
            Side::Working => {
                // Extracted-but-unedited entries have no work-dir file; their
                // content is identical to base by definition.
                let (work_dir, password) = {
                    let session = self.session.lock().expect("session lock poisoned");
                    (
                        session.work_dir().to_path_buf(),
                        session.password().cloned(),
                    )
                };
                let fs_path = work_dir.join(temp::sanitize_relative(std::path::Path::new(path)));
                if let Ok(bytes) = std::fs::read(&fs_path) {
                    return Some(bytes);
                }
                let index = self.base_index(path)?;
                let archive_path = self
                    .session
                    .lock()
                    .expect("session lock poisoned")
                    .archive_path()
                    .to_path_buf();
                self.engine
                    .extract_to_buffer(&archive_path, index, password.as_ref())
                    .ok()
            }
        }
    }
}

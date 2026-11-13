//! Archive editing sessions: the full "open -> extract to temp -> edit ->
//! save back" workflow wiring.
//!
//! A session owns:
//!
//! * the opened archive's entry tree ([`Overlay`] over an archive VFS tree),
//! * a working directory under the temp root where entries are lazily
//!   extracted for editing,
//! * a [`fs::FsTree`] mirroring that working directory, kept in sync by a
//!   [`fs_watcher::FsWatcher`],
//! * the dirty tracking that turns user edits into a commit-ready
//!   [`vfs::Changeset`].

use archive_vfs as archive_vfs_crate;
use bit7z_rs::{ArchiveEngine, ArchiveError, NameDecoding, NameEncoding};
use fs::FsTree;
use fs_watcher::{FsEvent, FsEventAction, FsWatcher, WatchConfig};
use password::Password;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use vfs::{Changeset, DirtyState, NodeId, Overlay};

/// One row of the staging (changes) view: a dirty node with its path and
/// whether it takes part in the next commit.
/// One row of the change list: a dirty node with its archive-relative
/// path and how it changed.
#[derive(Debug, Clone)]
pub struct ChangeEntry {
    pub id: NodeId,
    /// Archive-relative path (forward slashes). For deleted nodes the base
    /// path, for everything else the working path.
    pub path: String,
    pub state: DirtyState,
}

/// A copied external file waiting to be applied to a session's working tree.
/// Produce it with [`stage_ingest`] outside the session lock, then apply it
/// with [`ArchiveSession::ingest_staged`] under a short lock.
#[derive(Debug)]
pub struct StagedIngest {
    target: PathBuf,
}

impl StagedIngest {
    pub fn target(&self) -> &Path {
        &self.target
    }
}

/// Copies `src` into `work_dir/rel_path` without touching the session state.
/// Parent directories are created here so the apply step is state-only.
pub fn stage_ingest(work_dir: &Path, src: &Path, rel_path: &str) -> Result<StagedIngest, String> {
    let target = work_dir.join(temp::sanitize_relative(Path::new(rel_path)));
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::copy(src, &target).map_err(|error| error.to_string())?;
    Ok(StagedIngest { target })
}

/// Reads a file from a session working directory without the session lock.
/// `rel_path` is archive-relative (forward slashes); the usual zip-slip
/// sanitizing applies.
pub fn read_work_file(work_dir: &Path, rel_path: &str) -> std::io::Result<Vec<u8>> {
    std::fs::read(work_dir.join(temp::sanitize_relative(Path::new(rel_path))))
}

/// Creates the working-directory folder for `rel_path` without touching the
/// session state; the apply step records the event under the session lock
/// (G10: no filesystem work while a UI thread holds the session lock).
pub fn stage_create_folder(work_dir: &Path, rel_path: &str) -> Result<PathBuf, String> {
    let target = work_dir.join(temp::sanitize_relative(Path::new(rel_path)));
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::create_dir(&target).map_err(|e| e.to_string())?;
    Ok(target)
}

/// Deletes the working-directory copy of `rel_path` without touching the
/// session state. `Ok(removed)` — a materialized entry was removed from
/// disk; `Ok(false)` — nothing materialized (the overlay alone handles it).
pub fn stage_delete_entry(work_dir: &Path, rel_path: &str) -> std::io::Result<bool> {
    let target = work_dir.join(temp::sanitize_relative(Path::new(rel_path)));
    if target.is_dir() {
        std::fs::remove_dir_all(&target)?;
        Ok(true)
    } else if target.is_file() {
        std::fs::remove_file(&target)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Moves the materialized working-directory copy of `from_rel` to `to_rel`
/// without touching the session state. A missing source is not an error:
/// entries are extracted lazily.
pub fn stage_rename_work_dir_entry(
    work_dir: &Path,
    from_rel: &str,
    to_rel: &str,
) -> std::io::Result<()> {
    let from = work_dir.join(temp::sanitize_relative(Path::new(from_rel)));
    let to = work_dir.join(temp::sanitize_relative(Path::new(to_rel)));
    if !from.exists() {
        return Ok(());
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(&from, &to)
}

/// A live archive editing session.
pub struct ArchiveSession {
    id: u64,
    archive_path: PathBuf,
    engine: Arc<dyn ArchiveEngine>,
    overlay: Overlay,
    fs_tree: FsTree,
    watcher: Option<FsWatcher>,
    work_dir: PathBuf,
    password: Option<Password>,
    /// The name decoding fixed for this session's lifetime (`Default` or
    /// `CodePage`); every re-list/extract uses it.
    name_encoding: NameEncoding,
    /// How the open listing's names were resolved (None for blank sessions).
    name_decoding: Option<NameDecoding>,
    /// Set when a commit rewrote the archive but the follow-up re-list
    /// failed: pending ops may address stale `archive_index` values, so the
    /// next commit must refresh indices before touching the archive again.
    stale_indices: bool,
}

impl ArchiveSession {
    /// Open an archive and build the base overlay from its entries.
    pub fn open(
        id: u64,
        engine: Arc<dyn ArchiveEngine>,
        archive_path: &Path,
        password: Option<&Password>,
        encoding: NameEncoding,
    ) -> Result<Self, SessionError> {
        let listing = engine.list(archive_path, password, encoding)?;
        let name_decoding = listing.decoding;
        let name_encoding = name_decoding.map(|decoding| decoding.applied).unwrap_or(encoding);
        let entries = listing.entries;
        let tree = archive_vfs_crate::build_tree(&entries);
        let overlay = Overlay::new(tree);

        let work_dir = fresh_session_dir(id);
        std::fs::create_dir_all(&work_dir)?;

        let fs_tree = FsTree::scan(&work_dir)?;
        let watcher = FsWatcher::watch(work_dir.clone(), WatchConfig::default()).ok();

        Ok(Self {
            id,
            archive_path: archive_path.to_path_buf(),
            engine,
            overlay,
            fs_tree,
            watcher,
            work_dir,
            password: password.cloned(),
            name_encoding,
            name_decoding,
            stale_indices: false,
        })
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// Creates a session without a backing archive: an empty base tree and a
    /// fresh working directory. This is the editing model behind the "new
    /// archive · workspace mode" document — entries are ingested from disk,
    /// rearranged, and written out on export.
    pub fn open_blank(id: u64, engine: Arc<dyn ArchiveEngine>) -> Result<Self, SessionError> {
        let overlay = Overlay::new(vfs::Tree::empty());

        let work_dir = fresh_session_dir(id);
        std::fs::create_dir_all(&work_dir)?;

        let fs_tree = FsTree::scan(&work_dir)?;
        let watcher = FsWatcher::watch(work_dir.clone(), WatchConfig::default()).ok();

        Ok(Self {
            id,
            archive_path: PathBuf::new(),
            engine,
            overlay,
            fs_tree,
            watcher,
            work_dir,
            password: None,
            name_encoding: NameEncoding::Default,
            name_decoding: None,
            stale_indices: false,
        })
    }

    /// Whether this session is backed by an archive file. Blank
    /// (workspace-mode) sessions have none until they are exported.
    pub fn has_archive(&self) -> bool {
        !self.archive_path.as_os_str().is_empty()
    }

    pub fn archive_path(&self) -> &Path {
        &self.archive_path
    }

    pub fn overlay(&self) -> &Overlay {
        &self.overlay
    }

    pub fn overlay_mut(&mut self) -> &mut Overlay {
        &mut self.overlay
    }

    /// The temp working directory for this session.
    pub fn work_dir(&self) -> &Path {
        &self.work_dir
    }

    /// The session password, if one was supplied at open time.
    pub fn password(&self) -> Option<&Password> {
        self.password.as_ref()
    }

    /// The filename decoding fixed for this session (never `Auto`).
    pub fn name_encoding(&self) -> NameEncoding {
        self.name_encoding
    }

    /// How the open listing's entry names were decoded, when known.
    pub fn name_decoding(&self) -> Option<&NameDecoding> {
        self.name_decoding.as_ref()
    }

    /// Sets (or clears) the password used for extraction and writes. Used
    /// when a content-encrypted archive was opened without one and the user
    /// supplies it afterwards.
    pub fn set_password(&mut self, password: Option<Password>) {
        self.password = password;
    }

    /// The archive-level comment (formats that carry one, e.g. ZIP), read
    /// straight from the archive file. Needs a header password when the
    /// archive's header is encrypted, hence re-read after one is supplied.
    pub fn comment(&self) -> Result<Option<String>, SessionError> {
        self.engine
            .archive_comment(&self.archive_path, self.password.as_ref())
            .map_err(SessionError::Archive)
    }

    /// Lazily extract the entry at `archive_index` into the working
    /// directory (mirroring its archive-relative path). Returns the
    /// extracted file path.
    pub fn extract_to_workdir(&mut self, archive_index: u32) -> Result<PathBuf, SessionError> {
        let entry = self
            .overlay
            .base()
            .nodes()
            .values()
            .find(|n| n.archive_index() == Some(archive_index))
            .ok_or_else(|| SessionError::EntryNotFound(archive_index))?;
        let path = self
            .overlay
            .base()
            .path_of(entry.id)
            .unwrap_or_else(|| entry.name.clone());
        // Mirror the archive-relative path inside the working directory,
        // sanitized so it cannot escape it.
        let target = self
            .work_dir
            .join(temp::sanitize_relative(Path::new(&path)));

        // Extract straight to disk instead of buffering the whole entry in
        // memory. bit7z's SafeOutPathBuilder also guards against path
        // traversal while writing under `work_dir`.
        self.engine.extract(
            &self.archive_path,
            &[archive_index],
            &self.work_dir,
            self.password.as_ref(),
            &bit7z_rs::ExtractOptions {
                overwrite: bit7z_rs::OverwriteMode::Overwrite,
                name_encoding: self.name_encoding,
                ..Default::default()
            },
        )?;
        // Register the new file in the fs tree so later Modify events can
        // find it (the watcher only sees changes *after* this point).
        let event = FsEvent {
            kind: fs_watcher::FsEventAction::Create,
            path: target.clone(),
        };
        let _ = self.fs_tree.apply_event(&event);
        self.overlay.sync_from(self.fs_tree.tree());
        Ok(target)
    }

    /// Drain pending watcher events into the fs tree, then sync the overlay.
    pub fn poll_events(&mut self) {
        let mut events = Vec::new();
        if let Some(watcher) = &self.watcher {
            while let Ok(event) = watcher.try_recv() {
                events.push(event);
            }
        }
        for event in events {
            self.apply_event(&event);
        }
    }

    /// Apply a single event (used by tests and headless drivers).
    pub fn apply_event(&mut self, event: &FsEvent) {
        let new_rel = event
            .path
            .strip_prefix(&self.work_dir)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"));
        let from_rel = match &event.kind {
            FsEventAction::Rename { from } => from
                .strip_prefix(&self.work_dir)
                .ok()
                .map(|p| p.to_string_lossy().replace('\\', "/")),
            _ => None,
        };

        if self.fs_tree.apply_event(event).is_ok() {
            // Explicit filesystem removals must be reflected as overlay
            // deletions; `sync_from` alone only adds/modifies.
            if matches!(event.kind, FsEventAction::Remove)
                && let Some(path) = new_rel.as_deref()
            {
                self.overlay.remove_path(path);
            }
            if matches!(event.kind, FsEventAction::Rename { .. })
                && let (Some(from), Some(to)) = (from_rel.as_deref(), new_rel.as_deref())
            {
                let _ = self.overlay.rename_path(from, to);
            }
            self.overlay.sync_from(self.fs_tree.tree());
        }
    }

    /// The current commit-ready changeset (diff of dirty nodes vs base).
    pub fn changeset(&self) -> Changeset {
        self.overlay.changeset()
    }

    /// Whether the session has unsaved changes.
    pub fn has_changes(&self) -> bool {
        self.overlay.has_changes()
    }

    /// Commit the current changeset back to the archive (synchronous).
    pub fn commit(&mut self) -> Result<(), SessionError> {
        let Some((changeset, ops)) = self.prepare_commit()? else {
            return Ok(());
        };
        if let Err(err) = self
            .engine
            .update(
                &self.archive_path,
                &ops,
                self.password.as_ref(),
                self.name_encoding,
            )
        {
            // A failed rewrite may still have altered the archive; refuse to
            // trust pending op indices until a re-list succeeds.
            self.stale_indices = true;
            return Err(SessionError::Archive(err));
        }
        self.complete_commit(&changeset)
    }

    /// Prepares a commit without touching the engine: refreshes stale
    /// indices and maps the current changeset to engine ops. `None` means
    /// nothing to commit — the empty fold runs here so unwritable dirty
    /// entries cannot clog the session forever.
    pub fn prepare_commit(
        &mut self,
    ) -> Result<Option<(Changeset, Vec<bit7z_rs::EngineOp>)>, SessionError> {
        self.retry_index_refresh_if_stale()?;
        let changeset = self.overlay.changeset();
        if changeset.is_empty() {
            self.overlay.on_commit_success();
            return Ok(None);
        }
        let ops = task::changeset_to_ops(&changeset);
        Ok(Some((changeset, ops)))
    }

    /// Marks the entry indices stale after a rewrite whose outcome is not
    /// foldable (a failed or cancelled job may still have altered the
    /// archive); the next commit refreshes before mapping ops.
    pub fn mark_indices_stale(&mut self) {
        self.stale_indices = true;
    }

    /// Folds a successfully committed changeset (partial fold: entries the
    /// user added during the job's flight stay dirty) and re-lists to
    /// refresh entry indices.
    pub fn complete_commit(&mut self, committed: &Changeset) -> Result<(), SessionError> {
        self.apply_committed(committed);
        self.refresh_archive_indices()
    }

    /// Folds a committed changeset without touching the engine. Callers that
    /// need fresh indices run the re-list outside the session lock and then
    /// feed it to [`ArchiveSession::reindex_from_entries`].
    pub fn apply_committed(&mut self, committed: &Changeset) {
        self.overlay.apply_committed(committed);
    }

    /// Applies an engine listing produced outside the session lock. A failed
    /// re-list marks the indices stale so the next commit retries.
    pub fn reindex_from_entries(&mut self, entries: &[bit7z_rs::ArchiveEntry]) {
        let index_of: HashMap<String, u32> = entries
            .iter()
            .map(|entry| {
                (
                    entry.path.trim_end_matches('/').replace('\\', "/"),
                    entry.index,
                )
            })
            .collect();
        self.overlay
            .reindex_base(|path| index_of.get(path).copied());
        self.stale_indices = false;
    }

    /// Whether the next commit must re-list before mapping engine ops.
    pub fn needs_index_refresh(&self) -> bool {
        self.stale_indices
    }

    /// Re-list the (rewritten) archive and stamp every base node with its
    /// current entry index. A rewrite renumbers the surviving entries, so a
    /// later commit's Delete/Modify/Rename ops would otherwise address the
    /// wrong item.
    fn refresh_archive_indices(&mut self) -> Result<(), SessionError> {
        let entries = match self
            .engine
            .list(&self.archive_path, self.password.as_ref(), self.name_encoding)
        {
            Ok(listing) => listing.entries,
            Err(err) => {
                self.stale_indices = true;
                return Err(SessionError::IndexRefreshFailed(err));
            }
        };
        self.reindex_from_entries(&entries);
        Ok(())
    }

    /// Retry a deferred index refresh (set after a commit whose re-list
    /// failed) so no later commit runs with stale indices.
    fn retry_index_refresh_if_stale(&mut self) -> Result<(), SessionError> {
        if self.stale_indices {
            self.refresh_archive_indices()?;
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Staging: Git-style partial commits over the dirty set.
    // ------------------------------------------------------------------

    /// The change list rows, sorted by path: every dirty entry takes part
    /// in the next commit (the change-list model has no staging split).
    pub fn changes(&self) -> Vec<ChangeEntry> {
        let mut rows: Vec<ChangeEntry> = self
            .overlay
            .dirty()
            .iter()
            .map(|(id, state)| ChangeEntry {
                id: *id,
                path: self
                    .overlay
                    .working()
                    .path_of(*id)
                    .or_else(|| self.overlay.base().path_of(*id))
                    .unwrap_or_default(),
                state: *state,
            })
            .collect();
        rows.sort_by(|a, b| a.path.cmp(&b.path));
        rows
    }

    /// Reverts one change list entry: the overlay goes back to base and the
    /// work directory is restored to match — added files are deleted,
    /// modified and deleted entries are re-extracted from the archive, and
    /// renamed entries move back under their base path.
    pub fn discard_change(&mut self, id: NodeId) -> Result<(), SessionError> {
        let Some(state) = self.overlay.dirty_state(id) else {
            return Ok(());
        };
        let working_path = self.overlay.working().path_of(id);
        let index = self
            .overlay
            .base()
            .node(id)
            .and_then(|node| node.archive_index());
        if !self.overlay.discard_one(id) {
            return Ok(());
        }
        match state {
            DirtyState::Added | DirtyState::Renamed => {
                // Remove the working copy under its pre-revert path. The
                // entry may be a directory (a renamed folder, an added
                // folder): the whole copy is disposable — discard restores
                // base — so a directory goes through `remove_dir_all`;
                // `remove_file` would fail on it and the next watcher rescan
                // would resurrect the stale paths as local additions.
                if let Some(path) = working_path {
                    let fs_path = self
                        .work_dir
                        .join(temp::sanitize_relative(Path::new(&path)));
                    let removed = if fs_path.is_dir() {
                        std::fs::remove_dir_all(&fs_path)
                    } else {
                        std::fs::remove_file(&fs_path)
                    };
                    if removed.is_ok() {
                        // Drop the subtree from the fs mirror right away —
                        // directly on the fs tree, not through `apply_event`,
                        // whose overlay side must not run here (the overlay
                        // was already reverted). A later sync_from would
                        // otherwise resurrect the removed paths as phantom
                        // additions until the watcher's own Remove events
                        // drain.
                        let _ = self.fs_tree.apply_event(&FsEvent {
                            kind: fs_watcher::FsEventAction::Remove,
                            path: fs_path,
                        });
                    }
                }
            }
            DirtyState::Modified | DirtyState::Deleted => {}
        }
        // Restore the base content of anything that has an archive entry:
        // the reverted node itself plus, for a folder, every descendant
        // file — extracting a folder index only creates the empty directory
        // (bit7z extracts each listed index without recursing).
        if let Some(index) = index {
            let _ = self.extract_to_workdir(index);
        }
        let mut file_indices = Vec::new();
        collect_base_file_indices(self.overlay.base(), id, &mut file_indices);
        for file_index in file_indices {
            let _ = self.extract_to_workdir(file_index);
        }
        Ok(())
    }

    /// Copies an external file into the working directory at `rel_path`
    /// (forward slashes, archive-relative) and syncs it into the overlay as
    /// an unstaged addition/modification. Shared by the Add toolbar flow and
    /// external file drops.
    ///
    /// This convenience keeps the copy under the caller's lock; hot paths
    /// should use [`stage_ingest`] outside the lock and
    /// [`ArchiveSession::ingest_staged`] inside it.
    pub fn ingest_file(&mut self, src: &Path, rel_path: &str) -> Result<PathBuf, String> {
        let staged = stage_ingest(&self.work_dir, src, rel_path)?;
        self.ingest_staged(staged)
    }

    /// Applies a file already copied into the working directory to the
    /// session overlay. The target must live under this session's work dir.
    pub fn ingest_staged(&mut self, staged: StagedIngest) -> Result<PathBuf, String> {
        self.apply_event(&FsEvent {
            kind: FsEventAction::Create,
            path: staged.target.clone(),
        });
        Ok(staged.target)
    }

    /// The export manifest (workspace mode): every file under the working
    /// directory as `(absolute fs path, archive-relative path)` pairs,
    /// sorted by archive path. Folders take part only through the files
    /// they contain (bit7z writes explicit files), so an empty workspace
    /// answers an empty manifest.
    pub fn export_manifest(&self) -> Vec<task::AddItem> {
        let mut items: Vec<task::AddItem> = self
            .overlay
            .working()
            .nodes()
            .iter()
            .filter(|(_, node)| !node.is_directory)
            .filter_map(|(id, _)| self.overlay.working().path_of(*id).map(|path| (path, *id)))
            .map(|(path, _)| task::AddItem {
                fs_path: self
                    .work_dir
                    .join(temp::sanitize_relative(Path::new(&path))),
                archive_path: path,
            })
            .collect();
        items.sort_by(|a, b| a.archive_path.cmp(&b.archive_path));
        items
    }

    /// Reads an uncommitted entry's working-directory copy (the preview
    /// surface for added-but-not-yet-committed files, the counterpart of
    /// `ingest_file`'s sanitize rules).
    pub fn read_uncommitted(&self, rel_path: &str) -> std::io::Result<Vec<u8>> {
        read_work_file(&self.work_dir, rel_path)
    }

    /// Creates an empty folder inside the work dir (F7 flow): the directory
    /// node enters the working tree marked dirty, lands in the change list,
    /// and is written into the archive on the next commit. Fails when the
    /// target already exists on disk. The filesystem work runs on the
    /// caller's thread without the session lock (G10) — callers holding the
    /// session lock call the two-step [`Self::stage_folder`]/
    /// [`Self::apply_folder`] form instead.
    pub fn create_folder(&mut self, rel_path: &str) -> Result<PathBuf, String> {
        let target = stage_create_folder(&self.work_dir, rel_path)?;
        self.apply_folder(&target);
        Ok(target)
    }

    /// Creates the folder on disk without touching session state (the lock
    /// is released for the fs half of the operation).
    pub fn stage_folder(&self, rel_path: &str) -> Result<PathBuf, String> {
        stage_create_folder(&self.work_dir, rel_path)
    }

    /// Records a staged folder creation in the tree and overlay (state
    /// only; the caller re-acquires the lock afterwards).
    pub fn apply_folder(&mut self, target: &Path) {
        self.apply_event(&FsEvent {
            kind: FsEventAction::Create,
            path: target.to_path_buf(),
        });
    }

    /// Deletes one entry by archive-relative path (the changeset path): a
    /// materialized work-dir copy goes through the watcher channel so the
    /// fs tree and the overlay agree; an un-materialized one (entries
    /// extract lazily) is removed from the overlay directly — nothing on
    /// disk to clean. Returns whether something changed. The filesystem
    /// work runs on the caller's thread without the session lock (G10) —
    /// callers holding the session lock call the two-step
    /// [`Self::stage_delete`] / [`Self::apply_delete`] form instead.
    pub fn delete_entry(&mut self, path: &str) -> bool {
        let removed = match stage_delete_entry(&self.work_dir, path) {
            Ok(removed) => removed,
            Err(_) => false,
        };
        self.apply_delete(path, removed)
    }

    /// Deletes the working-directory copy on disk without touching session
    /// state (the lock is released for the fs half of the operation).
    /// `Ok(removed)` — a materialized entry was removed from disk.
    pub fn stage_delete(&self, rel_path: &str) -> std::io::Result<bool> {
        stage_delete_entry(&self.work_dir, rel_path)
    }

    /// Records a staged deletion in the tree and overlay (state only).
    /// `materialized` — the disk copy actually went away (the watcher
    /// channel cannot see it, so the event is applied here); `false` —
    /// nothing materialized, only the overlay entry is removed.
    pub fn apply_delete(&mut self, rel_path: &str, materialized: bool) -> bool {
        if materialized {
            let target = self
                .work_dir
                .join(temp::sanitize_relative(Path::new(rel_path)));
            self.apply_event(&FsEvent {
                kind: FsEventAction::Remove,
                path: target,
            });
            return true;
        }
        // Un-materialized: the watcher channel cannot see it; mark the
        // overlay directly.
        self.overlay.remove_path(rel_path)
    }

    /// Renames one entry: the overlay marks it dirty, and the materialized
    /// work-dir copy (if any) moves with it — the move must happen before a
    /// watcher rescan, which would otherwise resurrect the old path as a
    /// local addition. The filesystem work runs on the caller's thread
    /// without the session lock (G10) — callers holding the session lock
    /// call the two-step [`Self::stage_rename`] / [`Self::apply_rename`]
    /// form instead.
    pub fn rename_entry(&mut self, from: &str, to: &str) -> Result<(), String> {
        stage_rename_work_dir_entry(&self.work_dir, from, to).map_err(|e| e.to_string())?;
        self.apply_rename(from, to)
    }

    /// Moves the materialized working-directory copy on disk without
    /// touching session state (the lock is released for the fs half).
    pub fn stage_rename(&self, from_rel: &str, to_rel: &str) -> std::io::Result<()> {
        stage_rename_work_dir_entry(&self.work_dir, from_rel, to_rel)
    }

    /// Records a staged rename in the tree and overlay (state only; the
    /// disk move already happened in the stage step, so the watcher event
    /// the move produced is not needed here).
    pub fn apply_rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        let target = self.work_dir.join(temp::sanitize_relative(Path::new(to)));
        let origin = self.work_dir.join(temp::sanitize_relative(Path::new(from)));
        self.apply_event(&FsEvent {
            kind: FsEventAction::Rename { from: origin },
            path: target,
        });
        Ok(())
    }

    /// Discard pending edits (revert overlay to base).
    pub fn discard(&mut self) {
        self.overlay.discard_pending();
    }

    /// Move a materialized work-dir entry (file or subtree) after an
    /// archive-side rename, so the next rescan does not resurrect the old
    /// paths as new local files. Both paths are archive-relative and are
    /// zip-slip sanitized before they touch the work dir. Entries are
    /// extracted lazily, so a missing source is not an error.
    pub fn rename_work_dir_entry(&mut self, from_rel: &str, to_rel: &str) -> std::io::Result<()> {
        let from = self
            .work_dir
            .join(temp::sanitize_relative(Path::new(from_rel)));
        let to = self
            .work_dir
            .join(temp::sanitize_relative(Path::new(to_rel)));
        if !from.exists() {
            return Ok(());
        }
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(&from, &to)
    }

    /// Re-list the archive and rebuild the overlay from scratch. Used by the
    /// manager after operations that modify the archive in place (delete,
    /// rename, ...) so the view reflects the new contents.
    pub fn reload(&mut self) -> Result<(), SessionError> {
        let entries = self
            .engine
            .list(&self.archive_path, self.password.as_ref(), self.name_encoding)?
            .entries;
        let tree = archive_vfs_crate::build_tree(&entries);
        self.overlay = Overlay::new(tree);
        // The overlay was replaced wholesale: bump its revision so caches
        // keyed on it (the sidebar tree, for one) rebuild even though the
        // fresh overlay's counter starts at zero again.
        self.overlay.invalidate();
        self.stale_indices = false;
        self.fs_tree = FsTree::scan(&self.work_dir)?;
        // Re-apply local files from the working directory onto the fresh
        // archive tree so unsaved edits survive a reload as dirty nodes.
        self.overlay.sync_from(self.fs_tree.tree());
        Ok(())
    }
}

/// The session's working directory: a sweep of the predictable stale
/// directory runs first (previous run/instance leakage must never leak into
/// the new overlay); when the sweep cannot take (a held file, a Defender
/// scan stands on it), the directory falls back to the perturbed id and the
/// stale original is left for the next successful sweep.
fn fresh_session_dir(id: u64) -> PathBuf {
    let work_dir = temp::session_dir(id);
    if std::fs::remove_dir_all(&work_dir).is_ok() {
        return work_dir;
    }
    let fallback = temp::session_dir(id.wrapping_add(0x5f3759df));
    let _ = std::fs::remove_dir_all(&fallback);
    fallback
}

impl Drop for ArchiveSession {
    fn drop(&mut self) {
        // Stop watching before deleting the watched directory.
        self.watcher.take();
        let _ = std::fs::remove_dir_all(&self.work_dir);
    }
}

/// Collects the archive indices of every file under `id` in `tree` (the
/// node itself excluded). Used by `discard_change` to restore a reverted
/// folder's contents: extracting a folder's own index only recreates the
/// empty directory.
fn collect_base_file_indices(tree: &vfs::Tree, id: NodeId, out: &mut Vec<u32>) {
    let Some(children) = tree.children(id) else {
        return;
    };
    for child in children.iter().copied().collect::<Vec<_>>() {
        let Some(node) = tree.node(child) else {
            continue;
        };
        if node.is_directory {
            collect_base_file_indices(tree, child, out);
        } else if let Some(index) = node.archive_index() {
            out.push(index);
        }
    }
}

/// Errors produced by sessions.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Archive(#[from] ArchiveError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("entry not found: {0}")]
    EntryNotFound(u32),
    #[error("session already exists: {0}")]
    SessionExists(u64),
    #[error("commit applied, but the archive could not be re-listed to refresh entry indices: {0}")]
    IndexRefreshFailed(#[source] ArchiveError),
}

//! One workspace tab: an archive (or an empty home tab) bound to a single
//! [`ArchiveSession`]. Edits land in the session's working overlay; only an
//! explicit commit writes them back into the archive.
//!
//! This module owns the document's state and lifecycle plus its rendering;
//! [`commands`] holds the user-facing operations, [`dialogs`] the form
//! dialogs, and [`jobs`] the task-pipeline glue.

pub(crate) mod commands;
pub(crate) mod dialogs;
pub(crate) mod jobs;

use crate::globals;
use crate::record::WorkspaceEditRecord;
use crate::session_lock;
use explorer::explorer::{ArchiveExplorer, ExplorerCommand, ExplorerEvent};
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext, Context, Div, Entity, EventEmitter,
    FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Task, UniformListScrollHandle, WeakEntity,
    Window, div, hsla, px, uniform_list,
};
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::breadcrumb::{Breadcrumb, BreadcrumbItem};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::{BasePanel, Panel};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Icon, IconName, Selectable as _, Sizable, WindowExt,
};
use session::{ArchiveSession, ChangeEntry, next_archive_id};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vfs::DirtyState;

/// How often the session's watcher queue is drained into the overlay.
const WATCH_POLL_INTERVAL: Duration = Duration::from_millis(700);

/// Height of the staging (changes) strip under the file table.
const CHANGES_STRIP_HEIGHT: f32 = 190.0;

/// Cheap digest of the overlay's change state: the overlay's structural
/// revision (bumped on every observable mutation — including renames and
/// wholesale reloads, which the dirty map alone cannot see), the working-tree
/// size, and an order-independent fold over the dirty map
/// (HashMap iteration order must not move the digest). The sidebar tree cache
/// rebuilds only when this changes instead of on every watch tick.
fn overlay_fingerprint(session: &ArchiveSession) -> u64 {
    use std::hash::{Hash, Hasher};
    let overlay = session.overlay();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    overlay.revision().hash(&mut hasher);
    overlay.working().len().hash(&mut hasher);
    let mut folded: u64 = 0;
    for (&id, &state) in overlay.dirty() {
        let mut entry = std::collections::hash_map::DefaultHasher::new();
        id.hash(&mut entry);
        (state as u8).hash(&mut entry);
        folded = folded.wrapping_add(entry.finish());
    }
    folded.hash(&mut hasher);
    hasher.finish()
}

pub struct ArchiveWorkspace {
    focus_handle: FocusHandle,
    explorer: Entity<ArchiveExplorer>,
    session: Option<Arc<Mutex<ArchiveSession>>>,
    #[allow(dead_code)]
    archive_path: Option<PathBuf>,
    title: SharedString,
    dirty: bool,
    status: Option<SharedString>,
    /// A failed open: the tab stays closable and shows a retry button.
    failed: bool,
    /// Whether the bound session is file-backed (vs. a blank workspace-mode
    /// document). Fixed at bind time, so the render path reads this cached
    /// flag instead of blocking on the session mutex — a running commit
    /// holds that mutex for its whole duration.
    has_archive: bool,
    /// Whether exporting the workspace keeps symbolic links as-is (the
    /// workspace-mode document records the choice; export filters reparse
    /// points when it is off).
    keep_symlinks: bool,
    /// A content-encrypted archive opened without a password: extraction
    /// needs one before it can proceed.
    needs_password: bool,
    /// Inline password input (rendered under the toolbar while
    /// `needs_password`). Panel-internal UI instead of a dialog: dialogs
    /// brought focus and close handling problems this panel cannot have.
    password_entry: Option<Entity<InputState>>,
    /// What to (re)open when the user supplies a password.
    pending_open: Option<PendingOpen>,
    /// Whether the staging strip is pinned open even when the tree is clean.
    changes_open: bool,
    changes_scroll: UniformListScrollHandle,
    /// Last staging snapshot. The session mutex is held for the whole
    /// duration of a commit (background thread), so the per-frame read path
    /// must not block on it; while the lock is busy the strip renders this
    /// cache and refreshes on the next poll tick after the commit lands.
    changes_cache: Vec<ChangeEntry>,
    /// Digest of the overlay change state, published for the sidebar: the
    /// Files panel fetches directory levels lazily (see `dir_children`) and
    /// rebuilds its materialized subtree when this digest moves.
    tree_fingerprint: u64,
    /// The archive-level comment (ZIP etc.), fetched in the background after
    /// open / password supply / commit; `None` when there is none (yet).
    comment: Option<String>,
    /// The hosting window, for prompts and dialogs raised from events that
    /// carry no window. Filled by the host right after creation.
    window: Option<AnyWindowHandle>,
    _subscriptions: Vec<gpui::Subscription>,
    _watch: Option<Task<()>>,
}

/// An archive waiting to be (re)opened once a password is available.
struct PendingOpen {
    path: PathBuf,
    password: Option<password::Password>,
}

/// One directory level of the sidebar tree, fetched lazily from the working
/// tree. `path` is the archive-internal path ("" is the synthetic root).
#[derive(Clone, PartialEq)]
pub(crate) struct TreeRow {
    pub(crate) path: String,
    pub(crate) name: String,
    /// Whether the directory itself has subdirectories — drives the
    /// disclosure marker before its children are ever fetched.
    pub(crate) has_subdirs: bool,
}

/// Outcome of a lazy [`ArchiveWorkspace::dir_children`] query.
pub(crate) enum DirChildren {
    /// The directory's subdirectories, possibly none.
    Found(Vec<TreeRow>),
    /// The directory no longer exists in the working tree.
    Missing,
    /// The session mutex is busy (a commit is running); retry later.
    Busy,
}

/// What the dock "Files" sidebar panel mirrors from the active archive:
/// header data plus the overlay digest. The directory levels themselves are
/// pulled on demand via [`ArchiveWorkspace::dir_children`].
#[derive(Clone, PartialEq)]
pub(crate) struct FilesTree {
    pub(crate) title: String,
    pub(crate) current_path: String,
    pub(crate) comment: Option<String>,
    pub(crate) fingerprint: u64,
}

impl EventEmitter<PanelEvent> for ArchiveWorkspace {}

impl Focusable for ArchiveWorkspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl BasePanel for ArchiveWorkspace {
    fn panel_name(&self) -> &'static str {
        "explorer"
    }

    /// The home tab is the dock's anchor; archive tabs close, including tabs
    /// whose open failed (so the user can dismiss them).
    fn closable(&self, _: &App) -> bool {
        self.session.is_some() || self.failed
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.cleanup(cx);
    }
}

impl Panel for ArchiveWorkspace {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut label = if self.dirty {
            format!("{} •", self.title)
        } else {
            self.title.to_string()
        };
        if self.needs_password {
            label.push_str(" 🔒");
        }
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .child(Icon::new(IconName::FolderOpen).xsmall())
            .child(label)
    }
}

impl ArchiveWorkspace {
        /// The field defaults every constructor starts from; the entry points
    /// below overwrite only what differs, so a new field has exactly one
    /// place to gain its default.
    fn blank(cx: &mut Context<Self>) -> Self {
        let (explorer, subscriptions) = Self::build_explorer(cx);
        Self {
            focus_handle: cx.focus_handle(),
            explorer,
            session: None,
            archive_path: None,
            title: "Bit7zFM".into(),
            dirty: false,
            status: None,
            failed: false,
            has_archive: false,
            keep_symlinks: true,
            needs_password: false,
            password_entry: None,
            pending_open: None,
            changes_open: false,
            changes_scroll: UniformListScrollHandle::new(),
            changes_cache: Vec::new(),
            tree_fingerprint: 0,
            comment: None,
            window: None,
            _subscriptions: subscriptions,
            _watch: None,
        }
    }

        /// An empty tab that offers opening an archive.
    pub fn home(cx: &mut Context<Self>) -> Self {
        Self::blank(cx)
    }

        /// Fills in the hosting window so prompts and dialogs work from events
    /// that carry no window reference.
    pub fn set_window(&mut self, window: AnyWindowHandle) {
        self.window = Some(window);
    }

        /// A blank workspace-mode document ("new archive · workspace mode"):
    /// entries are added from disk, rearranged in the tree, and written out
    /// as a brand-new archive on export. `title` names the tab.
    pub fn new_workspace(
        title: SharedString,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let entity = cx.new(|cx| {
            let mut this = Self::blank(cx);
            this.title = title;
            this.window = Some(window.window_handle());
            this
        });

        let Some(engine) = globals::engine(cx) else {
            let _ = entity.downgrade().update(cx, |this, cx| {
                this.status = Some("7-Zip engine not loaded".into());
                cx.notify();
            });
            return entity;
        };
        let id = next_archive_id();
        match ArchiveSession::open_blank(id, engine) {
            Ok(session) => {
                let _ = entity.downgrade().update(cx, |this, cx| {
                    this.bind_blank_session(Arc::new(Mutex::new(session)), cx);
                });
            }
            Err(err) => {
                let _ = entity.downgrade().update(cx, |this, cx| {
                    this.status = Some(format!("Failed to create workspace: {err}").into());
                    cx.notify();
                });
            }
        }
        entity
    }

        /// Opens a saved workspace edit record (JSON) into a blank workspace
    /// tab, re-ingesting every recorded item that still exists on disk.
    pub fn open_edit_record(
        record_path: PathBuf,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let title: SharedString = record_path
            .file_stem()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "Workspace".into())
            .into();
        let entity = Self::new_workspace(title, window, cx);
        let Ok(text) = std::fs::read_to_string(&record_path) else {
            let _ = entity.downgrade().update(cx, |this, cx| {
                this.status = Some("Failed to read the workspace record".into());
                cx.notify();
            });
            return entity;
        };
        let Ok(record) = serde_json::from_str::<WorkspaceEditRecord>(&text) else {
            let _ = entity.downgrade().update(cx, |this, cx| {
                this.status = Some("Not a valid workspace edit record".into());
                cx.notify();
            });
            return entity;
        };
        let missing = entity
            .downgrade()
            .update(cx, |this, cx| {
            this.keep_symlinks = record.keep_symlinks;
            let Some(session) = this.session.clone() else {
                return 0usize;
            };
            let mut missing = 0usize;
            {
                let mut session = session_lock::lock(&session);
                for item in &record.items {
                    if session.ingest_file(&item.fs_path, &item.archive_path).is_err() {
                        missing += 1;
                    }
                }
            }
            this.refresh_dirty(cx);
            cx.notify();
            missing
            })
            .unwrap_or(0);
        if missing > 0 {
            let _ = entity.downgrade().update(cx, |this, cx| {
                this.status = Some(format!("{missing} recorded items no longer exist").into());
                cx.notify();
            });
        }
        entity
    }

        /// Binds a blank (workspace-mode) session: no archive file and an empty
    /// base tree — the work dir fills in as the user adds entries. Unlike
    /// [`Self::bind_session`] it does not touch recents or the title.
    fn bind_blank_session(
        &mut self,
        session: Arc<Mutex<ArchiveSession>>,
        cx: &mut Context<Self>,
    ) {
        self.status = None;
        self.has_archive = false;
        self.session = Some(session.clone());
        self.refresh_dirty(cx);
        self.explorer
            .update(cx, |explorer, cx| explorer.set_session(session, cx));
        self.start_watch_loop(cx);
        cx.notify();
    }

        /// Creates the tab for `path` and loads its session in the background.
    /// Header-encrypted archives (encrypted file names) prompt for a password
    /// before opening; wrong passwords offer a retry from the toolbar. The
    /// startup path shares this code: a pending password there surfaces
    /// through the toolbar button, which needs no dialog.
    pub fn open_archive(path: PathBuf, window: &mut Window, cx: &mut App) -> Entity<Self> {
        let title: SharedString = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string())
            .into();
        let entity = cx.new(|cx| {
            let mut this = Self::blank(cx);
            this.archive_path = Some(path.clone());
            this.title = title;
            this.status = Some("Opening…".into());
            this.has_archive = true;
            this.window = Some(window.window_handle());
            this
        });

        let Some(engine) = globals::engine(cx) else {
            window.push_notification("7-Zip engine is not loaded", cx);
            return entity;
        };

        // Header-encrypted archives need the password before even the entry
        // list can be read. The probe only reads the header (fast), so it
        // runs inline in the click context, where dialogs render reliably.
        let header_encrypted = engine.is_header_encrypted(&path).unwrap_or(false);
        if header_encrypted {
            let weak = entity.downgrade();
            let open = PendingOpen {
                path,
                password: None,
            };
            let _ = weak.update(cx, |this, cx| {
                this.pending_open = Some(open);
                this.needs_password = true;
                this.status = Some("Password required — use the Enter password button".into());
                cx.notify();
            });
            return entity;
        }

        Self::spawn_open(entity.downgrade(), engine, path, None, cx);
        entity
    }

        /// Opens (or reopens) the pending archive in the background and binds the
    /// session on success. A wrong password flips the tab into the
    /// password-required state for a retry.
    fn spawn_open(
        weak: WeakEntity<Self>,
        engine: Arc<dyn bit7z_rs::ArchiveEngine>,
        path: PathBuf,
        password: Option<password::Password>,
        cx: &mut App,
    ) {
        cx.spawn(async move |cx| {
            let had_password = password.is_some();
            let opened = cx
                .background_executor()
                .spawn(async move {
                    let session =
                        ArchiveSession::open(next_archive_id(), engine.clone(), &path, password.as_ref());
                    let content_encrypted = engine.is_encrypted(&path).unwrap_or(false);
                    (session, content_encrypted, path)
                })
                .await;
            let (opened, content_encrypted, path) = opened;
            match opened {
                Ok(session) => {
                    let bound = cx.update(|cx| globals::sessions(cx).insert(session).ok());
                    let _ = weak.update(cx, |this, cx| {
                        this.failed = false;
                        this.needs_password = false;
                        this.pending_open = None;
                        if let Some(session) = bound {
                            this.bind_session(session, cx);
                        }
                        // Content-encrypted without a stored password: warn
                        // before the first extraction fails.
                        if content_encrypted && !had_password {
                            this.needs_password = true;
                            this.pending_open = Some(PendingOpen {
                                path,
                                password: None,
                            });
                            this.status = Some(
                                "Content is encrypted — enter a password before extracting"
                                    .into(),
                            );
                        }
                    });
                }
                Err(err) => {
                    let wrong_password = matches!(
                        err,
                        session::SessionError::Archive(bit7z_rs::ArchiveError::WrongPassword)
                    );
                    let _ = weak.update(cx, |this, cx| {
                        // A header-encrypted open keeps its pending state on
                        // failure: a wrong password surfaces as a generic
                        // open error, so offer a retry rather than closing
                        // the door.
                        let awaiting_password =
                            this.pending_open.is_some() && this.session.is_none();
                        if wrong_password || awaiting_password {
                            this.failed = true;
                            this.needs_password = true;
                            this.status = Some(
                                "Wrong password or unreadable archive — use the toolbar button to retry"
                                    .into(),
                            );
                        } else {
                            this.failed = true;
                            this.status = Some(format!("Open failed: {err}").into());
                        }
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

        /// Opens the inline password entry under the toolbar. Must be called
    /// from an event handler that carries the live window (button click);
    /// the startup path only flags `needs_password` instead.
    fn prompt_for_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.needs_password = true;
        if self.password_entry.is_none() {
            self.password_entry = Some(cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Password")
                    .masked(true)
            }));
        }
        cx.notify();
    }

        /// Takes the pending open (or password-retry) and re-runs it with the
    /// password the user just typed. Runs in the app context; the retry
    /// itself happens off the UI thread.
    fn apply_supplied_password(&mut self, password: String, cx: &mut Context<Self>) {
        let Some(pending) = &self.pending_open else {
            // Content-encrypted archive already open: just store the password
            // for the next extraction.
            if let Some(session) = &self.session {
                session_lock::lock(&session)
                    .set_password(Some(password::Password::new(password)));
                self.needs_password = false;
                self.status = Some("Password set — retry the operation".into());
                self.fetch_comment(cx);
                cx.notify();
            }
            return;
        };
        let path = pending.path.clone();
        let password = password::Password::new(password);
        self.pending_open = Some(PendingOpen {
            path: path.clone(),
            password: Some(password.clone()),
        });
        self.status = Some("Opening…".into());
        cx.notify();
        let Some(engine) = globals::engine(cx) else {
            self.status = Some("7-Zip engine not loaded".into());
            cx.notify();
            return;
        };
        let weak = cx.weak_entity();
        Self::spawn_open(weak, engine, path, Some(password), cx);
    }

        /// Toolbar entry point: asks for a password and retries the pending open
    /// (or stores it for an already-open encrypted archive).
    fn enter_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt_for_password(window, cx);
    }

        fn build_explorer(
        cx: &mut Context<Self>,
    ) -> (Entity<ArchiveExplorer>, Vec<gpui::Subscription>) {
        let explorer = cx.new(ArchiveExplorer::new);
        let subscription = cx.subscribe(&explorer, |this, _explorer, event: &ExplorerEvent, cx| {
            this.on_explorer_event(event.clone(), cx);
        });
        (explorer, vec![subscription])
    }

        fn bind_session(&mut self, session: Arc<Mutex<ArchiveSession>>, cx: &mut Context<Self>) {
        {
            // The lock is known to be free right after a bind; take what the
            // header and the sidebar's initial overlay digest need in one go.
            let bound = session_lock::lock(&session);
            settings::update(cx, |settings| {
                settings.push_recent_archive(&bound.archive_path().display().to_string());
            });
            self.title = bound
                .archive_path()
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| "Archive".into())
                .into();
            self.tree_fingerprint = overlay_fingerprint(&bound);
            self.has_archive = bound.has_archive();
        }
        self.status = None;
        self.session = Some(session.clone());
        self.refresh_dirty(cx);
        self.fetch_comment(cx);
        self.explorer
            .update(cx, |explorer, cx| explorer.set_session(session, cx));
        self.start_watch_loop(cx);
        cx.notify();
    }

        /// Drains the session's watcher events into the overlay. Returns false
    /// once the workspace is gone, ending the poll loop.
    fn poll_watch(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(session) = &self.session else {
            return false;
        };
        // `try_lock`: a running commit holds this mutex on the background
        // thread for its whole duration. Events pile up in the watcher
        // channel meanwhile and are drained on the next free tick.
        if let Ok(mut session) = session.try_lock() {
            session.poll_events();
        }
        self.refresh_dirty(cx);
        true
    }

        fn start_watch_loop(&mut self, cx: &mut Context<Self>) {
        self._watch = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(WATCH_POLL_INTERVAL).await;
                if this.update(cx, |this, cx| this.poll_watch(cx)).is_err() {
                    break;
                }
            }
        }));
    }

        fn refresh_dirty(&mut self, cx: &mut Context<Self>) {
        let dirty = match self.session.clone() {
            None => false,
            Some(session) => {
                // `try_lock` so a long-running commit (which holds this
                // mutex on the background thread) never blocks the UI
                // thread; keep the last known value meanwhile — `after_write`
                // refreshes again once the commit lands.
                match session.try_lock() {
                    // The lock is free: republish the sidebar's overlay
                    // digest. The Files panel fetches its directory levels
                    // lazily, so this is a cheap u64 — no full-tree walk.
                    Ok(session) => {
                        self.tree_fingerprint = overlay_fingerprint(&session);
                        session.has_changes()
                    }
                    Err(_) => return,
                }
            }
        };
        if dirty != self.dirty {
            self.dirty = dirty;
            cx.notify();
        }
    }

        /// Re-reads the archive comment on the background executor (a header
    /// read; cheap) and updates the sidebar.
    fn fetch_comment(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let comment = cx
                .background_executor()
                .spawn(async move {
                    // `try_lock`: a running commit holds this mutex for its
                    // whole duration; skip instead of parking a worker
                    // thread — the comment is fetched again once it lands.
                    let session = session.try_lock().ok()?;
                    Some(session.comment().ok().flatten())
                })
                .await;
            let Some(comment) = comment else {
                return;
            };
            let _ = weak.update(cx, |this, cx| {
                this.comment = comment.filter(|c| !c.trim().is_empty());
                cx.notify();
            });
        })
        .detach();
    }

        pub fn is_dirty(&self) -> bool {
        self.dirty
    }

        pub fn session(&self) -> Option<&Arc<Mutex<ArchiveSession>>> {
        self.session.as_ref()
    }

        /// (title, session) for cross-workspace pickers; `None` for home tabs.
    pub fn title_and_session(&self) -> Option<(String, Arc<Mutex<ArchiveSession>>)> {
        Some((self.title.to_string(), self.session.clone()?))
    }

        // ----------------------------------------------------------------------
    // Staging strip actions.
    // ----------------------------------------------------------------------

    fn snapshot_changes(&mut self) -> Vec<ChangeEntry> {
        match self.session.as_ref().map(|session| session.try_lock()) {
            None => self.changes_cache = Vec::new(),
            Some(Ok(session)) => self.changes_cache = session.changes(),
            // Commit in progress (the background thread holds the mutex for
            // the whole archive write): render the last snapshot. The strip
            // refreshes on the next poll tick and on `after_write`.
            Some(Err(_)) => {}
        }
        self.changes_cache.clone()
    }

        fn after_write(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        match result {
            Ok(()) => self.status = Some("Archive updated".into()),
            Err(err) => self.status = Some(format!("Write failed: {err}").into()),
        }
        self.refresh_dirty(cx);
        // A rewrite can drop or rewrite the archive comment; re-read it.
        self.fetch_comment(cx);
        self.explorer
            .update(cx, |explorer, cx| explorer.refresh(cx));
        cx.notify();
    }

        /// Drops the session (deleting its work directory) so a closed tab does
    /// not leak temp state in the session store.
    pub fn cleanup(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.session.take() {
            let id = session_lock::lock(&session).id();
            globals::sessions(cx).remove(id);
        }
    }

        /// The staging strip under the file table: every dirty entry with its
    /// status letter; clicking a row toggles whether it takes part in the
    /// next commit.
    /// The left sidebar panel (dock "Files" tab) reads this: a cheap header
    /// describing the tree, while the directory levels themselves are fetched
    /// lazily via [`Self::dir_children`]. Built purely from caches, never
    /// from the session mutex.
    pub(crate) fn tree_snapshot(&self, cx: &App) -> Option<FilesTree> {
        if self.session.is_none() {
            return None;
        }
        Some(FilesTree {
            title: self.title.to_string(),
            current_path: self.explorer.read(cx).current_path().to_string(),
            comment: self.comment.clone(),
            fingerprint: self.tree_fingerprint,
        })
    }

        /// Fetches one level of the working tree: the subdirectories of `path`
    /// ("" is the root) in display order. The sidebar calls this lazily as
    /// the user expands nodes, so opening an archive no longer walks every
    /// directory up front. `try_lock` keeps a running commit from blocking
    /// the UI thread — the caller retries on a later poll tick instead.
    pub(crate) fn dir_children(&self, path: &str) -> DirChildren {
        let Some(session) = self.session.clone() else {
            return DirChildren::Missing;
        };
        let Ok(session) = session.try_lock() else {
            return DirChildren::Busy;
        };
        let tree = session.overlay().working();
        let Some(dir) = tree.resolve_path(path) else {
            return DirChildren::Missing;
        };
        let mut dirs: Vec<vfs::NodeId> = tree
            .children(dir)
            .unwrap_or(&[])
            .iter()
            .copied()
            .filter(|&child| tree.node(child).is_some_and(|node| node.is_directory))
            .collect();
        dirs.sort_by(|a, b| {
            let a_name = tree.node(*a).map(|n| n.name.as_str()).unwrap_or_default();
            let b_name = tree.node(*b).map(|n| n.name.as_str()).unwrap_or_default();
            explorer::model::natural_cmp(a_name, b_name)
        });
        let rows = dirs
            .iter()
            .filter_map(|&dir| {
                let node = tree.node(dir)?;
                Some(TreeRow {
                    path: tree.path_of(dir)?,
                    name: node.name.clone(),
                    has_subdirs: tree.children(dir).is_some_and(|grand| {
                        grand
                            .iter()
                            .any(|&child| tree.node(child).is_some_and(|n| n.is_directory))
                    }),
                })
            })
            .collect();
        DirChildren::Found(rows)
    }

        /// Sidebar navigation: enter the directory at `path` ("" is the root).
    pub fn navigate_tree(&mut self, path: &str, cx: &mut Context<Self>) {
        self.explorer.update(cx, |explorer, cx| explorer.navigate(path, cx));
    }

        fn render_changes_strip(
        &mut self,
        changes: &[ChangeEntry],
        has_archive: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = cx.theme();
        let (muted, border, success, warning, danger, primary, secondary, selected_bg) = {
            let t = cx.theme();
            (
                t.muted_foreground,
                t.border,
                t.success,
                t.warning,
                t.danger,
                t.primary,
                t.secondary,
                hsla(t.primary.h, t.primary.s, t.primary.l, 0.18),
            )
        };
        let entity = cx.entity().clone();
        let weak = entity.downgrade();
        let rows = changes.to_vec();
        let row_count = rows.len();

        let summary = if changes.is_empty() {
            "No changes — the working tree matches the archive".to_string()
        } else {
            format!(
                "{} pending change{} — Discard reverts an entry, {} writes them all",
                changes.len(),
                if changes.len() == 1 { "" } else { "s" },
                if has_archive { "Commit" } else { "Export" },
            )
        };

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(30.0))
            .flex_shrink_0()
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(summary),
            )
            .child(
                Button::new("discard-all")
                    .label("Discard all")
                    .ghost()
                    .xsmall()
                    .disabled(changes.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.discard(cx))),
            )
            .child(if has_archive {
                Button::new("commit-all")
                    .label(format!("Commit ({})", changes.len()))
                    .primary()
                    .xsmall()
                    .disabled(changes.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.commit_and_notify(cx)))
            } else {
                Button::new("export-all")
                    .label("Export…")
                    .primary()
                    .xsmall()
                    .disabled(changes.is_empty())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_export_dialog(window, cx)
                    }))
            });

        div()
            .id("changes-strip")
            .h(px(CHANGES_STRIP_HEIGHT))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(border)
            .child(header)
            .child(
                uniform_list("changes-rows", row_count, move |range, _window, cx| {
                    let snapshot: Vec<(usize, ChangeEntry)> = range
                        .clone()
                        .filter_map(|ix| rows.get(ix).map(|entry| (ix, entry.clone())))
                        .collect();
                    snapshot
                        .into_iter()
                        .map(|(ix, entry)| {
                            let weak = weak.clone();
                            let (letter, color) = match entry.state {
                                DirtyState::Added => ("A", success),
                                DirtyState::Modified => ("M", warning),
                                DirtyState::Deleted => ("D", danger),
                                DirtyState::Renamed => ("R", primary),
                            };
                            div()
                                .id(("change-row", ix))
                                .h(px(22.0))
                                .w_full()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .px_2()
                                .hover(|el| el.bg(secondary))
                                .child(div().w(px(12.0)).text_xs().text_color(color).child(letter))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .text_xs()
                                        .child(SharedString::from(entry.path.clone())),
                                )
                                .child(
                                    Button::new(("discard-change", ix as u64))
                                        .label("Discard")
                                        .ghost()
                                        .xsmall()
                                        .on_click(move |_, _, cx| {
                                            weak.update(cx, |this, cx| {
                                                this.discard_change(entry.id, cx)
                                            })
                                            .ok();
                                        }),
                                )
                        })
                        .collect()
                })
                .track_scroll(&self.changes_scroll)
                .flex_1()
                .min_h_0()
                .w_full(),
            )
    }

        fn on_explorer_event(&mut self, event: ExplorerEvent, cx: &mut Context<Self>) {
        match event {
            ExplorerEvent::Activated(ix) => {
                // A directory activates into navigation (the old explorer's
                // double-click behavior); a file opens with its association.
                let row = self.explorer.read(cx).rows(cx).get(ix).cloned();
                match row {
                    Some(row) if row.is_directory => {
                        let path = row.path;
                        self.explorer
                            .update(cx, |explorer, cx| explorer.navigate(&path, cx));
                    }
                    Some(_) => self.view_file(ix, cx),
                    None => return,
                }
            }
            ExplorerEvent::SelectionChanged(_) => cx.notify(),
            // Repaint the surfaces that read explorer state (breadcrumb,
            // status bar): the explorer's own notify only reaches its entity.
            ExplorerEvent::Navigated(_) => cx.notify(),
            ExplorerEvent::Command(ExplorerCommand::Delete) => self.delete_selected(cx),
            ExplorerEvent::Command(ExplorerCommand::Rename) => self.rename_selected(cx),
        }
    }
}

impl ArchiveWorkspace {
        /// The toolbar row for this document, rendered by the host shell
    /// (MultiWorkspace) between the title bar and the dock area so its
    /// content switches with the active tab's document type. `None` when no
    /// archive is bound — the home tab and non-document panels show no
    /// toolbar at all.
    pub(crate) fn render_toolbar(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.session.as_ref()?;
        let border = cx.theme().border;
        let changes = self.snapshot_changes();
        let changes_count = changes.len();
        // Cached at bind time (see the `has_archive` field): reading it off
        // the session mutex here would block every frame while a commit runs.
        let has_archive = self.has_archive;

        let mut toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(34.0))
            .flex_shrink_0()
            .border_b_1()
            .border_color(border);
        if self.session.is_some() && has_archive {
            toolbar = toolbar
                .child(
                    Button::new("extract")
                        .label("Extract")
                        .ghost()
                        .xsmall()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.extract_selected(window, cx)),
                        ),
                )
                .child(
                    Button::new("rename")
                        .label("Rename")
                        .ghost()
                        .xsmall()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.rename_selected_in(window, cx)),
                        ),
                )
                .child(
                    Button::new("properties")
                        .label("Properties")
                        .ghost()
                        .xsmall()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.show_properties(window, cx)),
                        ),
                )
                .child(
                    Button::new("test")
                        .label("Test")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|this, _, _, cx| this.test_archive(cx))),
                )
                .child(
                    Button::new("diff").label("Diff").ghost().xsmall().on_click(
                        cx.listener(|this, _, window, cx| this.open_diff_panel(window, cx)),
                    ),
                )
                .child(
                    Button::new("compare")
                        .label("Compare with…")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|this, _, window, cx| this.compare_with(window, cx))),
                );
        }
        if self.session.is_some() {
            toolbar = toolbar
                .child(
                    Button::new("add")
                        .label("Add")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|this, _, _, cx| this.add_files(cx))),
                )
                .child(
                    Button::new("toggle-changes")
                        .label(if self.changes_open || self.dirty && changes_count > 0 {
                            format!("Changes ({changes_count})")
                        } else {
                            "Changes".into()
                        })
                        .ghost()
                        .xsmall()
                        .selected(self.changes_open || self.dirty)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.changes_open = !this.changes_open;
                            cx.notify();
                        })),
                );
        }
        if self.session.is_some() && !has_archive {
            toolbar = toolbar.child(
                Button::new("save-record")
                    .label("Save Edit Record…")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.save_edit_record(window, cx)
                    })),
            );
        }
        if self.needs_password {
            toolbar = toolbar.child(
                Button::new("enter-password")
                    .label("Enter password")
                    .primary()
                    .xsmall()
                    .on_click(cx.listener(|this, _, window, cx| this.enter_password(window, cx))),
            );
        }
        if self.dirty {
            toolbar = toolbar
                .child(
                    Button::new("commit")
                        .label(if !has_archive {
                            "Export…".into()
                        } else if changes_count > 0 {
                            format!("Commit ({changes_count})")
                        } else {
                            "Commit".into()
                        })
                        .primary()
                        .xsmall()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if has_archive {
                                this.commit_and_notify(cx);
                            } else {
                                this.open_export_dialog(window, cx);
                            }
                        })),
                )
                .child(
                    Button::new("discard")
                        .label("Discard")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|this, _, _, cx| this.discard(cx))),
                );
        }

        // Breadcrumb navigation: the root and every path segment jump to that
        // level on click. Navigation happens on the explorer, whose
        // Navigated event already repaints this workspace.
        let current = self.explorer.read(cx).current_path().to_string();
        let mut items = Vec::new();
        let root_explorer = self.explorer.downgrade();
        items.push(BreadcrumbItem::new("/").on_click(move |_, _, cx| {
            root_explorer.update(cx, |ex, cx| ex.navigate("", cx));
        }));
        let mut prefix = String::new();
        for segment in current.split('/').filter(|s| !s.is_empty()) {
            prefix = if prefix.is_empty() {
                segment.to_string()
            } else {
                format!("{prefix}/{segment}")
            };
            let explorer = self.explorer.downgrade();
            let target = prefix.clone();
            items.push(
                BreadcrumbItem::new(segment.to_string()).on_click(move |_, _, cx| {
                    explorer.update(cx, |ex, cx| ex.navigate(&target, cx));
                }),
            );
        }
        let toolbar = toolbar.child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .child(Breadcrumb::new().children(items)),
        );

        Some(toolbar.into_any_element())
    }

        /// The single selected file entry for the preview panel; `None` unless
    /// exactly one non-directory row is selected.
    pub(crate) fn preview_target(&self, cx: &App) -> Option<explorer::model::EntryRow> {
        self.session.as_ref()?;
        let selection = self.explorer.read(cx).selected_rows(cx);
        if selection.len() != 1 || selection[0].is_directory {
            return None;
        }
        selection.into_iter().next()
    }

        /// This document's status line for the window status bar: an explicit
    /// message (emphasized) or the default entry/selection summary (muted).
    pub(crate) fn status_line(&self, cx: &App) -> (SharedString, bool) {
        match &self.status {
            Some(message) => (message.clone(), true),
            None => {
                let selection = self.explorer.read(cx).selected_rows(cx);
                let line = if selection.is_empty() {
                    format!("{} entries", self.explorer.read(cx).rows(cx).len()).into()
                } else {
                    let bytes: u64 = selection.iter().map(|row| row.size).sum();
                    format!(
                        "{} selected, {}",
                        selection.len(),
                        explorer::model::format_size(bytes)
                    )
                    .into()
                };
                (line, false)
            }
        }
    }
}


impl Render for ArchiveWorkspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A hidden dock tab never renders, so this stamp is how the dock
        // "Files" panel knows which archive is on screen.
        if self.session.is_some() {
            let entity = cx.entity();
            globals::set_active_archive(cx, entity.downgrade());
        }
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let changes = self.snapshot_changes();
        let changes_count = changes.len();

        // Inline password entry: rendered inside this panel (never a dialog),
        // so focus, typing, and dismissal all behave like any other control.
        let password_row = self.password_entry.clone().map(|entry| {
            let theme = cx.theme();
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .py_1p5()
                .flex_shrink_0()
                .border_b_1()
                .border_color(border)
                .bg(hsla(
                    theme.warning.h,
                    theme.warning.s,
                    theme.warning.l,
                    0.08,
                ))
                .child(div().text_xs().text_color(theme.warning).child("Password:"))
                .child(div().w(px(240.0)).child(Input::new(&entry)))
                .child(
                    Button::new("password-ok")
                        .label("OK")
                        .primary()
                        .xsmall()
                        .on_click(cx.listener(|this, _, _, cx| {
                            let Some(entry) = this.password_entry.clone() else {
                                return;
                            };
                            let password = entry.read(cx).value().trim().to_string();
                            if password.is_empty() {
                                return;
                            }
                            this.password_entry = None;
                            this.apply_supplied_password(password, cx);
                        })),
                )
                .child(
                    Button::new("password-dismiss")
                        .label("Dismiss")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.password_entry = None;
                            this.status = Some("Password entry dismissed".into());
                            cx.notify();
                        })),
                )
        });

        let content = if self.session.is_none() {
            let recent: Vec<String> = settings::global(cx)
                .recent_archives
                .iter()
                .take(6)
                .cloned()
                .collect();
            let recent_list = if recent.is_empty() {
                None
            } else {
                let rows: Vec<gpui::AnyElement> = recent
                    .iter()
                    .map(|path| {
                        let path = path.clone();
                        div()
                            .id(SharedString::from(format!("recent-{path}")))
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .text_xs()
                            .cursor_pointer()
                            .hover(|el| el.bg(hsla(0.0, 0.0, 0.5, 0.15)))
                            .truncate()
                            .max_w(px(420.0))
                            .child(SharedString::from(path.clone()))
                            .on_click(move |_, window, cx| {
                                let Some(host) = globals::host(cx) else {
                                    return;
                                };
                                let path = PathBuf::from(&path);
                                // Use the `window` the click handler already
                                // carries: re-entering the window through
                                // `globals::host_window().update()` fails —
                                // the window is mid-update during dispatch —
                                // and the swallowed error made these rows
                                // dead.
                                let _ = host.update(cx, |host, cx| {
                                    host.open_archive(path, window, cx)
                                });
                            })
                            .into_any_element()
                    })
                    .collect();
                Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(div().text_xs().text_color(muted).child("Recent archives"))
                        .children(rows),
                )
            };
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        // The recent list can outgrow the home area in a
                        // short window; cap and clip instead of spilling
                        // over the panel docked underneath.
                        .max_h_full()
                        .overflow_hidden()
                        .child(
                            div()
                                .text_sm()
                                .text_color(muted)
                                .child("Open an archive to begin (Ctrl+O)"),
                        )
                        .child(
                            Button::new("open-archive")
                                .label("Open Archive…")
                                .primary()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    // Direct host call: the action bubble is
                                    // the Ctrl+O path, not needed here.
                                    let Some(host) = globals::host(cx) else {
                                        this.status = Some("No window host".into());
                                        cx.notify();
                                        return;
                                    };
                                    let _ = host.update(cx, |host, cx| {
                                        host.open_archive_dialog(window, cx)
                                    });
                                })),
                        )
                        .children(recent_list),
                )
        } else {
            let table = div().flex_1().min_h_0().child(self.explorer.clone());
            if self.dirty || self.changes_open {
                let has_archive = self.has_archive;
                let strip = self.render_changes_strip(&changes, has_archive, cx);
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(table)
                    .child(strip)
            } else {
                table
            }
        };

        div()
            .id("archive-workspace")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_extract_selected))
            .on_action(cx.listener(Self::on_add_files))
            .on_action(cx.listener(Self::on_rename_entry))
            .on_action(cx.listener(Self::on_delete_selected))
            .on_action(cx.listener(Self::on_test_active_archive))
            .on_action(cx.listener(Self::on_navigate_up))
            .on_action(cx.listener(Self::on_open_selected))
            .on_action(cx.listener(Self::on_select_all_entries))
            .on_action(cx.listener(Self::on_toggle_changes))
            .on_action(cx.listener(Self::on_diff_with_base))
            .on_action(cx.listener(Self::on_diff_workspaces))
            .on_action(cx.listener(Self::on_show_properties))
            .on_action(cx.listener(Self::on_copy_selected_paths))
            .on_action(cx.listener(Self::on_checksum_selected))
            .size_full()
            .flex()
            .flex_col()
            .children(password_row)
            .child(content)
    }
}

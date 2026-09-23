//! One workspace tab: an archive (or an empty home tab) bound to a single
//! [`ArchiveSession`]. Edits land in the session's working overlay; only an
//! explicit commit writes them back into the archive.
//!
//! This module owns the document's state and lifecycle only — rendering
//! lives in [`view`], user-facing operations in [`commands`], form dialogs
//! in [`dialogs`], and the task-pipeline glue in [`jobs`].

pub(crate) mod commands;
pub(crate) mod dialogs;
pub(crate) mod jobs;
pub(crate) mod view;

use crate::globals;
use crate::record::WorkspaceEditRecord;
use crate::session_lock;
use explorer::explorer::{ArchiveExplorer, ExplorerCommand, ExplorerEvent};
use gpui::{
    AnyWindowHandle, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable,
    IntoElement, ParentElement, SharedString, Styled, Task, UniformListScrollHandle, WeakEntity, Window, div,
};
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::dock::{BasePanel, Panel};
use gpui_kit::component::{Icon, IconName, Sizable as _, WindowExt};
use session::{ArchiveSession, ChangeEntry, next_archive_id};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How often the session's watcher queue is drained into the overlay.
const WATCH_POLL_INTERVAL: Duration = Duration::from_millis(700);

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

/// The open lifecycle of a document tab. One source of truth for the open
/// flow — the scattered `failed`/`opening` booleans this replaces had to be
/// kept in sync by hand at every transition site.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DocumentPhase {
    /// The archive is being read; the tab shows a loading view.
    Opening,
    /// Header-encrypted: the open cannot proceed without a password.
    PasswordPending,
    /// Usable. The home tab is also `Ready` (with no session bound).
    Ready,
    /// The open failed; the tab is closable and offers a retry.
    Failed,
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
    /// Where the tab is in the open flow.
    phase: DocumentPhase,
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
        self.session.is_some() || self.phase == DocumentPhase::Failed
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
            phase: DocumentPhase::Ready,
            has_archive: false,
            keep_symlinks: true,
            needs_password: false,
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
            this.phase = DocumentPhase::Opening;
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
                this.phase = DocumentPhase::PasswordPending;
                this.status = Some("Enter the archive password".into());
                cx.notify();
            });
            // Pop the password dialog right away — the standard prompt when
            // an open is blocked on a password. A wrong password re-opens it
            // from the open failure path below.
            crate::document::dialogs::open_password_prompt(
                window,
                cx,
                "Enter the archive password",
                move |password, _window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.apply_supplied_password(password.to_string(), cx)
                    });
                },
            );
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
                    let bound = cx.update(|cx| globals::sessions(cx).insert(session));
                    let _ = weak.update(cx, |this, cx| {
                        this.needs_password = false;
                        this.pending_open = None;
                        match bound {
                            Ok(session) => {
                                this.phase = DocumentPhase::Ready;
                                this.bind_session(session, cx);
                            }
                            // The session store rejected the id (an
                            // existing session with it): surface it instead
                            // of leaving the tab on "Opening…" forever.
                            Err(err) => {
                                this.phase = DocumentPhase::Failed;
                                this.status = Some(format!("Open failed: {err}").into());
                            }
                        }
                        // Content-encrypted without a stored password: the
                        // listing works but every extraction is blocked, so
                        // prompt now — submitting re-opens the archive with
                        // the password (validating it).
                        if content_encrypted && !had_password {
                            this.needs_password = true;
                            this.pending_open = Some(PendingOpen {
                                path,
                                password: None,
                            });
                            this.status = Some(
                                "Content is encrypted — enter the archive password".into(),
                            );
                            if let Some(window_handle) = this.window {
                                let weak = weak.clone();
                                let _ = window_handle.update(cx, |_, window, cx| {
                                    crate::document::dialogs::open_password_prompt(
                                        window,
                                        cx,
                                        "Enter the archive password",
                                        move |password, _window, cx| {
                                            let _ = weak.update(cx, |this, cx| {
                                                this.apply_supplied_password(
                                                    password.to_string(),
                                                    cx,
                                                )
                                            });
                                        },
                                    );
                                });
                            }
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
                            this.phase = DocumentPhase::PasswordPending;
                            this.needs_password = true;
                            this.status = Some("Wrong password — enter it again".into());
                            // 7-Zip-style re-prompt: the dialog comes back
                            // until a password works.
                            if let Some(window_handle) = this.window {
                                let weak = weak.clone();
                                let _ = window_handle.update(cx, |_, window, cx| {
                                    crate::document::dialogs::open_password_prompt(
                                        window,
                                        cx,
                                        "Wrong password — enter it again",
                                        move |password, _window, cx| {
                                            let _ = weak.update(cx, |this, cx| {
                                                this.apply_supplied_password(
                                                    password.to_string(),
                                                    cx,
                                                )
                                            });
                                        },
                                    );
                                });
                            }
                        } else {
                            this.phase = DocumentPhase::Failed;
                            this.status = Some(format!("Open failed: {err}").into());
                        }
                        cx.notify();
                    });
                }
            }
        })
        .detach();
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
        self.phase = DocumentPhase::Opening;
        cx.notify();
        let Some(engine) = globals::engine(cx) else {
            self.status = Some("7-Zip engine not loaded".into());
            self.phase = DocumentPhase::Failed;
            cx.notify();
            return;
        };
        let weak = cx.weak_entity();
        Self::spawn_open(weak, engine, path, Some(password), cx);
    }

    /// Toolbar entry point: asks for a password and retries the pending open
    /// (or stores it for an already-open encrypted archive).
    pub(crate) fn enter_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        crate::document::dialogs::open_password_prompt(
            window,
            cx,
            "Enter the archive password",
            move |password, _window, cx| {
                weak.update(cx, |this, cx| {
                    this.apply_supplied_password(password.to_string(), cx)
                })
                .ok();
            },
        );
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

    /// Explorer events are the document's other command entry point: this
    /// is the single translation from the explorer's own vocabulary onto
    /// the same methods the actions dispatch to.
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

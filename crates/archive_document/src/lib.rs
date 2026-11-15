//! The archive document (CONTEXT.md 压缩文档): one opened archive as a
//! workspace tab. This crate composes the session (editing model) and the
//! explorer (file table) behind the `workspace_core::Item` seam — the shell
//! sees identity, a tab title, and a summary; the session lifecycle,
//! watcher driving, and password retry live here.
//!
//! Division of labor (the standing criteria): synchronous fast edits go
//! through session methods, long-running engine work goes through the jobs
//! seam (ADR-0003), one-shot queries go straight to the engine port.

mod address_bar;
mod change_list;
mod comment;
mod encoding_dialog;
mod input_dialogs;
mod keys;
mod password_dialog;
mod preview;
mod properties;
mod toolbar;
mod tree;

pub use toolbar::DocumentToolbarItem;
pub use tree::{ArchiveTreeNode, ArchiveTreeSnapshot};
pub use preview::{Preview, PreviewBody, PreviewStep, classify};
pub use explorer::explorer::{ArchiveExplorer, ExplorerEvent};
pub use explorer::model::EntryRow;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use app_action::{
    AddFiles, DeleteSelected, ExtractSelected, NewFolder, RenameEntry, TestActiveArchive,
};
use app_services::{AppServices, Job, JobEvent, JobOutcome, ToastHub, push_toast_everywhere};
use bit7z_rs::{DecodingSource, NameDecoding, NameEncoding};
use ely_core::buttons::Button;
use ely_core::feedback::{EmptyState, Toast};
use ely_core::motion::ProgressBar;
use ely_core::primitives::{IconName, Severity};
use ely_core::typography::Caption;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString, Styled, Subscription,
    Task, Window, div,
};
use gpui_kit::component::{h_flex, v_flex};
use password::Password;
use session::ArchiveSession;
use smol::channel;
use task::TaskErrorClass;
use vfs::Changeset;
use workspace_core::item::{Item, ItemEvent, SaveOptions};

/// How often the watcher pump drains session events. Watcher traffic is
/// low-frequency; the bar renders at 4 Hz.
const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

/// A commit in flight: its snapshot, the saver's reply, and the job id the
/// subscription is tagged with.
struct PendingCommit {
    job_id: gpui::EntityId,
    changeset: Changeset,
    reply: channel::Sender<anyhow::Result<()>>,
    /// The pane save task's answer; a second commit trigger clones it and
    /// folds into the in-flight job's outcome (ADR-0004 决定 6).
    answer: channel::Receiver<anyhow::Result<()>>,
}

impl PendingCommit {
    /// A second commit trigger folds into the in-flight job's outcome:
    /// another receiver over the same reply channel.
    fn answer_channel(&self) -> channel::Receiver<anyhow::Result<()>> {
        self.answer.clone()
    }
}

/// An export in flight (workspace mode): the job's identity and the pane
/// save task's reply; the subscription retires itself with the job.
struct PendingExport {
    job_id: gpui::EntityId,
    reply: channel::Sender<anyhow::Result<()>>,
    /// The pane task's answer; a second export trigger clones it and folds
    /// into the in-flight job's outcome (ADR-0004 决定 6).
    answer: channel::Receiver<anyhow::Result<()>>,
}

impl PendingExport {
    fn answer_channel(&self) -> channel::Receiver<anyhow::Result<()>> {
        self.answer.clone()
    }
}

/// A blank document's export format derives from the chosen extension:
/// `.zip` writes a zip, everything else becomes 7z.
fn export_format(target: &std::path::Path) -> task::FormatSpec {
    match target
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .as_deref()
    {
        Some("zip") => task::FormatSpec::Zip,
        _ => task::FormatSpec::SevenZip,
    }
}

/// The user-facing phrase for a failed job's error class (mirrors the tasks
/// surface's copy).
fn failure_text_from(kind: TaskErrorClass) -> &'static str {
    match kind {
        task::TaskErrorClass::WrongPassword => "密码不正确",
        task::TaskErrorClass::OpenFailed => "无法打开归档",
        task::TaskErrorClass::Corrupted => "归档已损坏",
        task::TaskErrorClass::Io => "文件读写失败",
        task::TaskErrorClass::Cancelled => "已取消",
        task::TaskErrorClass::Engine | task::TaskErrorClass::Other => "",
    }
}

/// The archive's display name: the file name, or the whole path when it
/// has none.
pub(crate) fn display_name(path: &Path) -> SharedString {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned().into())
        .unwrap_or_else(|| path.to_string_lossy().into_owned().into())
}

/// What the document announces. The pane maps it onto tab and breadcrumb
/// refreshes; there is nothing else to say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentEvent {
    /// A structural change (loading state, dirty flag, session swap).
    StateChanged,
    /// The selected rows changed; the preview dock asks for the new target.
    SelectionChanged,
    /// The preview pipeline loaded or cleared a body — the preview dock reads
    /// this instead of subscribing to the explorer directly.
    PreviewChanged,
    /// The open attempt ended in the password-retryable failure. The window
    /// that hosts the document opens the password dialog (ADR-0004 决定 2).
    NeedsPassword,
}

/// Why an archive could not be opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OpenFailure {
    /// Header-encrypted and no (or a wrong) password. Retryable through the
    /// password dialog (ADR-0004 决定 2, Q5).
    NeedsPassword,
    /// Anything else, with the reader-facing reason.
    Other(SharedString),
}

impl OpenFailure {
    fn classify(error: &session::SessionError) -> Self {
        use bit7z_rs::ArchiveError;
        match error {
            // WrongPassword is the engine's password signal; a generic
            // OpenFailed may be a broken file, where a password cannot help.
            session::SessionError::Archive(ArchiveError::WrongPassword) => Self::NeedsPassword,
            other => Self::Other(other.to_string().into()),
        }
    }

    /// The reader-facing line for the failed state.
    pub fn text(&self) -> SharedString {
        match self {
            Self::NeedsPassword => "该归档的文件名已加密，需要密码才能打开。".into(),
            Self::Other(reason) => format!("无法打开归档：{reason}").into(),
        }
    }

    /// Whether the password dialog applies.
    pub(crate) fn is_password_retryable(&self) -> bool {
        matches!(self, Self::NeedsPassword)
    }
}

/// The UI-facing projection of one session: plain values copied under the
/// session lock at defined update points. Render and observers read this, never
/// the mutex-guarded session itself.
#[derive(Clone, Default)]
struct SessionSnapshot {
    revision: u64,
    dirty: bool,
    entry_count: usize,
    has_password: bool,
    changes: Vec<session::ChangeEntry>,
}

impl SessionSnapshot {
    fn read(session: &ArchiveSession) -> Self {
        Self {
            revision: session.overlay().revision(),
            dirty: session.has_changes(),
            entry_count: session.overlay().working().nodes().len(),
            has_password: session.password().is_some(),
            changes: session.changes(),
        }
    }
}

enum DocumentState {
    Loading,
    Failed {
        failure: OpenFailure,
    },
    Ready {
        session: Arc<Mutex<ArchiveSession>>,
        explorer: Entity<ArchiveExplorer>,
    },
}

/// One opened archive as a tab. Render entity: the state machine, the
/// session handle and the explorer live here.
pub struct ArchiveDocument {
    /// The archive's path; empty for a blank (workspace-mode) document
    /// until it has been exported.
    path: PathBuf,
    /// Workspace-mode document: no backing archive; edits leave through an
    /// `Export` (CompressItems job) instead of an Update commit.
    blank: bool,
    pub(crate) engine: Arc<dyn bit7z_rs::ArchiveEngine>,
    state: DocumentState,
    /// The plain-value UI projection of the session; updated only on the UI
    /// thread at session-change points.
    session_snapshot: SessionSnapshot,
    /// The requested filename decoding policy (global setting or an
    /// explicit per-archive choice).
    encoding_policy: NameEncoding,
    /// How the live session's entry names were decoded.
    name_decoding: Option<NameDecoding>,
    /// The low-confidence encoding banner was dismissed for this document.
    encoding_banner_dismissed: bool,
    /// The selected entries' archive indices; empty means nothing selected
    /// (extract then covers the whole archive).
    selection: Vec<u32>,
    /// The process-level session registry's handle (ADR-0004 DL4). Tracks
    /// this document's registered session; a registry-less environment (most
    /// tests) gets an empty local store instead.
    sessions: session::SessionStore,
    /// The session id registered in `sessions` while a session lives here;
    /// cleared when the session is replaced by a retry or the document dies.
    registered_session: Option<session::SessionId>,
    /// The current preview body (ADR-0004 DL4): the dock panel reads and
    /// displays what this pipeline holds; `None` shows the panel empty.
    preview: Option<preview::Preview>,
    /// Finished previews, newest first; a repeated selection re-shows one
    /// instead of re-extracting.
    preview_cache: preview::PreviewCache,
    /// The archive-level comment's load state (read-only; the engine has
    /// no comment-write op).
    comment: comment::CommentState,
    /// Invalidates an in-flight comment read when the session is retried or
    /// replaced.
    comment_generation: u64,
    /// The address bar: navigate-up plus the archive path breadcrumb, an
    /// independent row entity between the tab strip and the file browser.
    /// Created at the first ready render because the constructor borrows
    /// the entity itself.
    address_bar: Option<Entity<address_bar::DocumentAddressBar>>,
    /// Increments per preview load; the landing callback only applies to
    /// the newest generation (stale loads land into the cache only).
    preview_generation: u64,
    /// Commits in flight: each records its changeset and the pane save
    /// task's reply; the subscription retires itself with the job.
    pending_commits: Vec<PendingCommit>,
    /// Exports in flight (blank documents only).
    pending_exports: Vec<PendingExport>,
    /// Subscriptions to the in-flight commit jobs; pruned after each one
    /// finishes (a surviving one would pin the job entity).
    _commit_subscriptions: Vec<(gpui::EntityId, Subscription)>,
    /// Subscriptions to the in-flight export jobs; retired like the
    /// commit's.
    _export_subscriptions: Vec<(gpui::EntityId, Subscription)>,
    focus: FocusHandle,
    /// The in-flight open; held so dropping the entity cancels it.
    _open_task: Option<Task<()>>,
    /// The in-flight Add-files pick/ingest; holding it makes a second pick
    /// (or entity drop) cancel the old one.
    _ingest_task: Option<Task<()>>,
    /// The watcher pump; only spawned outside tests (an endless timer loop
    /// would hang `run_until_parked`), like session's own watcher driver.
    _poll: Option<Task<()>>,
    _subscriptions: Vec<gpui::Subscription>,
}

/// The process-level session registry's handle: the service's store when it
/// is installed, an empty local store otherwise (registration then tracks
/// nothing and drops its entries on close, which is what tests want).
fn sessions_registry(cx: &App) -> session::SessionStore {
    cx.try_global::<AppServices>()
        .map(|services| services.sessions().read(cx).store().clone())
        .unwrap_or_default()
}

impl EventEmitter<DocumentEvent> for ArchiveDocument {}

impl Drop for ArchiveDocument {
    fn drop(&mut self) {
        // The registry entry leaves with the document (ADR-0004 DL4). The
        // session lives in its own `Drop` then: it deletes the working
        // directory once the last reference to it is gone.
        self.deregister_session();
    }
}

impl ArchiveDocument {
    /// Opens `path` as a document tab. The engine comes from the caller
    /// (the shell gates on availability first); the tab starts as Loading
    /// and transitions on a background thread.
    pub fn open(
        path: PathBuf,
        engine: Arc<dyn bit7z_rs::ArchiveEngine>,
        cx: &mut App,
    ) -> Entity<Self> {
        let policy = keys::archives::current_policy(cx);
        Self::open_with_encoding(path, engine, policy, cx)
    }

    /// Opens `path` with an explicit decoding policy (tests and the
    /// encoding selector's reopen path).
    pub fn open_with_encoding(
        path: PathBuf,
        engine: Arc<dyn bit7z_rs::ArchiveEngine>,
        encoding: NameEncoding,
        cx: &mut App,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let mut document = Self {
                path: path.clone(),
                blank: false,
                engine,
                state: DocumentState::Loading,
                session_snapshot: Default::default(),
                encoding_policy: encoding,
                name_decoding: None,
                encoding_banner_dismissed: false,
                selection: Vec::new(),
                sessions: sessions_registry(cx),
                registered_session: None,
                preview: None,
                preview_cache: preview::PreviewCache::default(),
                preview_generation: 0,
                comment: comment::CommentState::Loading,
                comment_generation: 0,
                address_bar: None,
                pending_commits: Vec::new(),
                pending_exports: Vec::new(),
                _commit_subscriptions: Vec::new(),
                _export_subscriptions: Vec::new(),
                focus: cx.focus_handle(),
                _open_task: None,
                _ingest_task: None,
                _poll: None,
                _subscriptions: Vec::new(),
            };
            document.start_open(None, encoding, cx);
            document
        })
    }

    /// Opens a blank workspace-mode document (ADR-0004 DL4, P8's「工作区
    /// 模式」): an empty base, edits leave through the export flow. No path
    /// identity yet — many blank tabs may coexist.
    pub fn open_blank(engine: Arc<dyn bit7z_rs::ArchiveEngine>, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let mut document = Self {
                path: PathBuf::new(),
                blank: true,
                engine,
                state: DocumentState::Loading,
                session_snapshot: Default::default(),
                encoding_policy: NameEncoding::Default,
                name_decoding: None,
                encoding_banner_dismissed: false,
                selection: Vec::new(),
                sessions: sessions_registry(cx),
                registered_session: None,
                preview: None,
                preview_cache: preview::PreviewCache::default(),
                preview_generation: 0,
                comment: comment::CommentState::Loaded(None),
                comment_generation: 0,
                address_bar: None,
                pending_commits: Vec::new(),
                pending_exports: Vec::new(),
                _commit_subscriptions: Vec::new(),
                _export_subscriptions: Vec::new(),
                focus: cx.focus_handle(),
                _open_task: None,
                _ingest_task: None,
                _poll: None,
                _subscriptions: Vec::new(),
            };
            document.start_open_blank(cx);
            document
        })
    }

    /// Whether this is a blank (workspace-mode) document.
    pub fn is_blank(&self) -> bool {
        self.blank
    }

    /// The archive path — the document's identity (CONTEXT.md 压缩文档:
    /// at most one tab per archive, matching is by path).
    pub fn archive_path(&self) -> &Path {
        &self.path
    }

    /// The editing session while the document is open. Surfaces that read
    /// the dirty state (the change list) go through this.
    pub(crate) fn session(&self) -> Option<&Arc<Mutex<ArchiveSession>>> {
        match &self.state {
            DocumentState::Ready { session, .. } => Some(session),
            _ => None,
        }
    }

    /// Drops this session's registry entry (idempotent — a split clone
    /// carries the same id, and `SessionStore::remove` answers the second
    /// call with `None`).
    fn deregister_session(&mut self) {
        if let Some(id) = self.registered_session.take() {
            self.sessions.remove(id);
        }
    }

    /// Reverts one change-list entry (the change list's 放弃 button). The
    /// session call re-extracts file content and may touch the engine, so it
    /// runs on the background executor; the landing refreshes the document.
    pub(crate) fn discard_change(&mut self, id: vfs::NodeId, cx: &mut Context<Self>) {
        let DocumentState::Ready { session, .. } = &self.state else {
            return;
        };
        let session = session.clone();
        let document = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let discarded = cx
                .background_spawn(async move {
                    let mut session = session
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    session.discard_change(id).is_ok()
                })
                .await;
            if discarded {
                document
                    .update(cx, |document, cx| document.after_session_change(cx))
                    .ok();
            }
        })
        // One-shot intent: the result lands through the weak handle, and a
        // dropped document makes the update a normal no-op.
        .detach();
    }

    /// The explorer entity while the document is open and browsable.
    pub fn explorer(&self) -> Option<&Entity<ArchiveExplorer>> {
        match &self.state {
            DocumentState::Ready { explorer, .. } => Some(explorer),
            _ => None,
        }
    }

    /// Drives the document's file table to `path` (the file-tree sidebar's
    /// selections use this instead of reaching into the explorer). A dead
    /// path is a no-op — the explorer refuses navigation off the working
    /// tree, and mirror surfaces show the base of the same tree.
    pub fn navigate_explorer(&mut self, path: &str, cx: &mut Context<Self>) {
        let DocumentState::Ready { explorer, .. } = &self.state else {
            return;
        };
        explorer.update(cx, |explorer, cx| explorer.navigate(path, cx));
    }

    /// The live session's resolved decoding metadata.
    pub(crate) fn name_decoding(&self) -> Option<&NameDecoding> {
        self.name_decoding.as_ref()
    }

    /// The address-bar chip text, or None when the format defines its own
    /// names.
    pub(crate) fn encoding_label(&self) -> Option<SharedString> {
        self.name_decoding
            .as_ref()
            .filter(|decoding| {
                decoding.supported
                    && !matches!(decoding.source, DecodingSource::FormatDefined)
            })
            .map(|decoding| decoding_label(decoding).into())
    }

    /// Whether the detection result deserves the inline warning banner.
    pub(crate) fn encoding_is_ambiguous(&self) -> bool {
        self.name_decoding.as_ref().is_some_and(|decoding| {
            matches!(
                decoding.source,
                DecodingSource::Detected { confident: false }
            ) && !self.encoding_banner_dismissed
        })
    }

    pub(crate) fn dismiss_encoding_banner(&mut self, cx: &mut Context<Self>) {
        self.encoding_banner_dismissed = true;
        cx.notify();
    }

    /// Everything the selector dialog needs for live previews.
    pub(crate) fn preview_context(
        &self,
    ) -> Option<(
        Arc<dyn bit7z_rs::ArchiveEngine>,
        PathBuf,
        Option<Password>,
    )> {
        let DocumentState::Ready { session, .. } = &self.state else {
            return None;
        };
        let session = session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Some((
            self.engine.clone(),
            self.path.clone(),
            session.password().cloned(),
        ))
    }

    pub(crate) fn open_encoding_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // This runs inside `document.update(...)`. Never call
        // `document.read(cx)` here or in the dialog constructor: GPUI
        // panics on a double lease of the same entity. The dialog receives
        // the decoding and preview context up front instead.
        let preview = self.preview_context();
        encoding_dialog::open(
            cx.weak_entity(),
            self.name_decoding,
            preview,
            window,
            cx,
        );
    }

    /// Applies an explicit choice: persists it (keyed by the name-directory
    /// fingerprint) and reopens the document. Refuses while edits are dirty.
    pub(crate) fn set_name_encoding(
        &mut self,
        encoding: NameEncoding,
        cx: &mut Context<Self>,
    ) -> bool {
        let DocumentState::Ready { session, .. } = &self.state else {
            return false;
        };
        if self.blank {
            return false;
        }
        let dirty = session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .has_changes();
        if dirty || !self.pending_commits.is_empty() {
            let body = if !self.pending_commits.is_empty() {
                "提交正在进行，等它结束后再切换编码。"
            } else {
                "当前归档有未保存的修改，请先提交或放弃后再切换编码。"
            };
            self.announce_toast(
                Toast::new("编码未更改")
                    .body(body)
                    .severity(Severity::Warning),
                cx,
            );
            return false;
        }
        let password = session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .password()
            .cloned();
        let fingerprint = self.name_decoding.as_ref().and_then(|d| d.fingerprint);
        let engine = self.engine.clone();
        let path = self.path.clone();
        let this = cx.weak_entity();
        cx.spawn(async move |_this, cx| {
            let fingerprint = match fingerprint {
                Some(fingerprint) => Some(fingerprint),
                None => {
                    let engine = engine.clone();
                    let path = path.clone();
                    cx.background_spawn(async move {
                        engine.name_fingerprint(&path).ok().flatten()
                    })
                    .await
                }
            };
            this.update(cx, |document, cx| {
                keys::archives_state::remember(
                    &document.path,
                    fingerprint,
                    encoding,
                    &mut *cx,
                );
                document.encoding_policy = encoding;
                document.start_open(password, encoding, cx);
            })
            .ok();
        })
        // G12 one-shot: the remembered fingerprint + reopen are fire-and-
        // forget; a dropped document turns the update into a no-op.
        .detach();
        true
    }

    /// One-line status-bar summary.
    pub fn status_summary(&self, _cx: &App) -> SharedString {
        match &self.state {
            DocumentState::Loading => {
                if self.blank {
                    "正在创建工作区…".into()
                } else {
                    "正在打开…".into()
                }
            }
            DocumentState::Failed { failure } => failure.text(),
            DocumentState::Ready { .. } => {
                format!("{} 个条目", self.session_snapshot.entry_count).into()
            }
        }
    }

    /// Retries opening with a password (the password dialog's callback).
    pub(crate) fn retry_with_password(&mut self, password: Password, cx: &mut Context<Self>) {
        let policy = self.encoding_policy;
        self.start_open(Some(password), policy, cx);
    }

    fn start_open(
        &mut self,
        password: Option<Password>,
        policy: NameEncoding,
        cx: &mut Context<Self>,
    ) {
        // A retry abandons the previous attempt's explorer and its dead
        // subscriptions; dirty tracking restarts with the new session.
        self._subscriptions.clear();
        self.session_snapshot = Default::default();
        self.name_decoding = None;
        // The retry's session is a new one: whatever the old attempt
        // registered leaves the registry with it.
        self.deregister_session();
        self.state = DocumentState::Loading;
        // A retry is a new archive read: the old comment and any in-flight
        // comment landing are invalid.
        self.comment = comment::CommentState::Loading;
        self.comment_generation = self.comment_generation.wrapping_add(1);
        self.transitioned(cx);
        let engine = self.engine.clone();
        let path = self.path.clone();
        let override_entry = keys::archives_state::override_for(&path, &*cx);
        let opened = cx.background_spawn(async move {
            let mut policy = policy;
            let mut stale_override = false;
            if let Some(entry) = override_entry {
                match engine.name_fingerprint(&path) {
                    Ok(Some(fingerprint)) if fingerprint.0 == entry.fingerprint => {
                        policy = entry.encoding;
                    }
                    Ok(_) => stale_override = true,
                    // An I/O error says nothing about the archive's names;
                    // keep the override rather than dropping a valid choice.
                    Err(_) => {}
                }
            }
            let result = ArchiveSession::open(
                session::next_archive_id(),
                engine,
                &path,
                password.as_ref(),
                policy,
            );
            (result, policy, stale_override)
        });
        self._open_task = Some(cx.spawn(async move |this, cx| {
            let (result, policy, stale_override) = opened.await;
            this.update(cx, |document, cx| {
                document.on_opened(result, policy, stale_override, cx)
            })
            .ok();
        }));
    }

    /// Kicks a blank workspace-mode document's session creation off in the
    /// background, mirroring the open path.
    fn start_open_blank(&mut self, cx: &mut Context<Self>) {
        self._subscriptions.clear();
        self.session_snapshot = Default::default();
        self.deregister_session();
        self.state = DocumentState::Loading;
        self.transitioned(cx);
        let engine = self.engine.clone();
        let opened = cx.background_spawn(async move {
            ArchiveSession::open_blank(session::next_archive_id(), engine)
        });
        self._open_task = Some(cx.spawn(async move |this, cx| {
            let result = opened.await;
            this.update(cx, |document, cx| {
                document.on_opened(result, NameEncoding::Default, false, cx)
            })
            .ok();
        }));
    }

    fn on_opened(
        &mut self,
        result: Result<ArchiveSession, session::SessionError>,
        policy: NameEncoding,
        stale_override: bool,
        cx: &mut Context<Self>,
    ) {
        if stale_override {
            keys::archives_state::forget(&self.path, &mut *cx);
        }
        match result {
            Ok(session) => {
                let name_decoding = session.name_decoding().cloned();
                self.encoding_policy = policy;
                self.name_decoding = name_decoding;
                self.encoding_banner_dismissed = false;
                let session = Arc::new(Mutex::new(session));
                match self.sessions.register_shared(&session) {
                    Ok(id) => self.registered_session = Some(id),
                    Err(error) => log::warn!("session registry refused {error}"),
                }
                let explorer = cx.new(|cx| {
                    let mut explorer = ArchiveExplorer::new(cx);
                    explorer.set_session(session.clone(), cx);
                    explorer
                });
                self._subscriptions
                    .push(cx.subscribe(&explorer, Self::on_explorer_event));
                self.session_snapshot = {
                    let session = session
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    SessionSnapshot::read(&session)
                };
                self.state = DocumentState::Ready {
                    session,
                    explorer: explorer.clone(),
                };
                // The address bar observes this document; create it at the
                // lifecycle point, never in render.
                let document = cx.entity();
                self.address_bar =
                    Some(cx.new(|cx| address_bar::DocumentAddressBar::new(document, cx)));
                comment::load_for(self, cx);
                self.spawn_watcher(cx);
            }
            Err(error) => {
                self.name_decoding = None;
                let failure = OpenFailure::classify(&error);
                let password_retryable = failure.is_password_retryable();
                self.state = DocumentState::Failed { failure };
                if password_retryable {
                    // Q5: the password retry is its own hosted dialog. Model
                    // entities have no window to host it from; the owner of
                    // the item — the shell that opened this document —
                    // hears this event and opens the dialog in its window.
                    // The retry path (wrong password again) re-emits and
                    // the hosted seam focuses the existing dialog.
                    cx.emit(DocumentEvent::NeedsPassword);
                }
            }
        }
        self.transitioned(cx);
    }

    /// Drives the session's watcher; any revision change repaints the table
    /// and notifies the document's surfaces.
    fn poll_session(&mut self, cx: &mut Context<Self>) {
        let DocumentState::Ready { session, .. } = &self.state else {
            return;
        };
        let session = session.clone();
        let revision = {
            let mut session = session
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            session.poll_events();
            session.overlay().revision()
        };
        if revision == self.session_snapshot.revision {
            return;
        }
        self.after_session_change(cx);
    }

    /// Publishes a session-content change: refresh the table, then announce
    /// the structural change so the pane (tab strip), change list, tree and
    /// status bar all repaint from the same fact.
    fn after_session_change(&mut self, cx: &mut Context<Self>) {
        let next = match &self.state {
            DocumentState::Ready { session, .. } => {
                let session = session
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                SessionSnapshot::read(&session)
            }
            _ => return,
        };
        self.session_snapshot = next;
        if let DocumentState::Ready { explorer, .. } = &self.state {
            explorer.update(cx, |explorer, cx| explorer.refresh(cx));
        }
        cx.emit(DocumentEvent::StateChanged);
        cx.notify();
    }

    /// Maps selected row positions onto archive entry indices; synthetic
    /// directory rows carry none and drop out (DL2).
    fn track_selection(rows: &[explorer::model::EntryRow], selected: &[usize]) -> Vec<u32> {
        selected
            .iter()
            .filter_map(|index| rows.get(*index).and_then(|row| row.index))
            .collect()
    }

    /// The shell's test verb for this document (alt-t / toolbar): submits an
    /// integrity test with the session's password.
    pub(crate) fn submit_test(&mut self, cx: &mut Context<Self>) {
        if self.blank {
            // Workspace-mode documents have no base archive to test; their
            // usable verb is the export.
            return;
        }
        let DocumentState::Ready { session, .. } = &self.state else {
            return;
        };
        let password = session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .password()
            .cloned();
        let encoding = session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .name_encoding();
        let spec = task::TestJob::new(self.path.clone())
            .encoding(encoding)
            .into_spec();
        match AppServices::global(cx)
            .jobs()
            .update(cx, |jobs, cx| jobs.submit(spec, password.as_ref(), cx))
        {
            Ok(_) => log::info!("test job submitted for {}", self.path.display()),
            // The gate covered the open; the engine dying since is a race the
            // user sees here (G9) — the toast announces the refusal, the log
            // keeps the detail.
            Err(app_services::SubmitError::EngineUnavailable) => {
                log::warn!("test refused: engine unavailable");
                self.announce_toast(
                    Toast::new("测试被拒")
                        .body("归档引擎不可用。")
                        .severity(Severity::Warning),
                    cx,
                );
            }
        }
    }

    /// The shell's extract verb for this document (f5 / toolbar): opens the
    /// extract dialog pre-filled with the selection, or the whole archive.
    pub(crate) fn open_extract(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let DocumentState::Ready { session, .. } = &self.state else {
            return;
        };
        if self.blank {
            // A workspace-mode document has no base archive to extract.
            return;
        }
        // The password the archive opened with rides out-of-band to the
        // submit call (ADR-0003): the dialog never asks twice for it.
        let password = {
            let session = session
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            session.password().cloned()
        };
        let encoding = session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .name_encoding();
        extract_ui::open_for(
            self.path.clone(),
            self.selection.clone(),
            encoding,
            password,
            window,
            cx,
        );
    }

    /// Begins a commit: maps the changeset to engine ops without touching
    /// the engine, submits one `Update` job carrying the whole batch, and
    /// watches it. `Ok(None)` — nothing dirty; `Ok(Some(answer))` — the
    /// reply the pane's save task awaits. A refusal is announced over the
    /// toast hub as well as returned.
    fn begin_commit(
        &mut self,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<Option<channel::Receiver<anyhow::Result<()>>>> {
        if self.blank {
            return Err(anyhow::anyhow!("空白工作区用「导出…」写出，不走提交"));
        }
        let DocumentState::Ready { session, .. } = &self.state else {
            return Ok(None);
        };
        // ADR-0004 决定 6: one Update job per commit. A commit already in
        // flight owns the current changeset — replaying it from the stale
        // pre-rewrite index would resubmit the same ops twice, so a second
        // trigger folds into the running job's answer instead of submitting.
        if !self.pending_commits.is_empty() {
            let answer = self.pending_commits[0].answer_channel();
            return Ok(Some(answer));
        }
        // A failed/cancelled rewrite leaves entry indices stale. Re-list in
        // the background before preparing ops; the pane's save task awaits
        // the returned channel either way.
        let needs_refresh = session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .needs_index_refresh();
        if needs_refresh {
            return self.begin_commit_after_index_refresh(session.clone(), cx);
        }
        let prepared = {
            let mut session = session
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            session
                .prepare_commit()
                .map_err(|error| anyhow::anyhow!("提交准备失败：{error}"))
        };
        let prepared = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                self.refuse_commit_toast(&error, cx);
                return Err(error);
            }
        };
        let Some((changeset, ops)) = prepared else {
            return Ok(None);
        };
        let password = session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .password()
            .cloned();
        let encoding = session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .name_encoding();
        let spec = task::UpdateJob::new(self.path.clone(), ops)
            .encoding(encoding)
            .into_spec();
        let job = match AppServices::global(cx)
            .jobs()
            .update(cx, |jobs, cx| jobs.submit(spec, password.as_ref(), cx))
        {
            Ok(job) => job,
            Err(_) => {
                let error = anyhow::anyhow!("归档引擎不可用，无法提交");
                self.refuse_commit_toast(&error, cx);
                return Err(error);
            }
        };
        let (reply, answer) = channel::bounded(1);
        self._commit_subscriptions.push((
            job.entity_id(),
            cx.subscribe(&job, Self::on_commit_job_finished),
        ));
        self.pending_commits.push(PendingCommit {
            job_id: job.entity_id(),
            changeset,
            reply,
            answer: answer.clone(),
        });
        Ok(Some(answer))
    }

    /// Background half of [`Self::begin_commit`] when the session's entry
    /// indices are stale: re-list the archive without the session lock, then
    /// resume the normal commit flow.
    fn begin_commit_after_index_refresh(
        &mut self,
        session: Arc<Mutex<ArchiveSession>>,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<Option<channel::Receiver<anyhow::Result<()>>>> {
        let (reply, answer) = channel::bounded(1);
        let engine = self.engine.clone();
        let path = self.path.clone();
        cx.spawn(async move |this, cx| {
            let listed = cx
                .background_spawn(async move {
                    let (password, encoding) = {
                        let session = session
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        (session.password().cloned(), session.name_encoding())
                    };
                    engine.list(&path, password.as_ref(), encoding)
                })
                .await;
            this.update(cx, |document, cx| {
                document.finish_index_refresh(listed, reply, cx)
            })
            .ok();
        })
        // G12 one-shot: the answer channel carries the outcome to the pane's
        // save task; a dropped document fails the channel (already handled).
        .detach();
        Ok(Some(answer))
    }

    /// Lands the background re-list and continues the commit. On failure the
    /// reply carries the reason; the indices stay stale for the next attempt.
    fn finish_index_refresh(
        &mut self,
        listed: Result<bit7z_rs::ArchiveListing, bit7z_rs::ArchiveError>,
        reply: channel::Sender<anyhow::Result<()>>,
        cx: &mut Context<Self>,
    ) {
        let DocumentState::Ready { session, .. } = &self.state else {
            let _ = reply.try_send(Err(anyhow::anyhow!("提交已取消：文档已关闭")));
            return;
        };
        let refreshed = {
            let mut session = session
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match listed {
                Ok(listing) => {
                    session.reindex_from_entries(&listing.entries);
                    true
                }
                Err(error) => {
                    session.mark_indices_stale();
                    log::warn!("commit index refresh failed: {error}");
                    false
                }
            }
        };
        if !refreshed {
            let error = anyhow::anyhow!("提交准备失败：无法刷新归档索引");
            self.refuse_commit_toast(&error, cx);
            let _ = reply.try_send(Err(error));
            return;
        }

        match self.begin_commit(cx) {
            Ok(Some(answer)) => {
                cx.spawn(async move |_, _| {
                    let result = answer
                        .recv()
                        .await
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("提交任务不可达")));
                    let _ = reply.send(result).await;
                })
                // G12 one-shot: forwards the commit's answer to the caller
                // that awaited the re-list; a dropped document drops the
                // reply half (the caller reads "不可达").
                .detach();
            }
            Ok(None) => {
                let _ = reply.try_send(Ok(()));
            }
            Err(error) => {
                let _ = reply.try_send(Err(error));
            }
        }
    }

    /// The user-facing note when a commit is refused outright (ADR-0004
    /// DL4): the job pipeline reports its own job's failures, but a refusal
    /// never reaches one. In-flight refusals (a commit is already running)
    /// self-heal with the pending job's finish, so they stay quiet.
    fn refuse_commit_toast(&mut self, error: &anyhow::Error, cx: &mut Context<Self>) {
        let toast = Toast::new("提交被拒")
            .body(error.to_string())
            .severity(Severity::Warning);
        if cx.has_global::<ToastHub>() {
            push_toast_everywhere(cx, toast);
        } else {
            log::warn!("commit refused without a toast hub: {error}");
        }
    }

    /// Fires a commit without watching it (the toolbar's 提交 button; the
    /// job pipeline reports the outcome on its own).
    pub(crate) fn submit_commit(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = self.begin_commit(cx) {
            // The busy case self-heals (the in-flight job finishes); the
            // engine-dead case toasts (DL4) as the last resort.
            log::warn!("commit refused: {error}");
        }
        cx.notify();
    }

    /// Deletes every selected row through the session's changeset path and
    /// repains the explorer. Idempotent: a second run over the same rows
    /// finds nothing left to delete.
    pub(crate) fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let DocumentState::Ready {
            session, explorer, ..
        } = &self.state
        else {
            return;
        };
        let rows = explorer.read(cx).selected_rows(cx);
        let paths: Vec<String> = rows.iter().map(|row| row.path.clone()).collect();
        if paths.is_empty() {
            return;
        }
        // G10: the fs removal runs on the caller's thread with the session
        // lock released; the state record re-acquires it. Deletion through
        // the changeset path is order-free, so one background task covers
        // the whole selection.
        let session = session.clone();
        cx.spawn(async move |this, cx| {
            let staged: Vec<(String, bool)> = cx
                .background_spawn(async move {
                    paths
                        .iter()
                        .map(|path| {
                            (
                                path.clone(),
                                session::stage_delete_entry(
                                    &session.lock().unwrap_or_else(|p| p.into_inner()).work_dir(),
                                    path,
                                )
                                .unwrap_or(false),
                            )
                        })
                        .collect()
                })
                .await;
            let changed = this.update(cx, |document, cx| {
                let DocumentState::Ready { session, .. } = &document.state else {
                    return 0;
                };
                let mut session = session
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                staged
                    .iter()
                    .filter(|(path, materialized)| session.apply_delete(path, *materialized))
                    .count()
            });
            if changed.is_ok_and(|changed| changed > 0) {
                this.update(cx, |document, cx| document.after_session_change(cx))
                    .ok();
            }
        })
        // G12 one-shot: the deletion result lands via the weak handle; a
        // dropped document loses only the refresh.
        .detach();
    }

    /// Renames the first selected row (the rename dialog seeds from it and
    /// takes a flagging new path).
    pub(crate) fn open_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let DocumentState::Ready { explorer, .. } = &self.state else {
            return;
        };
        let target = explorer
            .read(cx)
            .selected_rows(cx)
            .into_iter()
            .find(|row| !row.is_directory)
            .map(|row| row.path);
        let Some(old_path) = target else {
            return;
        };
        input_dialogs::open_rename(cx.weak_entity(), old_path, window, cx);
    }

    /// Opens the folder dialog under the document's current path.
    pub(crate) fn open_new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let DocumentState::Ready { explorer, .. } = &self.state else {
            return;
        };
        let current = explorer.read(cx).current_path().to_string();
        input_dialogs::open_new_folder(cx.weak_entity(), current, window, cx);
    }

    /// Opens the hosted password dialog over this document. The shell calls
    /// it on [`DocumentEvent::NeedsPassword`] (auto-prompt after a
    /// password-retryable open failure) and the failed state's retry button
    /// uses the same path (ADR-0004 决定 2, Q5).
    pub fn open_password_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        password_dialog::open(cx.weak_entity(), window, cx);
    }

    /// Picks files and ingests each under the current path (the AddFiles
    /// action; external drops already land through the explorer's own wire).
    pub(crate) fn ingest_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let DocumentState::Ready {
            session, explorer, ..
        } = &self.state
        else {
            return;
        };
        let current = explorer.read(cx).current_path().to_string();
        let session = session.clone();
        let document = cx.weak_entity();
        let chosen = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        self._ingest_task = Some(window.spawn(cx, async move |cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let added = cx
                .background_spawn(async move {
                    let work_dir = {
                        let session = session
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        session.work_dir().to_path_buf()
                    };
                    let mut added = 0usize;
                    for path in paths {
                        let Some(name) = path.file_name() else {
                            continue;
                        };
                        let rel = if current.is_empty() {
                            name.to_string_lossy().to_string()
                        } else {
                            format!("{current}/{}", name.to_string_lossy())
                        };
                        // Copy outside the session lock; only the overlay
                        // update takes it.
                        let Ok(staged) = session::stage_ingest(&work_dir, &path, &rel) else {
                            continue;
                        };
                        let applied = {
                            let mut session = session
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            session.ingest_staged(staged).is_ok()
                        };
                        if applied {
                            added += 1;
                        }
                    }
                    added
                })
                .await;
            if added > 0 {
                document
                    .update(cx, |document, cx| document.after_session_change(cx))
                    .ok();
            }
        }));
    }

    /// The session-side effects of one rename/folder commit entry, shared by
    /// the dialogs: the session edits and the explorer repaints.
    pub(crate) fn rename_entry(&mut self, from: &str, to: &str, cx: &mut Context<Self>) {
        let DocumentState::Ready { session, .. } = &self.state else {
            return;
        };
        // G10: the work-dir move runs with the lock released; the overlay
        // record re-acquires it.
        let session = session.clone();
        let from = from.to_string();
        let to = to.to_string();
        cx.spawn(async move |this, cx| {
            let session_bg = session.clone();
            let (bg_from, bg_to) = (from.clone(), to.clone());
            let moved = cx
                .background_spawn(async move {
                    session::stage_rename_work_dir_entry(
                        &session_bg.lock().unwrap_or_else(|p| p.into_inner()).work_dir(),
                        &bg_from,
                        &bg_to,
                    )
                    .is_ok()
                })
                .await;
            if !moved {
                log::warn!("rename: work-dir move failed for {from}");
                return;
            }
            let done = this
                .update(cx, |document, cx| {
                    let DocumentState::Ready { session, .. } = &document.state else {
                        return false;
                    };
                    let mut session = session
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    session.apply_rename(&from, &to).is_ok()
                })
                .is_ok_and(|done| done);
            if done {
                this.update(cx, |document, cx| document.after_session_change(cx))
                    .ok();
            }
        })
        // G12 one-shot: the rename result lands via the weak handle.
        .detach();
    }

    pub(crate) fn create_folder(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let DocumentState::Ready { session, .. } = &self.state else {
            return;
        };
        // G10: the mkdir runs with the lock released; the record re-acquires.
        let session = session.clone();
        let rel_path = rel_path.to_string();
        let document = cx.weak_entity();
        cx.spawn(async move |this, cx| {
            let target = cx
                .background_spawn(async move {
                    session::stage_create_folder(
                        &session.lock().unwrap_or_else(|p| p.into_inner()).work_dir(),
                        &rel_path,
                    )
                })
                .await;
            let target = match target {
                Ok(target) => target,
                Err(error) => {
                    log::warn!("new folder refused: {error}");
                    return;
                }
            };
            let done = this
                .update(cx, |document, cx| {
                    let DocumentState::Ready { session, .. } = &document.state else {
                        return false;
                    };
                    session
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .apply_folder(&target);
                    true
                })
                .is_ok_and(|done| done);
            if done {
                this.update(cx, |document, cx| document.after_session_change(cx))
                    .ok();
            }
        })
        // G12 one-shot: the folder result lands via the weak handle.
        .detach();
    }

    // -----------------------------------------------------------------
    // Export (ADR-0004 DL4 / P8「工作区模式」): a blank document's edits
    // leave through one CompressItems job to a path chosen in the save
    // dialog; the format derives from the chosen extension.
    // -----------------------------------------------------------------

    /// Starts the export flow: gathers the manifest on demand, asks for the
    /// target with the save dialog, then submits one CompressItems job and
    /// awaits it. `Ctrl+S` on a blank document and the ExportWorkspace
    /// action share this. A cancelled dialog answers `Ok(())` — cancelled
    /// saves are no-ops, not failures.
    pub(crate) fn begin_export(&mut self, cx: &mut Context<Self>) -> Task<anyhow::Result<()>> {
        if !self.blank {
            return Task::ready(Err(anyhow::anyhow!("只有空白工作区可导出")));
        }
        if !matches!(self.state, DocumentState::Ready { .. }) {
            return Task::ready(Err(anyhow::anyhow!("工作区尚未就绪")));
        }
        // ADR-0004 决定 6 (same rule as commits): one export job at a time.
        // A second trigger folds into the running job's answer instead of
        // re-submitting the manifest while the first job is rewriting.
        if !self.pending_exports.is_empty() {
            let answer = self.pending_exports[0].answer_channel();
            return cx.background_spawn(async move {
                answer
                    .recv()
                    .await
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("导出任务不可达")))
            });
        }
        let ready = self.export_manifest_is_nonempty(cx);
        if !ready {
            let toast = Toast::new("工作区为空")
                .body("添加条目后再导出。")
                .severity(Severity::Warning);
            self.announce_toast(toast, cx);
            return Task::ready(Err(anyhow::anyhow!("工作区为空，无可导出条目")));
        }
        let (reply, answer) = channel::bounded(1);
        let chosen = cx.prompt_for_new_path(std::path::Path::new(""), None);
        let pane_answer = answer.clone();
        cx.spawn(async move |this, cx| {
            let picked = chosen
                .await
                .unwrap_or(Err(anyhow::anyhow!("选择目标时取消")));
            this.update(cx, |document, cx| {
                document.receive_export_path(picked, reply, pane_answer, cx);
            })
            .ok();
        })
        // G12 one-shot: the dialog answer lands via the weak handle; a
        // dropped document cancels the dialog for good.
        .detach();
        cx.background_spawn(async move {
            answer
                .recv()
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("导出任务不可达")))
        })
    }

    /// The manifest probe for the empty-workspace veto (kept out of
    /// `begin_export`'s Task so the veto toasts before any dialog).
    fn export_manifest_is_nonempty(&mut self, _cx: &mut Context<Self>) -> bool {
        let DocumentState::Ready { session, .. } = &self.state else {
            return false;
        };
        let manifest = session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .export_manifest();
        !manifest.is_empty()
    }

    /// Fires the export without awaiting it: the job pipeline reports the
    /// outcome through toasts on its own.
    pub(crate) fn submit_export(&mut self, cx: &mut Context<Self>) {
        // Refusals toast and return their Task in begin_export; the
        // submitted job pipeline announces its own outcome.
        // G12 one-shot: the export trigger starts the flow (its answer
        // travels through the pane's save task via the channels inside).
        self.begin_export(cx).detach();
        cx.notify();
    }

    /// A picked path turns into one CompressItems job; blank cancellation
    /// replies `Ok` so a save prompt closes quietly.
    pub(crate) fn receive_export_path(
        &mut self,
        picked: anyhow::Result<Option<std::path::PathBuf>>,
        reply: channel::Sender<anyhow::Result<()>>,
        answer: channel::Receiver<anyhow::Result<()>>,
        cx: &mut Context<Self>,
    ) {
        let Ok(picked) = picked else {
            // A failed dialog is a failed save from the pane's view.
            let _ = reply.try_send(Err(picked.unwrap_err()));
            return;
        };
        let Some(target) = picked else {
            let _ = reply.try_send(Ok(()));
            return;
        };
        let manifest = {
            let DocumentState::Ready { session, .. } = &self.state else {
                let _ = reply.try_send(Err(anyhow::anyhow!("工作区未就绪")));
                return;
            };
            session
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .export_manifest()
        };
        if manifest.is_empty() {
            self.announce_toast(
                Toast::new("工作区为空")
                    .body("添加条目后再导出。")
                    .severity(Severity::Warning),
                cx,
            );
            let _ = reply.try_send(Err(anyhow::anyhow!("工作区为空，无可导出条目")));
            return;
        }
        let format = export_format(&target);
        let spec = task::CompressItemsJob::new(&target)
            .items(manifest)
            .format(format)
            .into_spec();
        let Ok(spec) = spec else {
            // CompressItems' veto — the manifest was re-checked above, so
            // this is a builder invariant break, not a user error.
            let _ = reply.try_send(Err(anyhow::anyhow!("导出清单为空")));
            return;
        };
        let job = match AppServices::global(cx)
            .jobs()
            .update(cx, |jobs, cx| jobs.submit(spec, None, cx))
        {
            Ok(job) => job,
            Err(_) => {
                let error = anyhow::anyhow!("归档引擎不可用，无法导出");
                self.refuse_commit_toast(&error, cx);
                let _ = reply.try_send(Err(error));
                return;
            }
        };
        let job_id = job.entity_id();
        self._export_subscriptions
            .push((job_id, cx.subscribe(&job, Self::on_export_job_finished)));
        self.pending_exports.push(PendingExport { job_id, reply, answer });
        cx.notify();
    }

    fn on_export_job_finished(
        &mut self,
        job: Entity<Job>,
        event: &JobEvent,
        cx: &mut Context<Self>,
    ) {
        let outcome = match event {
            JobEvent::Finished(outcome) => outcome,
        };
        let Some(index) = self
            .pending_exports
            .iter()
            .position(|pending| pending.job_id == job.entity_id())
        else {
            return;
        };
        let pending = self.pending_exports.remove(index);
        // Retire the subscription after the handler returns.
        let this = cx.weak_entity();
        let retired = job.entity_id();
        cx.defer(move |cx| {
            this.update(cx, |document, _| {
                document
                    ._export_subscriptions
                    .retain(|(id, _)| *id != retired);
            })
            .ok();
        });
        let text = match outcome {
            JobOutcome::Succeeded => Ok(()),
            JobOutcome::Cancelled => Err(anyhow::anyhow!("导出已取消")),
            JobOutcome::Failed(kind, message) => {
                let class = failure_text_from(*kind);
                Err(anyhow::anyhow!(
                    "{}",
                    if class.is_empty() {
                        format!("导出失败：{message}")
                    } else {
                        format!("导出失败：{class}：{message}")
                    }
                ))
            }
        };
        let _ = pending.reply.try_send(text);
    }

    /// The toast the hub-keeping flows (empty workspace, engine dead)
    /// announce; without a hub the line falls back to the log.
    fn announce_toast(&mut self, toast: Toast, cx: &mut Context<Self>) {
        if cx.has_global::<ToastHub>() {
            push_toast_everywhere(cx, toast);
        } else {
            log::debug!("toast without a hub installed");
        }
    }

    fn on_commit_job_finished(
        &mut self,
        job: Entity<Job>,
        event: &JobEvent,
        cx: &mut Context<Self>,
    ) {
        let outcome = match event {
            JobEvent::Finished(outcome) => outcome,
        };
        let Some(index) = self
            .pending_commits
            .iter()
            .position(|pending| pending.job_id == job.entity_id())
        else {
            return;
        };
        let pending = self.pending_commits.remove(index);
        // Retire this job's subscription after the handler returns.
        let this = cx.weak_entity();
        let retired = job.entity_id();
        cx.defer(move |cx| {
            this.update(cx, |document, _| {
                document
                    ._commit_subscriptions
                    .retain(|(id, _)| *id != retired);
            })
            .ok();
        });
        match outcome {
            JobOutcome::Succeeded => {
                let DocumentState::Ready { session, .. } = &self.state else {
                    let _ = pending.reply.try_send(Ok(()));
                    return;
                };
                let session = session.clone();
                let engine = self.engine.clone();
                let reply = pending.reply;
                let changeset = pending.changeset;
                cx.spawn(async move |this, cx| {
                    let folded = cx
                        .background_spawn(async move {
                            // Fold under a short lock; the engine re-list runs
                            // outside it so UI readers never wait on archive IO.
                            {
                                let mut session = session
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                session.apply_committed(&changeset);
                            }
                            let (archive, password, encoding) = {
                                let session = session
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                (
                                    session.archive_path().to_path_buf(),
                                    session.password().cloned(),
                                    session.name_encoding(),
                                )
                            };
                            let listed = engine.list(&archive, password.as_ref(), encoding);
                            match listed {
                                Ok(listing) => {
                                    let mut session = session
                                        .lock()
                                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                                    session.reindex_from_entries(&listing.entries);
                                    Ok(())
                                }
                                Err(error) => {
                                    let mut session = session
                                        .lock()
                                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                                    session.mark_indices_stale();
                                    Err(session::SessionError::IndexRefreshFailed(error))
                                }
                            }
                        })
                        .await;
                    let folded_ok = folded.is_ok();
                    let _ = reply
                        .send(folded.map_err(|error| anyhow::anyhow!("提交收尾失败：{error}")))
                        .await;
                    if folded_ok {
                        // Detached one-shot: the reply already carries the
                        // pane's answer; this hop only refreshes the document's
                        // own surfaces. Dropping the entity is a normal no-op.
                        this.update(cx, |document, cx| document.after_session_change(cx))
                            .ok();
                    }
                })
                .detach();
            }
            JobOutcome::Cancelled => {
                // Update is one engine call — cancellation takes effect at
                // its boundaries; a half-rewritten archive still needs the
                // index refresh.
                if let Some(session) = self.session() {
                    session
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .mark_indices_stale();
                }
                let _ = pending.reply.try_send(Err(anyhow::anyhow!("提交已取消")));
            }
            JobOutcome::Failed(kind, message) => {
                if let Some(session) = self.session() {
                    session
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .mark_indices_stale();
                }
                let class = failure_text_from(*kind);
                let text = if class.is_empty() {
                    format!("提交失败：{message}")
                } else {
                    format!("提交失败：{class}：{message}")
                };
                let _ = pending.reply.try_send(Err(anyhow::anyhow!("{text}")));
            }
        }
    }

    fn on_test_action(
        &mut self,
        _: &TestActiveArchive,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.submit_test(cx);
    }

    fn on_delete_action(
        &mut self,
        _: &DeleteSelected,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.delete_selected(cx);
    }

    fn on_rename_action(&mut self, _: &RenameEntry, window: &mut Window, cx: &mut Context<Self>) {
        self.open_rename(window, cx);
    }

    fn on_new_folder_action(&mut self, _: &NewFolder, window: &mut Window, cx: &mut Context<Self>) {
        self.open_new_folder(window, cx);
    }

    fn on_add_files_action(&mut self, _: &AddFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.ingest_picked(window, cx);
    }

    fn on_export_action(
        &mut self,
        _: &app_action::ExportWorkspace,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.blank {
            self.submit_export(cx);
        }
    }

    fn on_extract_action(
        &mut self,
        _: &ExtractSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_extract(window, cx);
    }

    fn on_properties_action(
        &mut self,
        _: &app_action::ShowProperties,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.state, DocumentState::Ready { .. }) {
            return;
        }
        properties::open(self, cx);
    }

    fn spawn_watcher(&mut self, cx: &mut Context<Self>) {
        if cfg!(any(test, feature = "test-support")) {
            // An endless timer loop cannot coexist with `run_until_parked`
            // (ADR-0003 测试策略); watcher driving is exercised by the
            // session crate's own tests.
            return;
        }
        self._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                if this
                    .update(cx, |document, cx| document.poll_session(cx))
                    .is_err()
                {
                    return;
                }
            }
        }));
    }

    fn on_explorer_event(
        &mut self,
        explorer: Entity<ArchiveExplorer>,
        event: &ExplorerEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            // The breadcrumb segment re-renders off the document's notify.
            ExplorerEvent::Navigated(_) => self.transitioned(cx),
            ExplorerEvent::Activated(index) => {
                let DocumentState::Ready { explorer, .. } = &self.state else {
                    return;
                };
                let row = explorer.read(cx).rows(cx).get(*index).cloned();
                let row_is_directory = row.as_ref().is_some_and(|row| row.is_directory);
                if row_is_directory {
                    let row = row.expect("directory checked");
                    explorer.update(cx, |explorer, cx| explorer.navigate(&row.path, cx));
                }
                // A file activation no longer previews inside the document:
                // the workspace's preview panel rides these events itself
                // and asks here when it is on duty.
            }
            ExplorerEvent::SelectionChanged(selected) => {
                let rows = explorer.read(cx).rows(cx);
                let next = Self::track_selection(rows, selected);
                if next != self.selection {
                    self.selection = next;
                    cx.emit(DocumentEvent::SelectionChanged);
                    cx.notify();
                }
            }
            ExplorerEvent::Command(command) => match command {
                // The delete command is dialog-less: do it directly — the
                // action path (DeleteSelected) funnels to the same op, and
                // deleting twice over the same rows is a no-op.
                explorer::explorer::ExplorerCommand::Delete => self.delete_selected(cx),
                // Rename needs a window (the dialog); the keymap's f2 and
                // the row menu dispatch the RenameEntry action instead,
                // which this same subtree answers with a window.
                explorer::explorer::ExplorerCommand::Rename => {}
            },
        }
    }

    /// The selected rows while the document is browsable: the properties
    /// surface and the preview panel pick their targets from here. Empty
    /// while the document is not ready.
    pub fn selection_rows(&self, cx: &App) -> Vec<explorer::model::EntryRow> {
        match &self.state {
            DocumentState::Ready { explorer, .. } => explorer.read(cx).selected_rows(cx),
            _ => Vec::new(),
        }
    }

    // -----------------------------------------------------------------
    // Owner-only internals. These intents and readers are how other
    // components (toolbar, panels, dialogs) touch the document: through
    // the document's own face, never through its nested entities or
    // fields — one component never drives another's children (review
    // ruling 2026-11-05).
    // -----------------------------------------------------------------

    /// Navigation intent: the document drives its own explorer; other
    /// components never hold the explorer entity.
    pub fn navigate_to(&mut self, path: &str, cx: &mut Context<Self>) {
        let DocumentState::Ready { explorer, .. } = &self.state else {
            return;
        };
        let explorer = explorer.clone();
        explorer.update(cx, |explorer, cx| explorer.navigate(path, cx));
    }

    /// The navigate-up intent, routed the same one hop.
    pub fn navigate_up(&mut self, cx: &mut Context<Self>) {
        let DocumentState::Ready { explorer, .. } = &self.state else {
            return;
        };
        let explorer = explorer.clone();
        explorer.update(cx, |explorer, cx| explorer.navigate_up(cx));
    }

    /// The current directory's archive path (the breadcrumb data); empty
    /// while the document is not browsable.
    pub fn current_dir_path(&self, cx: &App) -> String {
        match &self.state {
            DocumentState::Ready { explorer, .. } => explorer.read(cx).current_path().to_string(),
            _ => String::new(),
        }
    }

    /// The change list's rows (reader: the panel never locks the session
    /// itself). Empty while the document is not browsable.
    pub fn change_rows(&self, _cx: &App) -> Vec<session::ChangeEntry> {
        if !matches!(self.state, DocumentState::Ready { .. }) {
            return Vec::new();
        }
        self.session_snapshot.changes.clone()
    }

    /// The archive-level brief the properties page shows: entry count and
    /// whether a password rides the session — the password itself never
    /// crosses (红线). `None` before the document is ready.
    pub fn archive_brief(&self, _cx: &App) -> Option<(usize, bool)> {
        if !matches!(self.state, DocumentState::Ready { .. }) {
            return None;
        }
        Some((
            self.session_snapshot.entry_count,
            self.session_snapshot.has_password,
        ))
    }

    /// The engine handle for same-crate surfaces that build one-shot
    /// queries (the properties page); the document remains its owner.
    pub(crate) fn engine_handle(&self) -> Arc<dyn bit7z_rs::ArchiveEngine> {
        self.engine.clone()
    }

    /// The current preview body the dock panel renders; `None` before the
    /// first request.
    pub fn preview(&self) -> Option<&preview::Preview> {
        self.preview.as_ref()
    }

    /// The archive-level comment's load state (the toolbar reads it).
    pub(crate) fn comment(&self) -> &comment::CommentState {
        &self.comment
    }

    /// Opens the hosted comment viewer (the toolbar's 注释 button).
    pub(crate) fn open_comment_viewer(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.comment.value() {
            comment::open_viewer(text.clone(), cx);
        }
    }

    // -----------------------------------------------------------------
    // Preview pipeline (ADR-0004 DL4): the workspace's preview panel asks
    // here on selection changes (when its dock is open); the document owns
    // the engine/session side — extraction through the engine port, the
    // newest-generation-wins race, and the finished-preview LRU.
    // -----------------------------------------------------------------

    /// Loads the row's preview. A repeat request over the same entry is a
    /// no-op; a known entry comes from the LRU; a new one loads in the
    /// background (the newest load wins the pipeline).
    pub fn show_preview(&mut self, row: explorer::model::EntryRow, cx: &mut Context<Self>) {
        if row.is_directory || row.path.is_empty() {
            return;
        }
        if let Some(cur) = &self.preview
            && cur.path() == row.path
            && !matches!(cur.step(), preview::PreviewStep::Loading)
        {
            return;
        }
        if let Some(hit) = self.preview_cache.hit(&row.path) {
            self.preview = Some(hit);
            cx.emit(DocumentEvent::PreviewChanged);
            cx.notify();
            return;
        }
        // Oversized entries do not load at all (spec: pictures 5 MB).
        if row.size > 5 * 1024 * 1024 {
            self.preview = Some(preview::Preview::new(
                row.path.clone(),
                preview::PreviewStep::Message("文件超过 5 MB，不进行预览。".into()),
            ));
            cx.emit(DocumentEvent::PreviewChanged);
            cx.notify();
            return;
        }
        self.preview = Some(preview::Preview::new(row.path.clone(), preview::PreviewStep::Loading));
        self.preview_generation += 1;
        cx.emit(DocumentEvent::PreviewChanged);
        cx.notify();
        let generation = self.preview_generation;
        let engine = self.engine.clone();
        let archive = self.path.clone();
        let index = row.index;
        let target = row.path.clone();
        let Some(session) = self.session().cloned() else {
            return;
        };
        let password;
        {
            let guarded = session
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            password = guarded.password().cloned();
        }
        let raw = cx.background_spawn(async move {
            let loaded = match index {
                Some(index) => engine
                    .extract_to_buffer(&archive, index, password.as_ref())
                    .map_err(|error| error.to_string()),
                // An entry that has no archive index yet (added, uncommitted)
                // reads straight out of the working directory; the file read
                // happens outside the session lock.
                None => {
                    let work_dir = {
                        let session = session
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        session.work_dir().to_path_buf()
                    };
                    session::read_work_file(&work_dir, &target)
                        .map_err(|error| error.to_string())
                }
            };
            preview::Preview::new(target, preview::classify(loaded))
        });
        cx.spawn(async move |this, cx| {
            let loaded = raw.await;
            this.update(cx, |document, cx| {
                document.on_preview_loaded(generation, loaded, cx);
            })
            .ok();
        })
        // G12 one-shot: the stale-generation guard lives in
        // `on_preview_loaded`; a dropped document cancels the landing.
        .detach();
    }

    /// Lands a preview load: the newest generation repaints the strip,
    /// every finished landing goes into the LRU.
    pub(crate) fn on_preview_loaded(
        &mut self,
        generation: u64,
        loaded: preview::Preview,
        cx: &mut Context<Self>,
    ) {
        if matches!(loaded.step(), preview::PreviewStep::Loading) {
            return;
        }
        // The LRU takes every finished landing, even a stale one: a repeated
        // selection can still be served from it.
        self.preview_cache.put(loaded.clone());
        if generation != self.preview_generation {
            return;
        }
        // Only the current request may replace the visible body. A close or
        // a newer selection leaves a different path here and the landing is
        // cache-only.
        if let Some(cur) = &self.preview
            && cur.path() == loaded.path()
        {
            self.preview = Some(loaded);
            cx.emit(DocumentEvent::PreviewChanged);
            cx.notify();
        }
    }

    /// Announces a structural change to the pane (tab text, breadcrumbs) and
    /// repaints. Preview updates travel through their own `PreviewChanged`
    /// event from the preview pipeline.
    fn transitioned(&mut self, cx: &mut Context<Self>) {
        cx.emit(DocumentEvent::StateChanged);
        cx.notify();
    }

    fn encoding_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.encoding_is_ambiguous() {
            return None;
        }
        let label = self
            .encoding_label()
            .unwrap_or_else(|| "文件名编码".into());
        let select = {
            let this = cx.weak_entity();
            Button::new("document-encoding-select", "选择编码…").on_click(
                move |_, window, cx| {
                    this.update(cx, |document, cx| {
                        document.open_encoding_dialog(window, cx);
                    })
                    .ok();
                },
            )
        };
        let dismiss = {
            let this = cx.weak_entity();
            Button::new("document-encoding-dismiss", "忽略").on_click(move |_, _, cx| {
                this.update(cx, |document, cx| document.dismiss_encoding_banner(cx))
                    .ok();
            })
        };
        Some(
            h_flex()
                .gap_2()
                .items_center()
                .px_3()
                .py_2()
                .child(Caption::new(format!(
                    "{label}：自动识别置信度低，条目名可能显示错误。"
                )))
                .child(select)
                .child(dismiss)
                .into_any_element(),
        )
    }

    fn render_ready(
        &mut self,
        explorer: &Entity<ArchiveExplorer>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let banner = self.encoding_banner(cx);
        gpui_kit::component::v_flex()
            .size_full()
            .min_h_0()
            .flex_1()
            // The address bar is its own row: below the pane's tab strip,
            // above the file browser (file table + the tree sidebar this
            // pane hosts; the docks beside it keep their own chrome).
            .children(self.address_bar.clone())
            .children(banner)
            .child(div().flex_1().min_h_0().child(explorer.clone()))
    }

    fn render_failed(&mut self, failure: &OpenFailure, cx: &mut Context<Self>) -> impl IntoElement {
        let retry = {
            let this = cx.weak_entity();
            Button::new("document-password-retry", "输入密码…").on_click(move |_, window, cx| {
                if let Some(document) = this.upgrade() {
                    document.update(cx, |document, cx| {
                        document.open_password_prompt(window, cx)
                    });
                }
            })
        };
        let retry_again = {
            let this = cx.weak_entity();
            Button::new("document-retry", "重试").on_click(move |_, _, cx| {
                this.update(cx, |document, cx| {
                    let policy = document.encoding_policy;
                    document.start_open(None, policy, cx)
                })
                .ok();
            })
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(
                EmptyState::new("document-failed", IconName::CircleX, "无法打开")
                    .body(failure.text()),
            )
            .children(failure.is_password_retryable().then(|| retry))
            .children((!failure.is_password_retryable()).then(|| retry_again))
    }

    fn render_loading(&self) -> impl IntoElement {
        let name = display_name(&self.path);
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(Caption::new(format!("正在打开 {name}…")))
            .child(
                div()
                    .w_48()
                    .child(ProgressBar::indeterminate("document-loading")),
            )
    }
}

impl Focusable for ArchiveDocument {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Item for ArchiveDocument {
    type Event = DocumentEvent;

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        if self.blank {
            "新建工作区".into()
        } else {
            display_name(&self.path)
        }
    }

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
        match event {
            DocumentEvent::StateChanged => {
                f(ItemEvent::UpdateTab);
                f(ItemEvent::UpdateBreadcrumbs);
            }
            // The tab still shows its failed state; the shell hears the
            // raw event and opens the password dialog in its window.
            DocumentEvent::NeedsPassword => {
                f(ItemEvent::UpdateTab);
            }
            // PreviewChanged/SelectionChanged are only relevant to the
            // preview dock panel; the item layer doesn't need to react.
            DocumentEvent::PreviewChanged | DocumentEvent::SelectionChanged => {}
        }
    }

    fn workspace_path(&self, _cx: &App) -> Option<workspace_core::WorkspacePath> {
        None
    }

    fn is_dirty(&self, _cx: &App) -> bool {
        matches!(self.state, DocumentState::Ready { .. }) && self.session_snapshot.dirty
    }

    fn can_save(&self, cx: &App) -> bool {
        self.is_dirty(cx)
    }

    // The pane's save turns into one Update job; the answer travels back
    // through the commit's reply channel. A refusal toasts in this window
    // (the keybinding path reaches a model without UI of its own).
    fn save(
        &mut self,
        _model: Box<dyn workspace_core::ModelHandle>,
        _options: SaveOptions,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        if self.blank {
            // Ctrl+S on a workspace-mode document runs the export flow.
            return self.begin_export(cx);
        }
        match self.begin_commit(cx) {
            Ok(Some(answer)) => cx.background_spawn(async move {
                answer
                    .recv()
                    .await
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("提交任务不可达")))
            }),
            Ok(None) => Task::ready(Ok(())),
            Err(error) => Task::ready(Err(error)),
        }
    }

    fn save_as(
        &mut self,
        _model: Box<dyn workspace_core::ModelHandle>,
        _path: workspace_core::WorkspacePath,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        Task::ready(Err(anyhow::anyhow!("提交走作业缝，随 DL3 落地")))
    }

    fn can_split(&self) -> bool {
        true
    }

    /// A split shows the same archive through a fresh explorer — the session
    /// is shared, edits stay single-source.
    fn clone_on_split(
        &self,
        _workspace_id: Option<workspace_core::WorkspaceId>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<Entity<Self>>> {
        let engine = self.engine.clone();
        let path = self.path.clone();
        let document = cx.new(|cx| {
            let mut clone = Self {
                path: path.clone(),
                blank: self.blank,
                engine,
                state: match &self.state {
                    DocumentState::Ready { session, .. } => DocumentState::Ready {
                        session: session.clone(),
                        explorer: cx.new(|cx| {
                            let mut explorer = ArchiveExplorer::new(cx);
                            explorer.set_session(session.clone(), cx);
                            explorer
                        }),
                    },
                    DocumentState::Loading | DocumentState::Failed { .. } => DocumentState::Loading,
                },
                session_snapshot: Default::default(),
                encoding_policy: self.encoding_policy,
                name_decoding: self.name_decoding,
                encoding_banner_dismissed: self.encoding_banner_dismissed,
                selection: self.selection.clone(),
                sessions: self.sessions.clone(),
                // The clone shares the session and rides on the same
                // registry entry; both drops removing it is idempotent.
                registered_session: self.registered_session,
                preview: self.preview.clone(),
                preview_cache: preview::PreviewCache::default(),
                preview_generation: 0,
                comment: self.comment.clone(),
                comment_generation: 0,
                address_bar: None,
                pending_commits: Vec::new(),
                pending_exports: Vec::new(),
                _commit_subscriptions: Vec::new(),
                _export_subscriptions: Vec::new(),
                focus: cx.focus_handle(),
                _open_task: None,
                _ingest_task: None,
                _poll: None,
                _subscriptions: Vec::new(),
            };
            if let Some(explorer) = clone.explorer() {
                clone
                    ._subscriptions
                    .push(cx.subscribe(explorer, Self::on_explorer_event));
                // The clone drives its own pump — a shared session still
                // needs every view polling it (ADR-0004 决定 3).
                clone.spawn_watcher(cx);
            } else {
                let policy = clone.encoding_policy;
                clone.start_open(None, policy, cx);
            }
            clone
        });
        if document.read(cx).explorer().is_some() {
            let this = document.clone();
            document.update(cx, |document, cx| {
                document.address_bar =
                    Some(cx.new(|cx| address_bar::DocumentAddressBar::new(this, cx)));
            });
        }
        Task::ready(Some(document))
    }
}

impl Render for ArchiveDocument {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.state {
            DocumentState::Ready { explorer, .. } => {
                self.render_ready(&explorer.clone(), cx).into_any_element()
            }
            DocumentState::Failed { failure } => {
                let failure = failure.clone();
                self.render_failed(&failure, cx).into_any_element()
            }
            DocumentState::Loading => self.render_loading().into_any_element(),
        };
        // The document commands' key context (keymap.rs binds f5/alt-t under
        // "Workspace", stamped here) and their dispatch path: the focused
        // explorer sits inside this subtree.
        div()
            .key_context(app_action::WORKSPACE_KEY_CONTEXT)
            .size_full()
            .on_action(cx.listener(Self::on_test_action))
            .on_action(cx.listener(Self::on_extract_action))
            .on_action(cx.listener(Self::on_delete_action))
            .on_action(cx.listener(Self::on_rename_action))
            .on_action(cx.listener(Self::on_new_folder_action))
            .on_action(cx.listener(Self::on_add_files_action))
            .on_action(cx.listener(Self::on_export_action))
            .on_action(cx.listener(Self::on_properties_action))
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_services::{ArchiveAvailability, JobOutcome, JobPhase};
    use bit7z_rs::{
        ArchiveEngine, ArchiveEntry, ArchiveEntryBuilder, ArchiveError, CompressOptions, EngineOp,
        ExtractOptions, TestResult,
    };
    use std::cell::Cell;
    use std::path::Path as StdPath;
    use std::rc::Rc;

    enum Mode {
        /// Lists two entries, no password involved.
        Instant,
        /// Lists only with the right password; WrongPassword otherwise.
        NeedsPassword,
        /// Never opens.
        Broken,
    }

    struct MockEngine {
        mode: Mode,
    }

    fn png_bytes() -> &'static [u8] {
        // The eight-byte PNG signature is all `image::guess_format` needs.
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\n"
    }

    fn entries() -> Vec<ArchiveEntry> {
        vec![
            ArchiveEntryBuilder::new(0, "a.txt", "a.txt").build(),
            ArchiveEntryBuilder::new(1, "b.txt", "b.txt").build(),
        ]
    }

    impl ArchiveEngine for MockEngine {
        fn list(
            &self,
            _path: &StdPath,
            password: Option<&Password>,
            _encoding: bit7z_rs::NameEncoding,
        ) -> Result<bit7z_rs::ArchiveListing, ArchiveError> {
            match self.mode {
                Mode::Instant => Ok(bit7z_rs::ArchiveListing {
                    entries: entries(),
                    decoding: None,
                }),
                Mode::NeedsPassword => {
                    if password.is_some_and(|password| password.as_str() == "pw") {
                        Ok(bit7z_rs::ArchiveListing {
                            entries: entries(),
                            decoding: None,
                        })
                    } else {
                        Err(ArchiveError::WrongPassword)
                    }
                }
                Mode::Broken => Err(ArchiveError::OpenFailed("boom".into())),
            }
        }

        fn archive_comment(
            &self,
            _: &StdPath,
            _: Option<&Password>,
        ) -> Result<Option<String>, ArchiveError> {
            Ok(None)
        }

        fn extract(
            &self,
            _: &StdPath,
            _: &[u32],
            _: &StdPath,
            _: Option<&Password>,
            _: &ExtractOptions,
        ) -> Result<(), ArchiveError> {
            Err(ArchiveError::UnsupportedOperation("mock".into()))
        }

        fn extract_to_buffer(
            &self,
            _: &StdPath,
            index: u32,
            _: Option<&Password>,
        ) -> Result<Vec<u8>, ArchiveError> {
            match self.mode {
                Mode::Instant => Ok(format!("prebatim of entry {index}").into_bytes()),
                _ => Err(ArchiveError::UnsupportedOperation("mock".into())),
            }
        }

        fn test(&self, _: &StdPath, _: Option<&Password>) -> Result<TestResult, ArchiveError> {
            Ok(TestResult {
                all_ok: true,
                total: 2,
                failed_count: 0,
                errors: Vec::new(),
            })
        }

        fn compress(
            &self,
            _: &[PathBuf],
            _: &StdPath,
            _: &CompressOptions,
        ) -> Result<(), ArchiveError> {
            Err(ArchiveError::UnsupportedOperation("mock".into()))
        }

        fn compress_items(
            &self,
            _: &[(PathBuf, String)],
            _: &StdPath,
            _: &CompressOptions,
        ) -> Result<(), ArchiveError> {
            match self.mode {
                Mode::Instant => Ok(()),
                _ => Err(ArchiveError::UnsupportedOperation("mock".into())),
            }
        }

        fn update(
            &self,
            _: &StdPath,
            _: &[EngineOp],
            _: Option<&Password>,
            _: bit7z_rs::NameEncoding,
        ) -> Result<(), ArchiveError> {
            Ok(())
        }

        fn is_encrypted(&self, _: &StdPath) -> Result<bool, ArchiveError> {
            Ok(false)
        }

        fn is_header_encrypted(&self, _: &StdPath) -> Result<bool, ArchiveError> {
            Ok(false)
        }
    }

    /// The open path carries no timers, so `run_until_parked` alone usually
    /// settles it; the round-over keeps real worker threads honest.
    fn advance_until(cx: &mut gpui::TestAppContext, done: impl Fn(&mut App) -> bool) {
        for _ in 0..10_000 {
            cx.run_until_parked();
            if cx.update(|cx| done(cx)) {
                return;
            }
            cx.executor().advance_clock(POLL_INTERVAL);
        }
        eprintln!("DIAG advance_until exhausted");
        panic!("the document never reached its expected state");
    }

    /// The preview setting is a real settings key, so the store must stand
    /// before any preview path can read it. Memory-backed (no disk); keys
    /// default, preview auto show off — the opt-in state.
    fn install_settings_for_test(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            if cx.try_global::<settings::SettingsStore>().is_none() {
                settings::init_with_backend(
                    Arc::new(settings::MemBackend::new(std::collections::BTreeMap::new())),
                    cx,
                );
            }
        });
    }

    fn settled_document(
        cx: &mut gpui::TestAppContext,
        path: &str,
        mode: Mode,
    ) -> Entity<ArchiveDocument> {
        install_settings_for_test(cx);
        let document = cx.update(|cx| {
            ArchiveDocument::open(PathBuf::from(path), Arc::new(MockEngine { mode }), cx)
        });
        advance_until(cx, |cx| {
            let document = document.read(cx);
            !document.status_summary(cx).contains("正在打开")
        });
        document
    }

    #[gpui::test]
    fn open_reaches_ready(cx: &mut gpui::TestAppContext) {
        let document = settled_document(cx, "C:/a.7z", Mode::Instant);
        cx.update(|cx| {
            let document = document.read(cx);
            assert_eq!(document.archive_path(), Path::new("C:/a.7z"));
            assert!(document.status_summary(cx).contains("个条目"));
            assert!(document.explorer().is_some());
            // Nothing edited yet — a clean document cannot save.
            assert!(!document.is_dirty(cx));
            assert!(!document.can_save(cx));
        });
    }

    #[gpui::test]
    fn wrong_password_lands_failed_then_retry_reaches_ready(cx: &mut gpui::TestAppContext) {
        let document = settled_document(cx, "C:/enc.7z", Mode::NeedsPassword);
        cx.update(|cx| {
            assert!(document.read(cx).status_summary(cx).contains("需要密码"));
            assert!(document.read(cx).explorer().is_none());
        });

        // A wrong password lands back in Failed.
        cx.update(|cx| {
            document.update(cx, |document, cx| {
                document.retry_with_password(Password::new("wrong"), cx);
            });
        });
        advance_until(cx, |cx| {
            document.read(cx).status_summary(cx).contains("需要密码")
        });

        // The right one opens.
        cx.update(|cx| {
            document.update(cx, |document, cx| {
                document.retry_with_password(Password::new("pw"), cx);
            });
        });
        advance_until(cx, |cx| document.read(cx).explorer().is_some());
    }

    /// The auto-prompt (ADR-0004 决定 2): a password-retryable open failure
    /// announces `NeedsPassword`; a non-retryable one does not. The shell
    /// opens the dialog on this event; the announcement must therefore
    /// survive the background open task's own flush.
    #[gpui::test]
    fn password_failure_announces_needs_password(cx: &mut gpui::TestAppContext) {
        install_settings_for_test(cx);
        let plain = settled_document(cx, "C:/a.7z", Mode::Instant);
        let broken = settled_document(cx, "C:/bad.7z", Mode::Broken);

        // Subscribe while nothing is in flight, then open the encrypted
        // archive; the announcement rides the background open task.
        let password_event = Rc::new(Cell::new(0usize));
        let broken_event = Rc::new(Cell::new(0usize));
        let (encrypted, _password_subscription, _broken_subscription) = cx.update(|cx| {
            let engine: Arc<dyn ArchiveEngine> = Arc::new(MockEngine {
                mode: Mode::NeedsPassword,
            });
            let encrypted =
                ArchiveDocument::open(PathBuf::from("C:/enc.7z"), engine, cx);
            let flag = password_event.clone();
            let password_subscription =
                cx.subscribe(&encrypted, move |_, event: &DocumentEvent, _| {
                    if let DocumentEvent::NeedsPassword = event {
                        flag.set(flag.get() + 1);
                    }
                });
            let flag = broken_event.clone();
            let broken_subscription =
                cx.subscribe(&broken, move |_, event: &DocumentEvent, _| {
                    if let DocumentEvent::NeedsPassword = event {
                        flag.set(flag.get() + 1);
                    }
                });
            (encrypted, password_subscription, broken_subscription)
        });

        advance_until(cx, |cx| {
            !encrypted.read(cx).status_summary(cx).contains("正在打开")
        });
        cx.run_until_parked();
        cx.update(|_| {}); // flush any queued emit effects

        // The encrypted archive lands in NeedsPassword and announced it.
        cx.update(|cx| {
            assert!(encrypted.read(cx).status_summary(cx).contains("需要密码"));
            assert_eq!(password_event.get(), 1, "encrypted open must announce");

            // A plain archive opened fine; a broken one failed with another
            // reason. Neither may announce.
            assert!(plain.read(cx).explorer().is_some());
            assert!(broken.read(cx).status_summary(cx).contains("无法打开归档"));
            assert_eq!(broken_event.get(), 0, "non-password failure must stay quiet");
        });
    }

    #[gpui::test]
    fn broken_archive_surfaces_the_reason(cx: &mut gpui::TestAppContext) {
        let document = settled_document(cx, "C:/bad.7z", Mode::Broken);
        cx.update(|cx| {
            assert!(
                document
                    .read(cx)
                    .status_summary(cx)
                    .contains("无法打开归档")
            );
            assert!(document.read(cx).explorer().is_none());
        });
    }

    fn blank_document(cx: &mut gpui::TestAppContext) -> Entity<ArchiveDocument> {
        let document = cx.update(|cx| {
            ArchiveDocument::open_blank(
                Arc::new(MockEngine {
                    mode: Mode::Instant,
                }),
                cx,
            )
        });
        advance_until(cx, |cx| {
            let summary = document.read(cx).status_summary(cx).to_string();
            eprintln!("DIAG blank summary: {summary}");
            summary.contains("个条目")
        });
        document
    }

    /// Test-side session mutations bypass the document methods; publish the
    /// snapshot so the document readers see them.
    fn sync_snapshot(document: &Entity<ArchiveDocument>, cx: &mut App) {
        document.update(cx, |document, cx| document.after_session_change(cx));
    }

    fn ingest_into(document: Entity<ArchiveDocument>, cx: &mut gpui::TestAppContext, name: &str) {
        let src = std::env::temp_dir().join(format!("{name}-src"));
        std::fs::write(&src, b"workspace content").expect("write");
        cx.update(|cx| {
            let session = document.read(cx).session().expect("ready").clone();
            {
                let mut session = session
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                session.ingest_file(&src, name).expect("ingests");
            }
            sync_snapshot(&document, cx);
        });
        let _ = std::fs::remove_file(&src);
    }

    #[gpui::test]
    fn blank_document_opens_ready_and_guards_the_archive_verbs(cx: &mut gpui::TestAppContext) {
        let document = blank_document(cx);
        cx.update(|cx| {
            let document = document.read(cx);
            assert!(document.is_blank());
            assert_eq!(document.archive_path(), Path::new(""));
            assert_eq!(document.tab_content_text(0, cx), "新建工作区");
            assert!(document.status_summary(cx).contains("个条目"));
            assert!(!document.is_dirty(cx));
        });
        // Archive-only verbs are dead ends here (no job may appear).
        cx.update(|cx| {
            app_services::install_for_test(
                cx,
                ArchiveAvailability::Ready(std::sync::Arc::new(MockEngine {
                    mode: Mode::Instant,
                })),
            );
            document.update(cx, |document, cx| {
                document.submit_test(cx);
                document.submit_commit(cx);
            });
            assert!(
                AppServices::global(cx).jobs().read(cx).recent().is_empty(),
                "no job ran for a blank document"
            );
        });
        ingest_into(document.clone(), cx, "workspace-a.txt");
        cx.update(|cx| {
            let document = document.read(cx);
            assert!(document.is_dirty(cx));
            let manifest = document
                .session()
                .expect("ready")
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .export_manifest();
            assert_eq!(manifest.len(), 1, "one ingested file");
            assert_eq!(manifest[0].archive_path, "workspace-a.txt");
        });
    }

    #[gpui::test]
    fn ctrl_s_on_blank_runs_and_finishes_the_export(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            app_services::install_for_test(
                cx,
                ArchiveAvailability::Ready(std::sync::Arc::new(MockEngine {
                    mode: Mode::Instant,
                })),
            );
        });
        let document = blank_document(cx);
        ingest_into(document.clone(), cx, "workspace-b.txt");

        let target = std::env::temp_dir().join("b7zfm-dl4-export-target.7z");
        let _ = std::fs::remove_file(&target);
        let answer = cx.update(|cx| document.update(cx, |document, cx| document.begin_export(cx)));
        // The save dialog was queued: answer it with the target.
        cx.run_until_parked();
        cx.simulate_new_path_selection(|_| Some(target.clone()));
        let jobs = cx.update(|cx| AppServices::global(cx).jobs().clone());
        advance_until(cx, |cx| jobs.read(cx).active().is_empty());
        cx.update(|cx| {
            let finished = jobs.read(cx).recent().back().expect("one job");
            assert_eq!(
                finished.read(cx).phase(),
                &JobPhase::Finished(JobOutcome::Succeeded)
            );
            assert!(document.read(cx).is_dirty(cx), "the workspace itself stays");
        });
        cx.update(|cx| {
            assert_eq!(
                AppServices::global(cx)
                    .sessions()
                    .read(cx)
                    .store()
                    .all()
                    .len(),
                1,
                "the blank session is registered like every other"
            );
        });
        let _ = std::fs::remove_file(&target);
    }

    #[gpui::test]
    fn blank_export_refuses_when_the_workspace_is_empty(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            app_services::install_for_test(
                cx,
                ArchiveAvailability::Ready(std::sync::Arc::new(MockEngine {
                    mode: Mode::Instant,
                })),
            );
        });
        let document = blank_document(cx);
        let (saved, got) = smol::channel::bounded(1);
        let answer = cx.update(|cx| document.update(cx, |document, cx| document.begin_export(cx)));
        cx.run_until_parked();
        // No dialog was queued — the veto fires before prompting — and the
        // save task already carries the failure for the pane.
        cx.spawn(move |_app| async move {
            let _ = saved.send(answer.await).await;
        })
        .detach();
        cx.run_until_parked();
        cx.update(|cx| {
            let result = got.try_recv().expect("the save task resolved");
            assert!(result.is_err(), "empty workspace refuses");
        });
    }

    #[test]
    fn selection_maps_rows_onto_entry_indices() {
        use explorer::model::EntryRow;

        let row = |index: Option<u32>| EntryRow {
            id: vfs::next_node_id(),
            index,
            name: "n".into(),
            path: "n".into(),
            is_directory: false,
            is_encrypted: false,
            is_symlink: false,
            size: 0,
            packed: 0,
            modified: String::new(),
            attributes: 0,
            crc: None,
            method: String::new(),
            created: String::new(),
            accessed: String::new(),
            host_os: String::new(),
            user: String::new(),
            group: String::new(),
            posix_mode: String::new(),
            hardlink: String::new(),
            comment: String::new(),
            type_key: String::new(),
        };
        let rows = vec![row(Some(3)), row(None), row(Some(9))];
        // Synthetic directory rows carry no archive index and drop out.
        assert_eq!(
            ArchiveDocument::track_selection(&rows, &[0, 1, 2]),
            vec![3, 9]
        );
        assert!(ArchiveDocument::track_selection(&rows, &[]).is_empty());
        assert!(ArchiveDocument::track_selection(&rows, &[99]).is_empty());
    }

    #[gpui::test]
    fn submit_test_runs_through_the_jobs_seam(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            app_services::install_for_test(
                cx,
                ArchiveAvailability::Ready(std::sync::Arc::new(MockEngine {
                    mode: Mode::Instant,
                })),
            );
        });
        let document = settled_document(cx, "C:/a.7z", Mode::Instant);
        cx.update(|cx| {
            document.update(cx, |document, cx| document.submit_test(cx));
        });
        advance_until(cx, |cx| {
            app_services::AppServices::global(cx)
                .jobs()
                .read(cx)
                .active()
                .is_empty()
        });

        cx.update(|cx| {
            let jobs = app_services::AppServices::global(cx).jobs();
            let jobs = jobs.read(cx);
            assert!(jobs.active().is_empty(), "the mock test finished quickly");
            assert_eq!(jobs.recent().len(), 1);
            let finished = jobs.recent().back().expect("one finished job");
            assert_eq!(
                finished.read(cx).phase(),
                &JobPhase::Finished(JobOutcome::Succeeded)
            );
        });
    }

    #[test]
    fn classify_picks_a_body_shape_from_the_bytes() {
        use preview::{PreviewBody, PreviewStep, classify};
        let step = classify(Ok(png_bytes().to_vec()));
        match step {
            PreviewStep::Body(PreviewBody::Image { format, .. }) => {
                assert_eq!(format, gpui::ImageFormat::Png)
            }
            other => panic!("png should classify as image, got {other:?}"),
        }
        match classify(Ok(b"\xff\xd8\xff some jpeg".to_vec())) {
            PreviewStep::Body(PreviewBody::Image { format, .. }) => {
                assert_eq!(format, gpui::ImageFormat::Jpeg)
            }
            other => panic!("jpeg should classify as image, got {other:?}"),
        }
        match classify(Ok("归档里的文本\n".as_bytes().to_vec())) {
            PreviewStep::Body(PreviewBody::Text { text }) => {
                assert!(text.contains("归档里的文本"))
            }
            other => panic!("utf-8 text should be text, got {other:?}"),
        }
        match classify(Ok(b"\x00\x01\x02\xff\xfe binary".to_vec())) {
            PreviewStep::Message(message) => assert!(message.contains("暂不支持预览")),
            other => panic!("binary should refuse, got {other:?}"),
        }
        match classify(Err("disk error".into())) {
            PreviewStep::Message(message) => assert!(message.contains("无法读取内容")),
            other => panic!("errors should message, got {other:?}"),
        }
    }

    #[test]
    fn preview_cache_round_robin_orders_most_recent_first() {
        use preview::{Preview, PreviewBody, PreviewCache, PreviewStep};
        let body = |path: &str| Preview::new(path, PreviewStep::Body(PreviewBody::Text { text: path.into() }));
        let mut cache = PreviewCache::default();
        assert!(cache.is_empty());
        cache.put(body("a.txt"));
        cache.put(body("b.txt"));
        // A hit re-ranks to the front.
        assert!(cache.hit("a.txt").is_some());
        cache.put(body("c.txt"));
        assert_eq!(cache.len(), 3);
        // Filling past the cap evicts precisely the least recent.
        for name in [
            "d.txt", "e.txt", "f.txt", "g.txt", "h.txt", "i.txt", "j.txt", "k.txt",
        ] {
            cache.put(body(name));
        }
        assert_eq!(cache.len(), 10);
        assert!(cache.hit("k.txt").is_some());
        assert!(cache.hit("b.txt").is_none(), "least recent dropped");
    }

    /// The workspace preview panel's request seam: the pipeline is asked
    /// directly through [`ArchiveDocument::show_preview`].
    fn preview_row(
        document: &mut ArchiveDocument,
        index: usize,
        cx: &mut Context<ArchiveDocument>,
    ) {
        let row = document
            .explorer()
            .expect("ready")
            .read(cx)
            .rows(cx)
            .get(index)
            .expect("row")
            .clone();
        document.show_preview(row, cx);
    }

    #[gpui::test]
    fn preview_loads_the_asked_row(cx: &mut gpui::TestAppContext) {
        use preview::PreviewStep;
        let document = settled_document(cx, "C:/a.7z", Mode::Instant);
        cx.update(|cx| {
            document.update(cx, |document, cx| preview_row(document, 0, cx));
            let cur = document.read(cx).preview.as_ref().expect("pipeline up");
            assert_eq!(cur.path(), "a.txt");
            assert!(matches!(cur.step(), PreviewStep::Loading));
        });
        advance_until(cx, |cx| {
            document
                .read(cx)
                .preview
                .as_ref()
                .is_some_and(|cur| matches!(cur.step(), PreviewStep::Body(_)))
        });
        cx.update(|cx| {
            let body = document.read(cx).preview.clone().expect("done");
            match body.step() {
                PreviewStep::Body(preview::PreviewBody::Text { text }) => {
                    assert!(text.contains("prebatim of entry 0"), "{text}")
                }
                other => panic!("expected a text body, got {other:?}"),
            }
            // A repeat request does not reload: the same preview stands.
            let generation = document.read(cx).preview_generation;
            document.update(cx, |document, cx| preview_row(document, 0, cx));
            assert_eq!(document.read(cx).preview_generation, generation);
        });
    }

    #[gpui::test]
    fn preview_cache_serves_a_repeat_selection_without_loading(cx: &mut gpui::TestAppContext) {
        use preview::PreviewStep;
        let document = settled_document(cx, "C:/a.7z", Mode::Instant);
        let load = |cx: &mut gpui::TestAppContext, index: usize| {
            cx.update(|cx| {
                document.update(cx, |document, cx| preview_row(document, index, cx));
            });
        };
        load(cx, 0);
        advance_until(cx, |cx| {
            document
                .read(cx)
                .preview
                .as_ref()
                .is_some_and(|cur| matches!(cur.step(), PreviewStep::Body(_)))
        });
        load(cx, 1);
        advance_until(cx, |cx| document.read(cx).preview_cache.len() == 2);
        load(cx, 0);
        cx.update(|cx| {
            // The hit lands immediately, never through a loading step.
            let cur = document.read(cx).preview.as_ref().expect("pipeline up");
            assert_eq!(cur.path(), "a.txt");
            assert!(matches!(cur.step(), PreviewStep::Body(_)));
        });
    }

    #[gpui::test]
    fn oversized_rows_refuse_without_a_load(cx: &mut gpui::TestAppContext) {
        use explorer::model::EntryRow;
        use preview::PreviewStep;
        let document = settled_document(cx, "C:/a.7z", Mode::Instant);
        let mut row = EntryRow {
            id: vfs::next_node_id(),
            index: Some(9),
            name: "huge.bin".into(),
            path: "huge.bin".into(),
            is_directory: false,
            is_encrypted: false,
            is_symlink: false,
            size: 6 * 1024 * 1024,
            packed: 0,
            modified: String::new(),
            attributes: 0,
            crc: None,
            method: String::new(),
            created: String::new(),
            accessed: String::new(),
            host_os: String::new(),
            user: String::new(),
            group: String::new(),
            posix_mode: String::new(),
            hardlink: String::new(),
            comment: String::new(),
            type_key: String::new(),
        };
        cx.update(move |cx| {
            document.update(cx, |document, cx| {
                document.show_preview(row.clone(), cx);
                let cur = document.preview.as_ref().expect("pipeline up");
                assert_eq!(cur.path(), "huge.bin");
                assert!(matches!(cur.step(), PreviewStep::Message(_)));
            });
            // Directory rows leave the pipeline alone entirely.
            row.path = "dir/".into();
            row.is_directory = true;
            document.update(cx, |document, cx| {
                document.show_preview(row.clone(), cx);
                let cur = document.preview.as_ref().expect("pipeline stays");
                assert_eq!(cur.path(), "huge.bin");
            });
        });
    }

    #[gpui::test]
    fn selection_event_stores_entry_indices(cx: &mut gpui::TestAppContext) {
        let document = settled_document(cx, "C:/a.7z", Mode::Instant);
        cx.update(|cx| {
            document.update(cx, |document, cx| {
                let explorer = document.explorer().expect("ready").clone();
                document.on_explorer_event(
                    explorer,
                    &ExplorerEvent::SelectionChanged(vec![0, 1]),
                    cx,
                );
                assert_eq!(document.selection, vec![0, 1]);
                document.on_explorer_event(
                    document.explorer().expect("ready").clone(),
                    &ExplorerEvent::SelectionChanged(vec![]),
                    cx,
                );
                assert!(document.selection.is_empty());
            });
        });
    }

    #[gpui::test]
    fn session_registers_and_commit_refusal_toasts(cx: &mut gpui::TestAppContext) {
        // A jobs engine that is without: the open keeps working (the
        // document holds its own engine), the commit submission refuses.
        cx.update(|cx| {
            app_services::install_for_test(cx, ArchiveAvailability::unavailable("engine away"));
        });
        let document = settled_document(cx, "C:/a.7z", Mode::Instant);
        cx.update(|cx| {
            let session_id = document
                .read(cx)
                .session()
                .expect("ready")
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .id();
            let ids = AppServices::global(cx).sessions().read(cx).store().all();
            assert_eq!(ids, vec![session_id], "the open session is registered");
        });

        // Make the session dirty so a commit is actually attempted; the
        // refusal rides the toast hub into the window's toaster.
        let src = std::env::temp_dir().join(format!(
            "b7zfm-dl4-refusal-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::write(&src, b"content").expect("write");
        cx.update(|cx| {
            // The guard leaves before the commit attempt: begin_commit
            // locks the same session again.
            let dirty = {
                let session = document.read(cx).session().expect("ready").clone();
                let mut session = session
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                session.ingest_file(&src, "new.txt").is_ok()
            };
            assert!(dirty);
        });
        cx.update(|cx| {
            let toaster = cx.new(|_| ely_core::feedback::Toaster::default());
            cx.global::<app_services::ToastHub>()
                .register(991, toaster.downgrade());
            document.update(cx, |document, cx| document.submit_commit(cx));
            let shown = toaster.read(cx).shown();
            assert_eq!(shown.len(), 1, "the refusal toast landed: {shown:?}");
            assert_eq!(shown[0].0, "提交被拒");
            // Nothing was ever submitted: no job either active or recent.
            let jobs = AppServices::global(cx).jobs().read(cx);
            assert!(jobs.active().is_empty());
            assert!(jobs.recent().is_empty());
        });

        let _ = std::fs::remove_file(&src);
    }

    #[gpui::test]
    fn commit_runs_through_the_update_job_and_folds(cx: &mut gpui::TestAppContext) {
        use app_services::{ArchiveAvailability, JobOutcome, JobPhase};
        use session::SessionStore;

        cx.update(|cx| {
            app_services::install_for_test(
                cx,
                ArchiveAvailability::Ready(std::sync::Arc::new(MockEngine {
                    mode: Mode::Instant,
                })),
            );
        });
        let document = settled_document(cx, "C:/a.7z", Mode::Instant);

        // Make the session dirty through the session's own ingest path.
        let src = std::env::temp_dir().join(format!(
            "b7zfm-dl3-src-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::write(&src, b"content").expect("write");
        cx.update(|cx| {
            document.update(cx, |document, _| {
                let session = document.session().expect("ready").clone();
                let mut session = session
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                session
                    .ingest_file(&src, "new.txt")
                    .expect("ingests into the work dir");
            });
            sync_snapshot(&document, cx);
            assert!(document.read(cx).is_dirty(cx), "ingest dirtied the session");

            // The commit goes out as one Update job and folds back.
            document.update(cx, |document, cx| document.submit_commit(cx));
        });
        let jobs = cx.update(|cx| app_services::AppServices::global(cx).jobs().clone());
        advance_until(cx, |cx| {
            !document.read(cx).is_dirty(cx) && jobs.read(cx).active().is_empty()
        });
        cx.update(|cx| {
            let jobs = jobs.read(cx);
            assert!(jobs.active().is_empty());
            let finished = jobs.recent().back().expect("the commit job finished");
            assert_eq!(
                finished.read(cx).phase(),
                &JobPhase::Finished(JobOutcome::Succeeded)
            );
            assert!(finished.read(cx).title().contains("正在提交"));
            // The fold leaves no pending commits behind.
            assert!(document.read(cx).pending_commits.is_empty());
        });

        let _ = std::fs::remove_file(&src);
        let _ = SessionStore::new();
    }

    #[gpui::test]
    fn change_list_rows_track_the_session(cx: &mut gpui::TestAppContext) {
        use change_list::ChangeListPanel;

        let document = settled_document(cx, "C:/a.7z", Mode::Instant);
        let panel = cx.update(|cx| cx.new(|cx| ChangeListPanel::new(document.downgrade(), cx)));
        cx.update(|cx| {
            assert!(panel.read(cx).rows(cx).is_empty(), "clean session");
            // A dirty session shows one row per change.
            let src = std::env::temp_dir().join("b7zfm-dl3-panel-src.txt");
            std::fs::write(&src, b"x").expect("write");
            document.update(cx, |document, _| {
                let session = document.session().expect("ready").clone();
                let mut session = session
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                session.ingest_file(&src, "added.txt").expect("ingests");
            });
            sync_snapshot(&document, cx);
            assert_eq!(panel.read(cx).rows(cx).len(), 1);
        });
        let _ = std::fs::remove_file(std::env::temp_dir().join("b7zfm-dl3-panel-src.txt"));
    }

    /// ADR-0004 决定 6: a second commit trigger while one is in flight folds
    /// into the running job instead of replaying the changeset again.
    #[gpui::test]
    fn a_second_commit_trigger_folds_into_the_running_job(cx: &mut gpui::TestAppContext) {
        use app_services::{ArchiveAvailability, JobOutcome, JobPhase};

        cx.update(|cx| {
            app_services::install_for_test(
                cx,
                ArchiveAvailability::Ready(std::sync::Arc::new(MockEngine {
                    mode: Mode::Instant,
                })),
            );
        });
        let document = settled_document(cx, "C:/a.7z", Mode::Instant);

        let src = std::env::temp_dir().join(format!(
            "b7zfm-dl6-src-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::write(&src, b"content").expect("write");
        cx.update(|cx| {
            document.update(cx, |document, _| {
                let session = document.session().expect("ready").clone();
                let mut session = session
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                session
                    .ingest_file(&src, "new.txt")
                    .expect("ingests into the work dir");
            });
            sync_snapshot(&document, cx);

            // Trigger one commit and, before it finishes, a second one.
            document.update(cx, |document, cx| document.submit_commit(cx));
            document.update(cx, |document, cx| document.submit_commit(cx));
        });
        let jobs = cx.update(|cx| app_services::AppServices::global(cx).jobs().clone());
        advance_until(cx, |cx| {
            !document.read(cx).is_dirty(cx) && jobs.read(cx).active().is_empty()
        });
        cx.update(|cx| {
            // Exactly one Update job ran for both triggers.
            let jobs = jobs.read(cx);
            let updates = jobs
                .recent()
                .iter()
                .filter(|job| job.read(cx).title().contains("正在提交"))
                .count();
            assert_eq!(updates, 1, "the second trigger folded into the first job");
            let finished = jobs.recent().back().expect("the commit job finished");
            assert_eq!(
                finished.read(cx).phase(),
                &JobPhase::Finished(JobOutcome::Succeeded)
            );
            assert!(document.read(cx).pending_commits.is_empty());
        });

        let _ = std::fs::remove_file(&src);
    }

    #[gpui::test]
    fn edit_ops_dirty_the_session_and_the_panel_sees_them(cx: &mut gpui::TestAppContext) {
        use crate::change_list::ChangeListPanel;
        use vfs::DirtyState;

        let document = settled_document(cx, "C:/a.7z", Mode::Instant);
        cx.update(|cx| {
            // Delete a base entry: the changeset marks it Deleted.
            document.update(cx, |document, cx| document.delete_selected(cx));
            // selected_rows is empty on the fresh document — delete through
            // the session path directly for the unit-level check.
            let session = document.read(cx).session().expect("ready").clone();
            let deleted = {
                let mut session = session
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let changed = session.delete_entry("a.txt");
                assert!(changed, "a base entry marks deleted");
                session
                    .changes()
                    .iter()
                    .any(|row| row.path == "a.txt" && row.state == DirtyState::Deleted)
            };
            assert!(deleted);
            sync_snapshot(&document, cx);
            assert!(document.read(cx).is_dirty(cx));
        });

        // Rename a base entry: Renamed dirty, the panel row follows. The
        // rename is async now (the fs move runs off the session lock, G10).
        cx.update(|cx| {
            document.update(cx, |document, cx| {
                document.rename_entry("b.txt", "c.txt", cx)
            });
        });
        advance_until(cx, |cx| {
            let session = document
                .read(cx)
                .session()
                .expect("ready")
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            session
                .changes()
                .iter()
                .any(|row| row.path == "c.txt" && row.state == DirtyState::Renamed)
        });
        cx.update(|cx| {
            let session = document.read(cx).session().expect("ready").clone();
            let renamed = {
                let mut session = session
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                session
                    .changes()
                    .iter()
                    .any(|row| row.path == "c.txt" && row.state == DirtyState::Renamed)
            };
            assert!(renamed);
        });
    }

    #[gpui::test]
    fn ingest_delete_added_and_commit_eats_them(cx: &mut gpui::TestAppContext) {
        use app_services::{ArchiveAvailability, JobOutcome, JobPhase};

        cx.update(|cx| {
            app_services::install_for_test(
                cx,
                ArchiveAvailability::Ready(std::sync::Arc::new(MockEngine {
                    mode: Mode::Instant,
                })),
            );
        });
        let document = settled_document(cx, "C:/a.7z", Mode::Instant);
        let src = std::env::temp_dir().join(format!(
            "b7zfm-dl3b-src-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::write(&src, b"content").expect("write");

        cx.update(|cx| {
            let session = document.read(cx).session().expect("ready").clone();
            {
                let mut session = session
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                session.ingest_file(&src, "new.txt").expect("ingests");
            }
            sync_snapshot(&document, cx);
            assert!(document.read(cx).is_dirty(cx));

            // An Added entry that is deleted again cancels its own addition:
            // the changeset is empty again and the commit goes nowhere.
            {
                let mut session = session
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                assert!(session.delete_entry("new.txt"), "materialized copy removed");
                assert!(!session.has_changes(), "the addition cancelled itself");
            }
            sync_snapshot(&document, cx);
            document.update(cx, |document, cx| document.submit_commit(cx));
        });
        let jobs = cx.update(|cx| app_services::AppServices::global(cx).jobs().clone());
        advance_until(cx, |cx| jobs.read(cx).active().is_empty());
        cx.update(|cx| {
            // Nothing to commit: no job went out, no dirty state remains.
            assert!(jobs.read(cx).recent().iter().all(|job| {
                !matches!(
                    job.read(cx).phase(),
                    JobPhase::Finished(JobOutcome::Succeeded)
                )
            }));
            assert!(!document.read(cx).is_dirty(cx));
        });
        let _ = std::fs::remove_file(&src);
    }

    #[test]
    fn state_changed_maps_to_tab_and_breadcrumb_refreshes() {
        let mut events = Vec::new();
        ArchiveDocument::to_item_events(&DocumentEvent::StateChanged, &mut |event| {
            events.push(event);
        });
        assert_eq!(
            events,
            vec![ItemEvent::UpdateTab, ItemEvent::UpdateBreadcrumbs]
        );
    }

    // -----------------------------------------------------------------
    // Workspace-tree snapshot (tree.rs): the file-tree sidebar's read seam.
    // -----------------------------------------------------------------

    /// Finds one entry anywhere in the snapshot (the trees asserted below
    /// are shallow; not a production lookup).
    fn entry_of<'a>(entries: &'a [ArchiveTreeNode], path: &str) -> &'a ArchiveTreeNode {
        entries
            .iter()
            .find_map(|entry| {
                if entry.path == path {
                    Some(entry)
                } else if entry.is_directory
                    && path.len() > entry.path.len() + 1
                    && path.starts_with(&format!("{}/", entry.path))
                {
                    Some(entry_of(&entry.children, path))
                } else {
                    None
                }
            })
            .unwrap_or_else(|| panic!("no entry at {path}"))
    }

    #[gpui::test]
    fn tree_snapshot_shows_structure_and_empty_folders(cx: &mut gpui::TestAppContext) {
        let document = settled_document(cx, "C:/a.7z", Mode::Instant);
        cx.update(|cx| {
            document.update(cx, |document, cx| {
                // Editing through the session: a folder with no files under
                // it must still appear in the mirror, with its intermediates.
                document.create_folder("docs/notes", cx);
            });
        });
        advance_until(cx, |cx| {
            document
                .read(cx)
                .session()
                .expect("ready")
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .changes()
                .iter()
                .any(|row| row.path == "docs/notes")
        });
        cx.update(|cx| {
            document.update(cx, |document, _| {
                let snapshot = document.tree_snapshot().expect("ready document");
                let names: Vec<&str> = snapshot
                    .entries()
                    .iter()
                    .map(|entry| entry.name.as_str())
                    .collect();
                assert_eq!(
                    names,
                    vec!["docs", "a.txt", "b.txt"],
                    "directed folders come first, then files, at top level"
                );
                let docs = entry_of(snapshot.entries(), "docs");
                assert!(docs.is_directory);
                let notes = entry_of(snapshot.entries(), "docs/notes");
                assert!(notes.is_directory && notes.children.is_empty());
                // The folder the session just created is pending in the changeset.
                assert_eq!(notes.dirty, Some(vfs::DirtyState::Added));
                assert!(notes.path == "docs/notes");
                // Its parent's dot rolls up.
                assert!(docs.has_changes() && notes.has_changes());
                // Plain entries carry no annotation.
                assert_eq!(entry_of(snapshot.entries(), "b.txt").dirty, None);
            });
        });
    }

    #[gpui::test]
    fn tree_snapshot_reflects_renames_and_hides_deleted(cx: &mut gpui::TestAppContext) {
        let document = settled_document(cx, "C:/a.7z", Mode::Instant);
        let first_revision = std::cell::Cell::new(None);
        cx.update(|cx| {
            document.update(cx, |document, cx| {
                document.create_folder("pkg", cx);
                document.rename_entry("pkg", "box", cx);
                document.rename_entry("a.txt", "z-up.txt", cx);
            });
            {
                let session = document.read(cx).session().unwrap().clone();
                let mut session = session
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                session.delete_entry("b.txt");
            }
        });
        // The creates/renames run off the session lock (G10); wait for the
        // tree to settle before reading the mirror.
        advance_until(cx, |cx| {
            let session = document
                .read(cx)
                .session()
                .expect("ready")
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let paths: Vec<String> = session
                .changes()
                .iter()
                .map(|row| row.path.clone())
                .collect();
            paths.contains(&"box".to_string())
                && paths.contains(&"z-up.txt".to_string())
                && paths.iter().any(|path| path.contains("b.txt"))
        });
        cx.update(|cx| {
            document.update(cx, |document, _| {
                let snapshot = document.tree_snapshot().expect("ready document");
                let names: Vec<&str> = snapshot
                    .entries()
                    .iter()
                    .map(|entry| entry.name.as_str())
                    .collect();
                // The deleted file left the working view (its row lives in
                // the change list); the folder survives under its new name.
                assert_eq!(names, vec!["box", "z-up.txt"]);
                // Renaming an added entry stays Added (nothing in the base
                // archive to diff against); renaming a listed entry is
                // Renamed (the diff carries it as one op).
                assert_eq!(
                    entry_of(snapshot.entries(), "box").dirty,
                    Some(vfs::DirtyState::Added)
                );
                assert_eq!(
                    entry_of(snapshot.entries(), "z-up.txt").dirty,
                    Some(vfs::DirtyState::Renamed)
                );
            });
            // A snapshot of the same tree reports the same revision: the
            // sidebar's cache and fold state key on it.
            let first = document.update(cx, |document, _| {
                document.tree_snapshot().unwrap().revision()
            });
            first_revision.set(Some(first));
            document.update(cx, |document, _| {
                let second = document.tree_snapshot().unwrap().revision();
                assert_eq!(first, second);
            });
        });
        cx.update(|cx| {
            document.update(cx, |document, cx| document.create_folder("again", cx));
        });
        advance_until(cx, |cx| {
            let session = document
                .read(cx)
                .session()
                .expect("ready")
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            session
                .changes()
                .iter()
                .any(|row| row.path == "again")
        });
        cx.update(|cx| {
            let first = first_revision.get().expect("captured earlier");
            let third = document
                .read(cx)
                .tree_snapshot()
                .expect("ready document")
                .revision();
            assert_ne!(first, third);
        });
    }
}

#[cfg(feature = "test-support")]
pub mod test_support {
    //! A listing-only engine for shell tests: every archive "opens" with
    //! two flat entries regardless of path or password.

    use bit7z_rs::{
        ArchiveEngine, ArchiveEntry, ArchiveEntryBuilder, ArchiveError, CompressOptions, EngineOp,
        ExtractOptions, TestResult,
    };
    use password::Password;
    use std::path::{Path, PathBuf};

    #[derive(Default)]
    pub struct MockArchiveEngine;

    impl ArchiveEngine for MockArchiveEngine {
        fn list(
            &self,
            _path: &Path,
            _password: Option<&Password>,
            _encoding: bit7z_rs::NameEncoding,
        ) -> Result<bit7z_rs::ArchiveListing, ArchiveError> {
            Ok(bit7z_rs::ArchiveListing {
                entries: vec![
                    ArchiveEntryBuilder::new(0, "a.txt", "a.txt").build(),
                    ArchiveEntryBuilder::new(1, "b.txt", "b.txt").build(),
                ],
                decoding: None,
            })
        }

        fn archive_comment(
            &self,
            _: &Path,
            _: Option<&Password>,
        ) -> Result<Option<String>, ArchiveError> {
            Ok(None)
        }

        fn extract(
            &self,
            _: &Path,
            _: &[u32],
            _: &Path,
            _: Option<&Password>,
            _: &ExtractOptions,
        ) -> Result<(), ArchiveError> {
            Err(ArchiveError::UnsupportedOperation("mock".into()))
        }

        fn extract_to_buffer(
            &self,
            _: &Path,
            _: u32,
            _: Option<&Password>,
        ) -> Result<Vec<u8>, ArchiveError> {
            Err(ArchiveError::UnsupportedOperation("mock".into()))
        }

        fn test(&self, _: &Path, _: Option<&Password>) -> Result<TestResult, ArchiveError> {
            Err(ArchiveError::UnsupportedOperation("mock".into()))
        }

        fn compress(
            &self,
            _: &[PathBuf],
            _: &Path,
            _: &CompressOptions,
        ) -> Result<(), ArchiveError> {
            Err(ArchiveError::UnsupportedOperation("mock".into()))
        }

        fn update(
            &self,
            _: &Path,
            _: &[EngineOp],
            _: Option<&Password>,
            _: bit7z_rs::NameEncoding,
        ) -> Result<(), ArchiveError> {
            Err(ArchiveError::UnsupportedOperation("mock".into()))
        }

        fn is_encrypted(&self, _: &Path) -> Result<bool, ArchiveError> {
            Ok(false)
        }

        fn is_header_encrypted(&self, _: &Path) -> Result<bool, ArchiveError> {
            Ok(false)
        }
    }
}

/// The reader-facing label for a resolved decoding.
pub(crate) fn decoding_label(decoding: &NameDecoding) -> String {
    let base = match decoding.applied {
        NameEncoding::CodePage { code_page } => {
            let label = bit7z_rs::choices().iter().find_map(|choice| match choice.target {
                bit7z_rs::ChoiceTarget::CodePage(cp) if cp == code_page => Some(choice.label),
                _ => None,
            });
            match label {
                Some(label) => format!("{label} (CP{})", code_page.value()),
                None => format!("CP{}", code_page.value()),
            }
        }
        NameEncoding::Default => "系统默认".to_string(),
        _ => "自动".to_string(),
    };
    let suffix = match decoding.source {
        DecodingSource::Detected { confident: true } => "（自动）",
        DecodingSource::Detected { confident: false } => "（自动，低置信度）",
        DecodingSource::Requested => "",
        DecodingSource::FormatDefined => "（格式定义）",
        DecodingSource::Unavailable => "（检测失败）",
    };
    format!("编码：{base}{suffix}")
}

//! The unified job front end: one service to submit every heavy operation,
//! one handle to control it.
//!
//! Division of responsibility (each operation answers three questions):
//! - synchronous, fast, mutates one document's editing state → its own
//!   session methods (never through here);
//! - long-running engine work with progress/cancel → [`Jobs::submit`];
//! - one-shot engine query, no progress, no state → the
//!   `ArchiveEngine` port directly.
//!
//! This module is UI-free by Cargo graph: the `task` crate does not depend
//! on gpui, so none of these types can grow view code.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{
    Arc, Mutex,
    mpsc::{Receiver, SyncSender},
};

use bit7z_rs::{ArchiveEngine, NameEncoding};
use password::Password;

use crate::job::{FormatSpec, JobSpec, LevelSpec, OverwriteSpec};
use crate::runner::{TaskEvent, TaskRunner};

/// The process-wide job service: owns the engine capability and funnels
/// every heavy operation through one submission point. `engine == None` is
/// the degraded mode (the 7-Zip runtime failed to load): submissions are
/// refused so callers can surface a notification instead of a dead panel.
pub struct Jobs {
    engine: Option<Arc<dyn ArchiveEngine>>,
}

impl Jobs {
    pub fn new(engine: Option<Arc<dyn ArchiveEngine>>) -> Self {
        Self { engine }
    }

    /// Submits a job onto a worker thread. `None` means the engine is not
    /// available (degraded mode) — the caller tells the user and gives up.
    /// The spec's password hint is normalized from the actual password here,
    /// so builders never carry that field truthfully.
    pub fn submit(&self, mut spec: JobSpec, password: Option<&Password>) -> Option<JobHandle> {
        spec.set_password_hint(password.is_some());
        let engine = self.engine.as_ref()?;
        let cancel = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(AtomicBool::new(false));
        let events = TaskRunner::new(engine.clone()).run_with_controls(
            spec,
            password,
            cancel.clone(),
            pause.clone(),
        );
        Some(JobHandle {
            events,
            cancel,
            pause,
            conflict: Mutex::new(None),
        })
    }
}

/// The control surface of one submitted job, erased of its kind: progress
/// pages and trays talk to this, never to the runner. Cancel knows the full
/// semantics (un-park a paused engine, answer a pending conflict with
/// "skip") so callers never re-implement them.
pub struct JobHandle {
    events: Receiver<TaskEvent>,
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    /// Reply channel of the overwrite question the engine thread is parked
    /// on, registered here by the consumer when the event surfaces.
    conflict: Mutex<Option<SyncSender<bool>>>,
}

impl JobHandle {
    /// Wraps an event stream that already carries its outcome — used by the
    /// restored (no live job) progress page and by tests.
    pub fn replay(events: Receiver<TaskEvent>) -> Self {
        Self {
            events,
            cancel: Arc::new(AtomicBool::new(false)),
            pause: Arc::new(AtomicBool::new(false)),
            conflict: Mutex::new(None),
        }
    }

    /// The job's event stream. Borrow it, drain it, but the outcome applies
    /// through this handle's controls.
    pub fn events(&self) -> &Receiver<TaskEvent> {
        &self.events
    }

    /// Aborts the job: unparks a paused engine and answers a pending
    /// overwrite question with "skip" so the worker cannot wait forever.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.pause.store(false, Ordering::Relaxed);
        self.answer_conflict(false);
    }

    pub fn set_paused(&self, paused: bool) {
        self.pause.store(paused, Ordering::Relaxed);
    }

    pub fn is_paused(&self) -> bool {
        self.pause.load(Ordering::Relaxed)
    }

    /// Registers the reply channel of a surfaced `OverwriteConflict` event.
    pub fn conflict_pending(&self, reply: SyncSender<bool>) {
        *self.conflict.lock().expect("job handle lock poisoned") = Some(reply);
    }

    /// Answers the pending overwrite question. `false` when there was
    /// nothing pending.
    pub fn answer_conflict(&self, overwrite: bool) -> bool {
        let reply = self
            .conflict
            .lock()
            .expect("job handle lock poisoned")
            .take();
        match reply {
            Some(reply) => reply.send(overwrite).is_ok(),
            None => false,
        }
    }
}

/// Builder for the extract form: required inputs go through `new`, everything
/// with a default is a method. Produces a [`JobSpec`] for [`Jobs::submit`].
///
/// The password deliberately has no place here: it never enters a spec or a
/// persisted form, it travels out-of-band to [`Jobs::submit`].
#[derive(Clone)]
pub struct ExtractJob {
    archive: std::path::PathBuf,
    target: std::path::PathBuf,
    items: Vec<u32>,
    overwrite: OverwriteSpec,
    encoding: NameEncoding,
    flatten: bool,
    keep_broken: bool,
    delete_source: bool,
    background: bool,
    open_folder: bool,
}

impl ExtractJob {
    /// Required: which archive to extract from. Defaults describe the whole
    /// archive into a folder next to it (the archive's directory + the
    /// file stem), with the ask-before-overwrite policy; callers seed
    /// "last used" values through [`Self::base`].
    pub fn new(archive: impl Into<std::path::PathBuf>) -> Self {
        let archive = archive.into();
        let target = default_extract_target(&archive);
        Self {
            archive: archive.clone(),
            target,
            items: Vec::new(),
            overwrite: OverwriteSpec::Ask,
            encoding: NameEncoding::Auto,
            flatten: false,
            keep_broken: false,
            delete_source: false,
            background: false,
            open_folder: false,
        }
    }

    /// The full form to start from — e.g. the options persisted from the
    /// previous run of this dialog. Fields the form leaves untouched keep
    /// these values. `entire_archive` wins over `items`: the whole-archive
    /// flag clears the selection.
    pub fn base(mut self, base: ExtractOptions) -> Self {
        if let Some(overwrite) = base.overwrite {
            self.overwrite = overwrite;
        }
        if base.entire_archive {
            // The whole-archive flag wins over a selection.
            self.items = Vec::new();
        }
        self.flatten = base.flatten;
        self.keep_broken = base.keep_broken;
        self.delete_source = base.delete_source;
        self.background = base.background;
        self.open_folder = base.open_folder;
        // The persisted destination is only "last used" when the user
        // changed it; the empty default keeps the builder's per-archive
        // default target.
        if !base.destination.as_os_str().is_empty() {
            self.target = base.destination;
        }
        self
    }

    /// Restricts extraction to these entry indices; empty means the whole
    /// archive.
    pub fn items(mut self, items: Vec<u32>) -> Self {
        self.items = items;
        self
    }

    pub fn to(mut self, target: impl Into<std::path::PathBuf>) -> Self {
        self.target = target.into();
        self
    }

    pub fn overwrite(mut self, overwrite: OverwriteSpec) -> Self {
        self.overwrite = overwrite;
        self
    }

    /// The name decoding the session resolved when it opened the archive.
    pub fn encoding(mut self, encoding: NameEncoding) -> Self {
        self.encoding = encoding;
        self
    }

    /// Drops the archive's directory structure: every entry lands in the
    /// target's root.
    pub fn flatten(mut self, flatten: bool) -> Self {
        self.flatten = flatten;
        self
    }

    /// Keeps files that fail their CRC check (7-Zip KeepBroken).
    pub fn keep_broken(mut self, keep_broken: bool) -> Self {
        self.keep_broken = keep_broken;
        self
    }

    /// Removes the archive file after a fully successful extraction.
    pub fn delete_source(mut self, delete_source: bool) -> Self {
        self.delete_source = delete_source;
        self
    }

    /// Runs the extraction at a background (below-normal) priority.
    pub fn background(mut self, background: bool) -> Self {
        self.background = background;
        self
    }

    /// Opens the target folder when the job fully succeeded.
    pub fn open_folder(mut self, open_folder: bool) -> Self {
        self.open_folder = open_folder;
        self
    }

    /// Assembles the spec. `Err(())` when a required field is missing
    /// (currently: no destination) — dialogs veto on their own validation
    /// first, so this only fires on programmatic misuse.
    pub fn into_spec(self) -> Result<JobSpec, MissingField> {
        if self.target.as_os_str().is_empty() {
            return Err(MissingField("destination"));
        }
        Ok(JobSpec::Extract {
            archive: self.archive,
            items: self.items,
            target: self.target,
            overwrite: self.overwrite,
            encoding: self.encoding,
            flatten: self.flatten,
            keep_broken: self.keep_broken,
            delete_source: self.delete_source,
            background: self.background,
            open_folder: self.open_folder,
            password_hint: false,
        })
    }
}

/// The extraction target the dialog and the "extract here" verb share: a
/// folder named after the archive with its (possibly composite) suffix
/// stripped, sitting in the archive's own directory — the shared contract
/// (ADR-0008). The 7-Zip verb's `ExtractToFolder` spells the same rule.
pub fn default_extract_target(archive: &std::path::Path) -> std::path::PathBuf {
    std::path::PathBuf::from(shell_contract::extract_target_dir(
        &archive.to_string_lossy(),
    ))
}

/// A required builder field was never set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissingField(&'static str);

impl std::fmt::Display for MissingField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "missing required field: {}", self.0)
    }
}

/// The persisted form of the extract dialog: serializable so "last used"
/// values can persist across launches. The password has no field by
/// construction. Persistence shape (ADR-0001): when the dialog lands, its
/// last-used values are declared as scalar settings keys under the
/// [`Self::SETTINGS_KEY`] path stem, not as a blob.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExtractOptions {
    pub destination: std::path::PathBuf,
    pub overwrite: Option<OverwriteSpec>,
    pub entire_archive: bool,
    pub flatten: bool,
    pub keep_broken: bool,
    pub delete_source: bool,
    pub background: bool,
    pub open_folder: bool,
}

/// Builder for the folder-compress form (the new-archive dialog):
/// required source and target through `new`, everything else defaults
/// (7-Zip, default level, no encryption) with a method to override.
#[derive(Clone)]
pub struct CompressJob {
    source: std::path::PathBuf,
    target: std::path::PathBuf,
    format: FormatSpec,
    level: LevelSpec,
    solid: Option<bool>,
    volume: Option<u64>,
    threads: Option<u32>,
    encrypt_headers: bool,
}

impl CompressJob {
    pub fn new(
        source: impl Into<std::path::PathBuf>,
        target: impl Into<std::path::PathBuf>,
    ) -> Self {
        Self {
            source: source.into(),
            target: target.into(),
            format: FormatSpec::SevenZip,
            level: LevelSpec::default(),
            solid: None,
            volume: None,
            threads: None,
            encrypt_headers: false,
        }
    }

    /// The full form to start from — e.g. the options persisted from the
    /// previous run of this dialog.
    pub fn base(mut self, base: CompressOptions) -> Self {
        self.format = base.format;
        self.level = base.level;
        self.solid = base.solid;
        self.volume = base.volume;
        self.encrypt_headers = base.encrypt_headers;
        self
    }

    pub fn level(mut self, level: LevelSpec) -> Self {
        self.level = level;
        self
    }

    /// Solid compression block (7z-family formats; ignored elsewhere).
    pub fn solid(mut self, solid: Option<bool>) -> Self {
        self.solid = solid;
        self
    }

    /// Split the archive into volumes of this many bytes.
    pub fn volume(mut self, volume: Option<u64>) -> Self {
        self.volume = volume;
        self
    }

    pub fn format(mut self, format: FormatSpec) -> Self {
        self.format = format;
        self
    }

    pub fn encrypt_headers(mut self, encrypt: bool) -> Self {
        self.encrypt_headers = encrypt;
        self
    }

    pub fn into_spec(self) -> JobSpec {
        JobSpec::Compress {
            inputs: vec![self.source],
            target: self.target,
            format: self.format,
            level: self.level,
            solid: self.solid,
            volume: self.volume,
            threads: self.threads,
            encrypt_headers: self.encrypt_headers,
            password_hint: false,
        }
    }
}

/// The persisted form of the new-archive dialog: serializable so "last
/// used" values can persist across launches. The password has no field by
/// construction. Persistence shape (ADR-0001): when the dialog lands, its
/// last-used values are declared as scalar settings keys under the
/// [`Self::SETTINGS_KEY`] path stem, not as a blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CompressOptions {
    pub format: FormatSpec,
    pub level: LevelSpec,
    pub solid: Option<bool>,
    pub volume: Option<u64>,
    pub encrypt_headers: bool,
}

impl Default for CompressOptions {
    fn default() -> Self {
        Self {
            format: FormatSpec::SevenZip,
            level: LevelSpec::default(),
            solid: None,
            volume: None,
            encrypt_headers: false,
        }
    }
}

impl CompressOptions {
    /// Path stem of this form's last-used keys in the settings tree
    /// (`new_archive.*`, declared by the dialog crate).
    pub const SETTINGS_KEY: &'static str = "new_archive";
}

impl ExtractOptions {
    /// Path stem of this form's last-used keys in the settings tree
    /// (`extract.*`, declared by the dialog crate).
    pub const SETTINGS_KEY: &'static str = "extract";
}

/// Builder for applying an operation batch to an existing archive (the
/// session commit; parameter-complete through `new` — the session maps its
/// own changeset, nothing here defaults).
#[derive(Clone)]
pub struct UpdateJob {
    archive: std::path::PathBuf,
    ops: Vec<bit7z_rs::EngineOp>,
    encoding: NameEncoding,
}

impl UpdateJob {
    pub fn new(archive: impl Into<std::path::PathBuf>, ops: Vec<bit7z_rs::EngineOp>) -> Self {
        Self {
            archive: archive.into(),
            ops,
            encoding: NameEncoding::Auto,
        }
    }

    /// The session's resolved name decoding (keeps the rewrite's read side
    /// on the same code page).
    pub fn encoding(mut self, encoding: NameEncoding) -> Self {
        self.encoding = encoding;
        self
    }

    pub fn into_spec(self) -> JobSpec {
        JobSpec::Update {
            archive: self.archive,
            ops: self.ops,
            encoding: self.encoding,
            password_hint: false,
        }
    }
}

/// Builder for deleting entries. Parameter-complete through `new` —
/// this operation has no defaults, the type only unifies the submission
/// vocabulary with the form-shaped jobs.
#[derive(Clone)]
pub struct DeleteJob {
    archive: std::path::PathBuf,
    indices: Vec<u32>,
    encoding: NameEncoding,
}

impl DeleteJob {
    pub fn new(archive: impl Into<std::path::PathBuf>, indices: Vec<u32>) -> Self {
        Self {
            archive: archive.into(),
            indices,
            encoding: NameEncoding::Auto,
        }
    }

    pub fn encoding(mut self, encoding: NameEncoding) -> Self {
        self.encoding = encoding;
        self
    }

    pub fn into_spec(self) -> JobSpec {
        JobSpec::Delete {
            archive: self.archive,
            indices: self.indices,
            encoding: self.encoding,
            password_hint: false,
        }
    }
}

/// Builder for renaming one entry. Parameter-complete through `new`.
#[derive(Clone)]
pub struct RenameJob {
    archive: std::path::PathBuf,
    index: u32,
    new_path: String,
    encoding: NameEncoding,
}

impl RenameJob {
    pub fn new(archive: impl Into<std::path::PathBuf>, index: u32, new_path: String) -> Self {
        Self {
            archive: archive.into(),
            index,
            new_path,
            encoding: NameEncoding::Auto,
        }
    }

    pub fn encoding(mut self, encoding: NameEncoding) -> Self {
        self.encoding = encoding;
        self
    }

    pub fn into_spec(self) -> JobSpec {
        JobSpec::Rename {
            archive: self.archive,
            index: self.index,
            new_path: self.new_path,
            encoding: self.encoding,
            password_hint: false,
        }
    }
}

/// Builder for the integrity test. Parameter-complete through `new`.
#[derive(Clone)]
pub struct TestJob {
    archive: std::path::PathBuf,
    encoding: NameEncoding,
}

impl TestJob {
    pub fn new(archive: impl Into<std::path::PathBuf>) -> Self {
        Self {
            archive: archive.into(),
            encoding: NameEncoding::Auto,
        }
    }

    pub fn encoding(mut self, encoding: NameEncoding) -> Self {
        self.encoding = encoding;
        self
    }

    pub fn into_spec(self) -> JobSpec {
        JobSpec::Test {
            archive: self.archive,
            encoding: self.encoding,
            password_hint: false,
        }
    }
}

/// Builder for the workspace-mode export: an explicit fs-path → archive-path
/// item list written out as a new archive. The item list is required and
/// normally non-empty (an empty manifest produces an empty archive).
#[derive(Clone)]
pub struct CompressItemsJob {
    target: std::path::PathBuf,
    items: Vec<crate::job::AddItem>,
    format: FormatSpec,
    encrypt_headers: bool,
}

impl CompressItemsJob {
    pub fn new(target: impl Into<std::path::PathBuf>) -> Self {
        Self {
            target: target.into(),
            items: Vec::new(),
            format: FormatSpec::SevenZip,
            encrypt_headers: false,
        }
    }

    pub fn items(mut self, items: Vec<crate::job::AddItem>) -> Self {
        self.items = items;
        self
    }

    pub fn format(mut self, format: FormatSpec) -> Self {
        self.format = format;
        self
    }

    pub fn encrypt_headers(mut self, encrypt: bool) -> Self {
        self.encrypt_headers = encrypt;
        self
    }

    /// Assembles the spec. `Err(())` — an empty manifest would silently
    /// produce an empty archive; the export dialog vetoes that itself.
    pub fn into_spec(self) -> Result<JobSpec, MissingField> {
        if self.items.is_empty() {
            return Err(MissingField("items"));
        }
        Ok(JobSpec::CompressItems {
            items: self.items,
            target: self.target,
            format: self.format,
            level: LevelSpec::default(),
            solid: None,
            volume: None,
            threads: None,
            encrypt_headers: self.encrypt_headers,
            password_hint: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::JobFile;
    use std::path::PathBuf;
    use std::sync::mpsc::channel;

    #[test]
    fn submit_without_engine_is_refused() {
        let jobs = Jobs::new(None);
        let spec = ExtractJob::new("C:/a.7z")
            .to("C:/out")
            .into_spec()
            .expect("spec builds");
        assert!(jobs.submit(spec, None).is_none());
    }

    #[test]
    fn extract_builder_defaults_to_the_neighbor_folder() {
        // The default target is the archive's own directory + the name with
        // its (possibly composite) archive suffix stripped — the shared
        // contract (ADR-0008).
        let spec = ExtractJob::new("C:/archives/a.tar.gz").into_spec();
        match spec {
            Ok(JobSpec::Extract { target, .. }) => {
                assert_eq!(target, PathBuf::from("C:\\archives\\a"));
            }
            other => panic!("wrong spec: {other:?}"),
        }
    }

    #[test]
    fn extract_builder_carries_last_used_values() {
        let spec = ExtractJob::new("C:/a.7z")
            .base(ExtractOptions {
                destination: PathBuf::from("C:/last"),
                overwrite: Some(OverwriteSpec::Skip),
                entire_archive: false,
                flatten: false,
                keep_broken: false,
                delete_source: false,
                background: false,
                open_folder: false,
            })
            .items(vec![3, 4])
            .into_spec()
            .expect("spec builds");
        match spec {
            JobSpec::Extract {
                archive,
                items,
                target,
                overwrite,
                encoding,
                password_hint,
                ..
            } => {
                assert_eq!(encoding, NameEncoding::Auto);
                assert_eq!(archive, PathBuf::from("C:/a.7z"));
                assert_eq!(items, vec![3, 4]);
                assert_eq!(target, PathBuf::from("C:/last"));
                assert_eq!(overwrite, OverwriteSpec::Skip);
                assert!(!password_hint);
            }
            other => panic!("wrong spec: {other:?}"),
        }
    }

    #[test]
    fn handle_conflict_answer_round_trips() {
        let (tx, rx) = channel::<TaskEvent>();
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        drop(tx); // nobody sends events here; we only exercise the controls

        let handle = JobHandle::replay(rx);
        handle.conflict_pending(reply_tx);
        assert!(
            handle.answer_conflict(false),
            "the first answer consumes the pending question"
        );
        assert!(!handle.answer_conflict(true), "nothing pending after it");
        assert_eq!(reply_rx.try_recv(), Ok(false));
    }

    #[test]
    fn update_builder_maps_the_operation_batch() {
        let ops = vec![
            bit7z_rs::EngineOp::Delete { archive_index: 3 },
            bit7z_rs::EngineOp::Add {
                fs_path: PathBuf::from("C:/w/a.txt"),
                archive_path: "a.txt".into(),
            },
        ];
        let spec = UpdateJob::new("C:/a.7z", ops.clone()).into_spec();
        match spec {
            JobSpec::Update {
                archive,
                ops: mapped,
                encoding,
                password_hint,
            } => {
                assert_eq!(encoding, NameEncoding::Auto);
                assert_eq!(archive, PathBuf::from("C:/a.7z"));
                assert_eq!(mapped, ops);
                assert!(!password_hint);
            }
            other => panic!("wrong spec: {other:?}"),
        }
    }

    #[test]
    fn update_spec_round_trips_through_a_job_file() {
        let spec = JobSpec::Update {
            archive: PathBuf::from("C:/a.7z"),
            ops: vec![bit7z_rs::EngineOp::Rename {
                archive_index: 2,
                new_path: "b.txt".into(),
            }],
            encoding: NameEncoding::Auto,
            password_hint: true,
        };
        let file = JobFile::new("job-2", spec);
        let parsed = JobFile::from_json(&file.to_json().expect("serializes")).expect("parses");
        assert_eq!(parsed, file);
    }

    #[test]
    fn thin_builders_are_parameter_complete() {
        let delete = DeleteJob::new("C:/a.7z", vec![1, 2]).into_spec();
        assert!(matches!(
            delete,
            JobSpec::Delete { ref indices, .. } if indices == &vec![1, 2]
        ));

        let rename = RenameJob::new("C:/a.7z", 3, "b.txt".into()).into_spec();
        assert!(matches!(
            rename,
            JobSpec::Rename { index: 3, ref new_path, .. } if new_path == "b.txt"
        ));

        assert!(matches!(
            TestJob::new("C:/a.7z").into_spec(),
            JobSpec::Test { .. }
        ));
    }

    #[test]
    fn compress_builder_defaults_and_overrides() {
        let spec = CompressJob::new("C:/docs", "C:/docs.7z").into_spec();
        match spec {
            JobSpec::Compress {
                inputs,
                target,
                format,
                encrypt_headers,
                ..
            } => {
                assert_eq!(inputs, vec![PathBuf::from("C:/docs")]);
                assert_eq!(target, PathBuf::from("C:/docs.7z"));
                assert_eq!(format, FormatSpec::SevenZip);
                assert!(!encrypt_headers);
            }
            other => panic!("wrong spec: {other:?}"),
        }

        let zip = CompressJob::new("C:/docs", "C:/docs.zip")
            .format(FormatSpec::Zip)
            .level(LevelSpec::Ultra)
            .solid(Some(false))
            .volume(Some(10 * 1024 * 1024))
            .encrypt_headers(true)
            .into_spec();
        match zip {
            JobSpec::Compress {
                format,
                level,
                solid,
                volume,
                encrypt_headers,
                ..
            } => {
                assert_eq!(format, FormatSpec::Zip);
                assert_eq!(level, LevelSpec::Ultra);
                assert_eq!(solid, Some(false));
                assert_eq!(volume, Some(10 * 1024 * 1024));
                assert!(encrypt_headers);
            }
            other => panic!("wrong spec: {other:?}"),
        }
    }

    #[test]
    fn compress_base_seeds_last_used_form() {
        let job = CompressJob::new("C:/docs", "C:/out.7z").base(CompressOptions {
            format: FormatSpec::Zip,
            level: LevelSpec::Fastest,
            solid: Some(true),
            volume: Some(1024),
            encrypt_headers: true,
        });
        match job.into_spec() {
            JobSpec::Compress {
                format,
                level,
                solid,
                volume,
                encrypt_headers,
                ..
            } => {
                assert_eq!(format, FormatSpec::Zip);
                assert_eq!(level, LevelSpec::Fastest);
                assert_eq!(solid, Some(true));
                assert_eq!(volume, Some(1024));
                assert!(encrypt_headers);
            }
            other => panic!("wrong spec: {other:?}"),
        }
    }

    #[test]
    fn compress_items_builder_requires_items() {
        let missing = CompressItemsJob::new("C:/out.7z").into_spec();
        assert_eq!(missing, Err(MissingField("items")));

        let spec = CompressItemsJob::new("C:/out.zip")
            .items(vec![crate::job::AddItem {
                fs_path: PathBuf::from("C:/w/a.txt"),
                archive_path: "a.txt".into(),
            }])
            .format(FormatSpec::Zip)
            .into_spec()
            .expect("spec builds");
        match spec {
            JobSpec::CompressItems { items, format, .. } => {
                assert_eq!(items.len(), 1);
                assert_eq!(format, FormatSpec::Zip);
            }
            other => panic!("wrong spec: {other:?}"),
        }
    }

    #[test]
    fn cancel_answers_pending_conflict_as_skip() {
        let (tx, rx) = channel::<TaskEvent>();
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        drop(tx);
        let handle = JobHandle::replay(rx);
        handle.conflict_pending(reply_tx);

        handle.cancel();
        assert_eq!(reply_rx.try_recv(), Ok(false));
        assert!(!handle.is_paused());
    }
}

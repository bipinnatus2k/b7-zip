//! The jobs domain (CONTEXT.md 作业服务): the single submission point for
//! every long-running archive operation and the bookkeeping for the ones in
//! flight. `submit` hides engine availability, the worker thread, event
//! marshaling and the control plane; UI surfaces (status-bar segment, tasks
//! panel, finish toasts) subscribe and read, never own.
//!
//! Layering note: `task` is UI-free by Cargo graph; this module wraps
//! `task::Jobs` into gpui entities and must never grow view code either.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{SyncSender, TryRecvError};
use std::time::Duration;

use bit7z_rs::ArchiveEngine;
use gpui::{AppContext as _, Context, Entity, EventEmitter, SharedString, Subscription, Task};
use password::Password;
use task::{JobHandle, JobSpec, TaskErrorClass, TaskEvent};

/// How often the per-job pump drains the engine's event stream. Progress
/// renders at ~10 Hz; cancel/pause travel on flags and are not delayed by
/// this (ADR-0003 决定 4). Tests advance the virtual clock by this step to
/// drive the pump.
pub(crate) const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Completed jobs stay inspectable for a while (the tasks panel's recent
/// list) before the ring evicts them.
const RECENT_CAP: usize = 16;

/// Why a submission was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SubmitError {
    /// The engine never came up (CONTEXT.md 引擎可用性). The gate in front of
    /// the action shows `ArchiveService`'s reason; this is the last line of
    /// defense, so it carries no reason of its own.
    #[error("the archive engine is unavailable")]
    EngineUnavailable,
}

/// How a submitted job ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobOutcome {
    Succeeded,
    Cancelled,
    Failed(TaskErrorClass, SharedString),
}

impl JobOutcome {
    /// Classifies a runner `Finished` event. A `Cancelled` classification is
    /// only produced from the engine's typed error — never string-matched.
    fn classify(success: bool, message: String, error: Option<TaskErrorClass>) -> Self {
        match (success, error) {
            (true, _) => Self::Succeeded,
            (false, Some(TaskErrorClass::Cancelled)) => Self::Cancelled,
            (false, Some(kind)) => Self::Failed(kind, SharedString::from(message)),
            (false, None) => Self::Failed(TaskErrorClass::Other, SharedString::from(message)),
        }
    }
}

/// The lifecycle phase of one job. Pause is deliberately not a phase: while
/// paused the engine blocks in its progress callback and no events flow, so
/// the last [`JobProgress`] snapshot stays valid — the flag renders instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobPhase {
    Running,
    /// The engine thread is parked on an overwrite question (ADR-0003 决定 11):
    /// it stays here until someone answers through [`Job::answer_conflict`]
    /// (the tasks panel is the fallback responder) or cancels — cancel
    /// answers with "skip".
    AwaitingConflict {
        path: SharedString,
    },
    Finished(JobOutcome),
}

/// A progress snapshot: bytes moved so far, total estimate, and the file
/// currently being processed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JobProgress {
    processed: u64,
    total: u64,
    file: Option<SharedString>,
}

impl JobProgress {
    pub fn processed(&self) -> u64 {
        self.processed
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    pub fn file(&self) -> Option<&SharedString> {
        self.file.as_ref()
    }
}

/// What a job announces. Progress and conflict transitions are plain
/// `notify` churn (observers re-read [`Job::phase`]/[`Job::progress`]); only
/// the terminal transition is a typed event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobEvent {
    Finished(JobOutcome),
}

/// One submitted job: the control plane of a running engine operation plus
/// the state progress surfaces read. Pure state — rendering lives in the
/// tasks panel and status-bar segment.
pub struct Job {
    handle: JobHandle,
    title: SharedString,
    /// The folder to reveal when the job fully succeeded ("解压后自动打开
    /// 所在文件夹"); `None` means the job has no such intent.
    open_folder_path: Option<std::path::PathBuf>,
    progress: JobProgress,
    phase: JobPhase,
    /// The event pump; held so it lives exactly as long as the entity.
    _pump: Task<()>,
}

impl EventEmitter<JobEvent> for Job {}

impl Job {
    /// Wraps a handle (from [`JobService::submit`], or a replay handle in
    /// tests) and starts the polling pump.
    pub(crate) fn new(
        handle: JobHandle,
        title: SharedString,
        open_folder_path: Option<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) -> Self {
        let pump = cx.spawn(async move |this, cx| {
            loop {
                let mut finished = false;
                let alive = this
                    .update(cx, |job, cx| {
                        loop {
                            // Bind the event first so the receiver borrow ends
                            // before the mutable phase updates run.
                            let event = match job.handle.events().try_recv() {
                                Ok(event) => event,
                                Err(TryRecvError::Empty) => break,
                                Err(TryRecvError::Disconnected) => {
                                    // The worker died without a `Finished` event
                                    // (panic or early return). Surface it as a
                                    // failure instead of leaving the job Running.
                                    if !finished {
                                        job.apply_finished(
                                            JobOutcome::classify(
                                                false,
                                                "作业线程异常退出".to_string(),
                                                Some(TaskErrorClass::Other),
                                            ),
                                            cx,
                                        );
                                    }
                                    finished = true;
                                    break;
                                }
                            };
                            match event {
                                TaskEvent::Progress { processed, total } => {
                                    job.apply_progress(processed, total, cx);
                                }
                                TaskEvent::FileStarted { path } => job.apply_file(path, cx),
                                TaskEvent::OverwriteConflict { path, reply } => {
                                    job.apply_conflict(path, reply, cx);
                                }
                                TaskEvent::Finished {
                                    success,
                                    message,
                                    error,
                                } => {
                                    job.apply_finished(
                                        JobOutcome::classify(success, message, error),
                                        cx,
                                    );
                                    finished = true;
                                }
                            }
                        }
                    })
                    .is_ok();
                if !alive || finished {
                    return;
                }
                cx.background_executor().timer(POLL_INTERVAL).await;
            }
        });
        Self {
            handle,
            title,
            open_folder_path,
            progress: JobProgress::default(),
            phase: JobPhase::Running,
            _pump: pump,
        }
    }

    /// The folder to reveal in the shell when this job fully succeeded, or
    /// `None` when the job carries no such intent.
    pub fn open_folder_path(&self) -> Option<&std::path::Path> {
        self.open_folder_path.as_deref()
    }

    /// The display title, derived from the spec at submission time.
    pub fn title(&self) -> &SharedString {
        &self.title
    }

    pub fn phase(&self) -> &JobPhase {
        &self.phase
    }

    pub fn progress(&self) -> &JobProgress {
        &self.progress
    }

    pub fn is_paused(&self) -> bool {
        self.handle.is_paused()
    }

    /// Aborts the job: unparks a paused engine and answers a pending
    /// overwrite question with "skip" so the worker cannot wait forever.
    /// Nothing is cleaned up here — the half-written target stays on disk
    /// (ADR-0003 决定 9); annotating that is the presenter's job.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        self.handle.cancel();
        cx.notify();
    }

    pub fn set_paused(&mut self, paused: bool, cx: &mut Context<Self>) {
        self.handle.set_paused(paused);
        cx.notify();
    }

    /// Answers the pending overwrite question. `false` when nothing was
    /// pending; on a real answer the phase returns to [`JobPhase::Running`]
    /// (the engine resumes with its last progress snapshot intact).
    pub fn answer_conflict(&mut self, overwrite: bool, cx: &mut Context<Self>) -> bool {
        let answered = self.handle.answer_conflict(overwrite);
        if answered && matches!(self.phase, JobPhase::AwaitingConflict { .. }) {
            self.phase = JobPhase::Running;
            cx.notify();
        }
        answered
    }

    fn apply_progress(&mut self, processed: u64, total: u64, cx: &mut Context<Self>) {
        if matches!(self.phase, JobPhase::Finished(_)) {
            return;
        }
        // Progress flowing again after a conflict means the worker resumed —
        // either answered or cancelled (which answers with skip).
        if matches!(self.phase, JobPhase::AwaitingConflict { .. }) {
            self.phase = JobPhase::Running;
        }
        self.progress = JobProgress {
            processed,
            total,
            file: self.progress.file.clone(),
        };
        cx.notify();
    }

    fn apply_file(&mut self, path: String, cx: &mut Context<Self>) {
        if matches!(self.phase, JobPhase::Finished(_)) {
            return;
        }
        if matches!(self.phase, JobPhase::AwaitingConflict { .. }) {
            self.phase = JobPhase::Running;
        }
        self.progress.file = Some(path.into());
        cx.notify();
    }

    fn apply_conflict(&mut self, path: String, reply: SyncSender<bool>, cx: &mut Context<Self>) {
        if matches!(self.phase, JobPhase::Finished(_)) {
            return;
        }
        self.handle.conflict_pending(reply);
        self.phase = JobPhase::AwaitingConflict { path: path.into() };
        cx.notify();
    }

    fn apply_finished(&mut self, outcome: JobOutcome, cx: &mut Context<Self>) {
        if matches!(self.phase, JobPhase::Finished(_)) {
            return;
        }
        self.phase = JobPhase::Finished(outcome.clone());
        cx.emit(JobEvent::Finished(outcome));
        cx.notify();
    }
}

/// What the job service announces. Surfaces subscribe to these instead of
/// polling the service.
#[derive(Clone, Debug)]
pub enum JobServiceEvent {
    Started(Entity<Job>),
    Finished(Entity<Job>, JobOutcome),
}

/// The process-wide job service (CONTEXT.md 作业服务): owns the
/// [`task::Jobs`] submission funnel and the registry of live jobs.
pub struct JobService {
    jobs: task::Jobs,
    active: Vec<Entity<Job>>,
    recent: VecDeque<Entity<Job>>,
    /// One subscription per active job, dropped when the job finishes — a
    /// subscription outliving its job would pin the entity forever.
    _subscriptions: Vec<(Entity<Job>, Subscription)>,
}

impl EventEmitter<JobServiceEvent> for JobService {}

impl JobService {
    /// The engine capability is a boot-time fact shared with
    /// [`ArchiveService`](crate::ArchiveService) (ADR-0003 决定 12); `None`
    /// is degraded mode — submissions are refused.
    pub fn new(engine: Option<Arc<dyn ArchiveEngine>>) -> Self {
        Self {
            jobs: task::Jobs::new(engine),
            active: Vec::new(),
            recent: VecDeque::new(),
            _subscriptions: Vec::new(),
        }
    }

    /// Submits a job onto a worker thread. The spec's password hint is
    /// normalized by `task::Jobs::submit`; the password itself travels only
    /// through this parameter, never into any persisted form.
    pub fn submit(
        &mut self,
        spec: JobSpec,
        password: Option<&Password>,
        cx: &mut Context<Self>,
    ) -> Result<Entity<Job>, SubmitError> {
        let title = derive_title(&spec);
        // "解压后自动打开所在文件夹": the intent rides the spec; the job
        // surfaces it to the shell through its Finished event.
        let open_folder_path = match &spec {
            JobSpec::Extract { target, open_folder, .. } if *open_folder => {
                Some(target.clone())
            }
            _ => None,
        };
        let Some(handle) = self.jobs.submit(spec, password) else {
            return Err(SubmitError::EngineUnavailable);
        };
        let job = cx.new(|cx| Job::new(handle, title, open_folder_path, cx));
        self._subscriptions
            .push((job.clone(), cx.subscribe(&job, Self::on_job_event)));
        self.active.push(job.clone());
        cx.emit(JobServiceEvent::Started(job.clone()));
        Ok(job)
    }

    /// The jobs currently in flight, in submission order.
    pub fn active(&self) -> &[Entity<Job>] {
        &self.active
    }

    /// Recently finished jobs (newest last), kept for the tasks panel until
    /// the ring evicts them.
    pub fn recent(&self) -> &VecDeque<Entity<Job>> {
        &self.recent
    }

    fn on_job_event(&mut self, job: Entity<Job>, event: &JobEvent, cx: &mut Context<Self>) {
        let outcome = match event {
            JobEvent::Finished(outcome) => outcome,
        };
        // Retire the job's subscription after the callback returns — dropping
        // a subscription from inside its own handler is re-entrant, and a
        // surviving subscription would pin the finished entity forever.
        let service = cx.weak_entity();
        let job_for_retire = job.clone();
        cx.defer(move |cx| {
            service
                .update(cx, |this, _| {
                    this._subscriptions
                        .retain(|(active, _)| active.entity_id() != job_for_retire.entity_id());
                })
                .ok();
        });
        self.active
            .retain(|active| active.entity_id() != job.entity_id());
        self.recent.push_back(job.clone());
        while self.recent.len() > RECENT_CAP {
            self.recent.pop_front();
        }
        cx.emit(JobServiceEvent::Finished(job.clone(), outcome.clone()));
        cx.notify();
    }
}

/// Derives the display title from the spec — one phrase per operation with
/// the key file name.
pub(crate) fn derive_title(spec: &JobSpec) -> SharedString {
    fn name(path: &std::path::Path) -> String {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned())
    }
    match spec {
        JobSpec::Compress { target, .. } | JobSpec::CompressItems { target, .. } => {
            format!("正在压缩 → {}", name(target)).into()
        }
        JobSpec::Extract { archive, .. } => format!("正在解压 {}", name(archive)).into(),
        JobSpec::Test { archive, .. } => format!("正在测试 {}", name(archive)).into(),
        JobSpec::Add { archive, .. } => format!("正在添加到 {}", name(archive)).into(),
        JobSpec::Update { archive, .. } => format!("正在提交 {} 的变更", name(archive)).into(),
        JobSpec::Delete { archive, .. } => format!("正在删除 {} 中的条目", name(archive)).into(),
        JobSpec::Rename { archive, .. } => format!("正在重命名 {} 中的条目", name(archive)).into(),
        JobSpec::NewFolder { archive, .. } => {
            format!("正在于 {} 中新建文件夹", name(archive)).into()
        }
        JobSpec::Checksum { path, .. } => format!("正在校验 {}", name(path)).into(),
    }
}

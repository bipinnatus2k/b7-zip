//! Seam tests for the application services. Four agreed seams:
//!
//! 1. `ArchiveService` availability readers — an unavailable engine surfaces
//!    its reason verbatim (engine-missing is a product state, not an error).
//! 2. `UpdateService` stub contract — inert stubs fail without touching
//!    status or emitting events.
//! 3. `app_services` startup + `AppServices::global` — startup installs the
//!    aggregate exactly once, readable from anywhere (driven through
//!    `install` with a fixed availability; a real DLL probe would make the
//!    test machine-dependent).
//! 4. `JobService`/`Job` submission contract (ADR-0003/ADR-0011) — replay-driven
//!    phase/progress/conflict transitions plus mock-engine integrations. Most
//!    replay tests end by sending `Finished`; the disconnect test drops the
//!    sender and expects the pump to synthesize a failure (ADR-0011).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use bit7z_rs::{
    ArchiveEngine, ArchiveEntry, ArchiveEntryBuilder, ArchiveError, CompressOptions,
    ExtractOptions, TestResult,
};
use gpui::{App, AppContext as _, Entity, TestAppContext};
use password::Password;
use task::{
    AddItem, CompressItemsJob, CompressJob, DeleteJob, ExtractJob, JobHandle, RenameJob,
    TaskErrorClass, TaskEvent, TestJob,
};

use crate::{
    AppServices, ArchiveAvailability, ArchiveService, Job, JobOutcome, JobPhase, JobService,
    SubmitError, UpdateService, UpdateServiceError, UpdateStatus, install,
};

/// Drives the polled pump to a terminal state. `run_until_parked` does not
/// advance the test scheduler's virtual clock (the dispatcher only runs
/// already-expired timers), and the pump parks on a `POLL_INTERVAL` timer in
/// every round that doesn't drain `Finished` — so each parked round needs one
/// explicit clock step (ADR-0003 测试策略).
fn advance_until(cx: &mut TestAppContext, done: impl Fn(&mut App) -> bool) {
    for _ in 0..10_000 {
        cx.run_until_parked();
        if cx.update(|cx| done(cx)) {
            return;
        }
        cx.executor().advance_clock(crate::jobs::POLL_INTERVAL);
    }
    panic!("the polled job never reached its expected state");
}

/// Registers an observer that answers the first surfaced overwrite question
/// with `overwrite` and then runs `after` (replay tests end the job there;
/// service tests let the worker continue on its own). Returns the answered
/// flag so the test can assert the observer actually ran.
fn answer_first_conflict(
    cx: &mut App,
    job: &Entity<Job>,
    overwrite: bool,
    after: impl Fn(&mut App) + 'static,
) -> Arc<AtomicBool> {
    let answered = Arc::new(AtomicBool::new(false));
    let answered_for_handler = answered.clone();
    cx.observe(job, move |job, cx| {
        if answered_for_handler.load(Ordering::Relaxed) {
            return;
        }
        if matches!(job.read(cx).phase(), JobPhase::AwaitingConflict { .. }) {
            answered_for_handler.store(true, Ordering::Relaxed);
            job.update(cx, |job, cx| {
                assert!(job.answer_conflict(overwrite, cx), "conflict was pending");
            });
            after(cx);
        }
    })
    .detach();
    answered
}

#[test]
fn unavailable_archive_service_surfaces_reason() {
    let service = ArchiveService::new(ArchiveAvailability::unavailable("engine dll missing"));

    assert!(!service.is_ready());
    assert!(matches!(
        service.availability(),
        ArchiveAvailability::Unavailable(_)
    ));
    let reason = service
        .engine()
        .err()
        .expect("engine should be unavailable");
    assert_eq!(reason.as_ref(), "engine dll missing");
}

#[gpui::test]
async fn update_stubs_fail_without_touching_status(cx: &mut gpui::TestAppContext) {
    let (service, check, download, install) = cx.update(|cx| {
        let service = cx.new(|_| UpdateService::new());
        let check = service.update(cx, |s, _| s.check_for_update());
        let download = service.update(cx, |s, _| s.download());
        let install = service.update(cx, |s, _| s.install());
        (service, check, download, install)
    });

    assert_eq!(check.await, Err(UpdateServiceError::NotYetWired));
    assert_eq!(download.await, Err(UpdateServiceError::NotYetWired));
    install.await;

    cx.update(|cx| assert_eq!(service.read(cx).status(), &UpdateStatus::Idle));
}

#[gpui::test]
fn install_installs_app_services(cx: &mut App) {
    install(cx, ArchiveAvailability::unavailable("test"));

    let services = AppServices::global(cx);
    assert_eq!(services.update().read(cx).status(), &UpdateStatus::Idle);
    assert!(!services.archive().read(cx).is_ready());
    assert!(services.jobs().read(cx).active().is_empty());
    // The session registry comes up empty; sessions register later.
    assert!(services.sessions().read(cx).store().all().is_empty());
}

#[gpui::test]
fn toast_hub_delivers_and_stays_quiet(cx: &mut gpui::TestAppContext) {
    cx.update(crate::ToastHub::install);
    let toaster = cx.update(|cx| cx.new(|_| ely_core::feedback::Toaster::default()));
    cx.update(|cx| {
        crate::ToastHub::global(cx).register(991, toaster.downgrade());
        crate::push_toast_everywhere(
            cx,
            ely_core::feedback::Toast::new("提交被拒")
                .severity(ely_core::primitives::Severity::Warning),
        );
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let shown = toaster.read(cx).shown();
        assert_eq!(shown.len(), 1, "the toast landed: {shown:?}");
        assert_eq!(shown[0].0, "提交被拒");
    });

    // A push after the destination entity is dropped stays quiet.
    cx.update(move |cx| {
        drop(toaster);
        crate::push_toast_everywhere(
            cx,
            ely_core::feedback::Toast::new("second"),
        );
    });
    cx.run_until_parked();
}

#[gpui::test]
fn submit_without_engine_is_refused(cx: &mut App) {
    install(cx, ArchiveAvailability::unavailable("test"));

    let services = AppServices::global(cx);
    let result = services.jobs().update(cx, |jobs, cx| {
        jobs.submit(
            CompressJob::new("C:/src", "C:/out.7z").into_spec(),
            None,
            cx,
        )
    });
    assert!(matches!(result, Err(SubmitError::EngineUnavailable)));
}

/// "解压后自动打开所在文件夹": the spec's open-folder flag becomes the
/// job's reveal path at submission; a plain extract carries none.
#[gpui::test]
fn submit_captures_the_open_folder_intent(cx: &mut App) {
    install(
        cx,
        ArchiveAvailability::Ready(Arc::new(MockEngine::new(MockMode::Instant))),
    );
    let jobs = AppServices::global(cx).jobs().clone();

    let job = jobs
        .update(cx, |jobs, cx| {
            jobs.submit(
                task::ExtractJob::new("C:/a.7z")
                    .to("C:/out")
                    .open_folder(true)
                    .into_spec()
                    .expect("spec builds"),
                None,
                cx,
            )
        })
        .expect("submitted");
    assert_eq!(
        job.read(cx).open_folder_path(),
        Some(std::path::Path::new("C:/out")),
        "the flagged extract job carries its target as the reveal path"
    );

    let plain = jobs
        .update(cx, |jobs, cx| {
            jobs.submit(
                task::ExtractJob::new("C:/b.7z")
                    .to("C:/out-b")
                    .into_spec()
                    .expect("spec builds"),
                None,
                cx,
            )
        })
        .expect("submitted");
    assert_eq!(plain.read(cx).open_folder_path(), None);
}

#[gpui::test]
fn job_replays_progress_then_finishes(cx: &mut TestAppContext) {
    let (tx, rx) = mpsc::channel::<TaskEvent>();
    let job = cx.update(|cx| cx.new(|cx| Job::new(JobHandle::replay(rx), "回放作业".into(), None, cx)));

    tx.send(TaskEvent::Progress {
        processed: 2,
        total: 10,
    })
    .unwrap();
    tx.send(TaskEvent::FileStarted {
        path: "docs/a.txt".into(),
    })
    .unwrap();
    tx.send(TaskEvent::Finished {
        success: true,
        message: "ok".into(),
        error: None,
    })
    .unwrap();
    cx.run_until_parked();

    cx.update(|cx| {
        let job = job.read(cx);
        assert_eq!(job.phase(), &JobPhase::Finished(JobOutcome::Succeeded));
        assert_eq!(job.progress().processed(), 2);
        assert_eq!(job.progress().total(), 10);
        assert_eq!(
            job.progress().file().map(|file| file.as_ref()),
            Some("docs/a.txt")
        );
    });
}

#[gpui::test]
fn disconnected_event_channel_fails_the_job(cx: &mut TestAppContext) {
    let (tx, rx) = mpsc::channel::<TaskEvent>();
    drop(tx);
    let job = cx.update(|cx| cx.new(|cx| Job::new(JobHandle::replay(rx), "断线作业".into(), None, cx)));

    advance_until(cx, |cx| {
        matches!(job.read(cx).phase(), JobPhase::Finished(_))
    });

    cx.update(|cx| match job.read(cx).phase() {
        JobPhase::Finished(JobOutcome::Failed(kind, message)) => {
            assert_eq!(*kind, TaskErrorClass::Other);
            assert_eq!(message.as_ref(), "作业线程异常退出");
        }
        other => panic!("unexpected phase: {other:?}"),
    });
}

#[gpui::test]
fn pause_flag_round_trips(cx: &mut TestAppContext) {
    let (tx, rx) = mpsc::channel::<TaskEvent>();
    let job = cx.update(|cx| cx.new(|cx| Job::new(JobHandle::replay(rx), "暂停作业".into(), None, cx)));

    cx.update(|cx| {
        job.update(cx, |job, cx| {
            job.set_paused(true, cx);
            assert!(job.is_paused());
            job.set_paused(false, cx);
            assert!(!job.is_paused());
        });
    });

    // Wind the pump down so no timer loop outlives the test.
    tx.send(TaskEvent::Finished {
        success: true,
        message: "ok".into(),
        error: None,
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui::test]
fn conflict_surfaces_and_answer_resumes(cx: &mut TestAppContext) {
    let (tx, rx) = mpsc::channel::<TaskEvent>();
    let (reply_tx, reply_rx) = mpsc::sync_channel::<bool>(1);
    let job = cx.update(|cx| cx.new(|cx| Job::new(JobHandle::replay(rx), "冲突作业".into(), None, cx)));

    let job_for_after = job.clone();
    let tx_for_after = tx.clone();
    let answered = cx.update(|cx| {
        answer_first_conflict(cx, &job, true, move |cx| {
            assert_eq!(*job_for_after.read(cx).phase(), JobPhase::Running);
            // Replay mode has no worker: end the job from the test side.
            tx_for_after
                .send(TaskEvent::Finished {
                    success: true,
                    message: "ok".into(),
                    error: None,
                })
                .unwrap();
        })
    });

    tx.send(TaskEvent::OverwriteConflict {
        path: "dest.bin".into(),
        reply: reply_tx,
    })
    .unwrap();
    advance_until(cx, |cx| {
        matches!(job.read(cx).phase(), JobPhase::Finished(_))
    });

    assert_eq!(reply_rx.try_recv(), Ok(true));
    assert!(answered.load(Ordering::Relaxed));
    cx.update(|cx| {
        assert_eq!(
            job.read(cx).phase(),
            &JobPhase::Finished(JobOutcome::Succeeded)
        );
    });
}

#[gpui::test]
fn cancel_answers_pending_conflict_as_skip(cx: &mut TestAppContext) {
    let (tx, rx) = mpsc::channel::<TaskEvent>();
    let (reply_tx, reply_rx) = mpsc::sync_channel::<bool>(1);
    let job = cx.update(|cx| cx.new(|cx| Job::new(JobHandle::replay(rx), "取消作业".into(), None, cx)));

    let answered = Arc::new(AtomicBool::new(false));
    let answered_for_handler = answered.clone();
    let tx_for_handler = tx.clone();
    cx.update(|cx| {
        cx.observe(&job, move |job, cx| {
            if answered_for_handler.load(Ordering::Relaxed) {
                return;
            }
            if matches!(job.read(cx).phase(), JobPhase::AwaitingConflict { .. }) {
                answered_for_handler.store(true, Ordering::Relaxed);
                job.update(cx, |job, cx| job.cancel(cx));
                // The cancelled worker reports the typed cancellation.
                tx_for_handler
                    .send(TaskEvent::Finished {
                        success: false,
                        message: "operation cancelled".into(),
                        error: Some(TaskErrorClass::Cancelled),
                    })
                    .unwrap();
            }
        })
        .detach();
    });

    tx.send(TaskEvent::OverwriteConflict {
        path: "dest.bin".into(),
        reply: reply_tx,
    })
    .unwrap();
    advance_until(cx, |cx| {
        matches!(job.read(cx).phase(), JobPhase::Finished(_))
    });

    assert_eq!(reply_rx.try_recv(), Ok(false), "cancel answers with skip");
    cx.update(|cx| {
        assert_eq!(
            job.read(cx).phase(),
            &JobPhase::Finished(JobOutcome::Cancelled)
        );
    });
}

#[gpui::test]
fn service_submits_mock_job_to_completion(cx: &mut TestAppContext) {
    let engine = Arc::new(MockEngine::new(MockMode::Instant));
    let service = cx.update(|cx| cx.new(|_| JobService::new(Some(engine.clone()))));

    let events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let events_for_handler = events.clone();
    cx.update(|cx| {
        cx.subscribe(&service, move |_service, event, _cx| {
            events_for_handler
                .lock()
                .expect("events lock")
                .push(format!("{event:?}"));
        })
        .detach();
    });

    let job = cx.update(|cx| {
        service
            .update(cx, |service, cx| {
                service.submit(
                    CompressJob::new("C:/src", "C:/out.7z").into_spec(),
                    None,
                    cx,
                )
            })
            .expect("engine is available")
    });
    advance_until(cx, |cx| {
        matches!(job.read(cx).phase(), JobPhase::Finished(_))
    });

    cx.update(|cx| {
        assert_eq!(
            job.read(cx).phase(),
            &JobPhase::Finished(JobOutcome::Succeeded)
        );
        assert_eq!(job.read(cx).progress().total(), 4);
        assert_eq!(
            job.read(cx).progress().file().map(|file| file.as_ref()),
            Some("a.bin")
        );
        let service = service.read(cx);
        assert!(service.active().is_empty(), "finished job left active");
        assert_eq!(service.recent().len(), 1);
    });
    assert_eq!(
        events.lock().expect("events lock").len(),
        2,
        "exactly Started and Finished: {:?}",
        events.lock().expect("events lock")
    );
}

#[gpui::test]
fn service_cancelled_mock_job_reports_cancelled(cx: &mut TestAppContext) {
    let saw_cancel = Arc::new(AtomicBool::new(false));
    let engine = Arc::new(MockEngine::new(MockMode::SpinUntilCancel {
        saw_cancel: saw_cancel.clone(),
    }));
    let service = cx.update(|cx| cx.new(|_| JobService::new(Some(engine.clone()))));

    let job = cx.update(|cx| {
        service
            .update(cx, |service, cx| {
                service.submit(
                    CompressJob::new("C:/src", "C:/out.7z").into_spec(),
                    None,
                    cx,
                )
            })
            .expect("engine is available")
    });
    // Cancel before pumping: the worker only observes the flag.
    cx.update(|cx| job.update(cx, |job, cx| job.cancel(cx)));
    advance_until(cx, |cx| {
        matches!(job.read(cx).phase(), JobPhase::Finished(_))
    });

    cx.update(|cx| {
        assert_eq!(
            job.read(cx).phase(),
            &JobPhase::Finished(JobOutcome::Cancelled)
        );
        assert!(service.read(cx).active().is_empty());
    });
    assert!(saw_cancel.load(Ordering::Relaxed), "cancel was observed");
}

#[gpui::test]
fn overwrite_conflict_is_answered_through_the_service(cx: &mut TestAppContext) {
    let answers: Arc<Mutex<Vec<bool>>> = Arc::new(Mutex::new(Vec::new()));
    let engine = Arc::new(MockEngine::new(MockMode::ConflictOnExtract {
        answers: answers.clone(),
    }));
    let service = cx.update(|cx| cx.new(|_| JobService::new(Some(engine.clone()))));

    let job = cx.update(|cx| {
        service
            .update(cx, |service, cx| {
                let spec = ExtractJob::new("C:/a.7z")
                    .to(std::env::temp_dir().join("b7zfm-jobs-test-out"))
                    .into_spec()
                    .expect("spec builds");
                service.submit(spec, None, cx)
            })
            .expect("engine is available")
    });

    let answered = cx.update(|cx| answer_first_conflict(cx, &job, false, |_| {}));
    advance_until(cx, |cx| {
        matches!(job.read(cx).phase(), JobPhase::Finished(_))
    });

    cx.update(|cx| {
        assert_eq!(
            job.read(cx).phase(),
            &JobPhase::Finished(JobOutcome::Succeeded)
        );
    });
    assert_eq!(
        answers.lock().expect("answers lock").as_slice(),
        [false],
        "the responder's skip reached the engine"
    );
    assert!(answered.load(Ordering::Relaxed));
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join("b7zfm-jobs-test-out"));
}

#[test]
fn job_titles_derive_from_specs() {
    assert_eq!(
        crate::jobs::derive_title(&CompressJob::new("C:/src", "C:/out.7z").into_spec()),
        "正在压缩 → out.7z"
    );
    assert_eq!(
        crate::jobs::derive_title(
            &CompressItemsJob::new("C:/out.zip")
                .items(vec![AddItem {
                    fs_path: PathBuf::from("C:/w/a.txt"),
                    archive_path: "a.txt".into(),
                }])
                .into_spec()
                .expect("items present")
        ),
        "正在压缩 → out.zip"
    );
    assert_eq!(
        crate::jobs::derive_title(
            &ExtractJob::new("C:/a.7z")
                .to("C:/out")
                .into_spec()
                .expect("destination present")
        ),
        "正在解压 a.7z"
    );
    assert_eq!(
        crate::jobs::derive_title(&TestJob::new("C:/a.7z").into_spec()),
        "正在测试 a.7z"
    );
    assert_eq!(
        crate::jobs::derive_title(&DeleteJob::new("C:/a.7z", vec![1, 2]).into_spec()),
        "正在删除 a.7z 中的条目"
    );
    assert_eq!(
        crate::jobs::derive_title(&RenameJob::new("C:/a.7z", 3, "b.txt".into()).into_spec()),
        "正在重命名 a.7z 中的条目"
    );
    assert_eq!(
        crate::jobs::derive_title(&task::JobSpec::Add {
            archive: PathBuf::from("C:/a.7z"),
            items: vec![],
            encoding: task::NameEncoding::Auto,
            password_hint: false,
        }),
        "正在添加到 a.7z"
    );
    assert_eq!(
        crate::jobs::derive_title(&task::JobSpec::NewFolder {
            archive: PathBuf::from("C:/a.7z"),
            folder_path: "new".into(),
            encoding: task::NameEncoding::Auto,
            password_hint: false,
        }),
        "正在于 a.7z 中新建文件夹"
    );
}

#[derive(Clone)]
enum MockMode {
    /// Compress reports a little progress and succeeds immediately.
    Instant,
    /// Compress spins until the cancel flag is observed, then fails typed.
    SpinUntilCancel { saw_cancel: Arc<AtomicBool> },
    /// Extract blocks on the overwrite question and records the answer.
    ConflictOnExtract { answers: Arc<Mutex<Vec<bool>>> },
}

/// A scripted engine: each mode drives one seam. Operations the tests don't
/// exercise refuse instead of blocking, so no test can hang on the engine.
struct MockEngine {
    mode: MockMode,
}

impl MockEngine {
    fn new(mode: MockMode) -> Self {
        Self { mode }
    }
}

impl ArchiveEngine for MockEngine {
    fn list(
        &self,
        _path: &Path,
        _password: Option<&Password>,
        _encoding: bit7z_rs::NameEncoding,
    ) -> Result<bit7z_rs::ArchiveListing, ArchiveError> {
        Ok(bit7z_rs::ArchiveListing {
            entries: vec![ArchiveEntryBuilder::new(0, "a.bin", "a.bin").build()],
            decoding: None,
        })
    }

    fn archive_comment(
        &self,
        _path: &Path,
        _password: Option<&Password>,
    ) -> Result<Option<String>, ArchiveError> {
        Ok(None)
    }

    fn extract(
        &self,
        _path: &Path,
        _indices: &[u32],
        _dest: &Path,
        _password: Option<&Password>,
        options: &ExtractOptions,
    ) -> Result<(), ArchiveError> {
        match &self.mode {
            MockMode::ConflictOnExtract { answers } => {
                if let Some(on_conflict) = &options.on_conflict {
                    let overwrite = on_conflict("dest.bin");
                    answers.lock().expect("answers lock").push(overwrite);
                }
                Ok(())
            }
            _ => Err(ArchiveError::UnsupportedOperation("mock".into())),
        }
    }

    fn extract_to_buffer(
        &self,
        _path: &Path,
        _index: u32,
        _password: Option<&Password>,
    ) -> Result<Vec<u8>, ArchiveError> {
        Err(ArchiveError::UnsupportedOperation("mock".into()))
    }

    fn test(&self, _path: &Path, _password: Option<&Password>) -> Result<TestResult, ArchiveError> {
        Err(ArchiveError::UnsupportedOperation("mock".into()))
    }

    fn compress(
        &self,
        _inputs: &[PathBuf],
        _target: &Path,
        options: &CompressOptions,
    ) -> Result<(), ArchiveError> {
        match &self.mode {
            MockMode::Instant => {
                if let Some(progress) = &options.progress {
                    progress(1, 4);
                    progress(4, 4);
                }
                if let Some(file) = &options.file {
                    file("a.bin");
                }
                Ok(())
            }
            MockMode::SpinUntilCancel { saw_cancel } => {
                for _ in 0..50_000 {
                    if let Some(cancel) = &options.cancel
                        && cancel.load(Ordering::Relaxed)
                    {
                        saw_cancel.store(true, Ordering::Relaxed);
                        return Err(ArchiveError::Cancelled);
                    }
                    std::thread::yield_now();
                }
                Err(ArchiveError::Cancelled)
            }
            MockMode::ConflictOnExtract { .. } => {
                Err(ArchiveError::UnsupportedOperation("mock".into()))
            }
        }
    }

    fn update(
        &self,
        _path: &Path,
        _ops: &[bit7z_rs::EngineOp],
        _password: Option<&Password>,
        _encoding: bit7z_rs::NameEncoding,
    ) -> Result<(), ArchiveError> {
        Err(ArchiveError::UnsupportedOperation("mock".into()))
    }

    fn is_encrypted(&self, _path: &Path) -> Result<bool, ArchiveError> {
        Ok(false)
    }

    fn is_header_encrypted(&self, _path: &Path) -> Result<bool, ArchiveError> {
        Ok(false)
    }
}

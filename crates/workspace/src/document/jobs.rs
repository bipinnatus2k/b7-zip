//! The task-pipeline glue: every long operation runs as a JobSpec on the
//! shared TaskRunner and reports through the WinRAR-style progress page.
//! This module owns that assembly plus the post-write reload semantics.

use super::ArchiveWorkspace;
use crate::globals;
use crate::session_lock;
use gpui::{App, AppContext, Context, SharedString, Window};
use gpui_kit::component::WindowExt as _;
use task::JobSpec;

/// The progress page headline for a job.
fn progress_title(spec: &JobSpec) -> SharedString {
    match spec {
        JobSpec::Extract { archive, .. } => format!("Extracting {}", archive.display()).into(),
        JobSpec::Compress { target, .. } => format!("Compressing to {}", target.display()).into(),
        JobSpec::CompressItems { target, .. } => {
            format!("Compressing to {}", target.display()).into()
        }
        JobSpec::Test { archive, .. } => format!("Testing {}", archive.display()).into(),
        JobSpec::Add { archive, .. } => format!("Updating {}", archive.display()).into(),
        JobSpec::Delete { archive, .. } => format!("Deleting from {}", archive.display()).into(),
        JobSpec::Rename { archive, .. } => format!("Renaming in {}", archive.display()).into(),
        JobSpec::NewFolder { archive, .. } => format!("Updating {}", archive.display()).into(),
        JobSpec::Checksum { path, .. } => format!("Checksum {}", path.display()).into(),
    }
}

impl ArchiveWorkspace {
    /// Runs a job on the shared TaskRunner and reports the outcome in the
    /// status line. Long ops move to the WinRAR-style progress page in P4.
    pub(crate) fn run_job(
        &mut self,
        spec: JobSpec,
        password: Option<password::Password>,
        cx: &mut Context<Self>,
    ) {
        self.run_job_with_work_dir_move(spec, password, None, cx);
    }

    /// Like [`Self::run_job`], but moves a materialized work-dir entry from
    /// `work_dir_move.0` to `.1` after a successful in-place rewrite — used
    /// by rename so extracted copies follow the archive-side rename instead
    /// of resurfacing as local additions on the next rescan.
    pub(crate) fn run_job_with_work_dir_move(
        &mut self,
        spec: JobSpec,
        password: Option<password::Password>,
        work_dir_move: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        let Some(window_handle) = self.window else {
            self.status = Some("No window attached".into());
            cx.notify();
            return;
        };
        // The unified funnel: one submission point for every heavy
        // operation. `None` is the degraded (no engine) path — surface it
        // instead of opening a progress page that would die at once.
        let Some(handle) = globals::jobs(cx).submit(spec.clone(), password.as_ref()) else {
            self.status = Some("7-Zip engine is not loaded".into());
            cx.notify();
            return;
        };

        // The WinRAR-style progress page owns the job: status fields, pause
        // and cancel controls, and the finished-card. This workspace listens
        // for the terminal event to refresh its tree.
        let panel_title = progress_title(&spec);
        let weak = cx.weak_entity();
        let password_was_supplied = password.is_some();
        // In-place archive rewrites change the entry tree behind the
        // overlay's back, so the session must reload before the view refresh;
        // read-only jobs (extract/test/checksum) just re-poll the working dir.
        let rewrites_archive = matches!(
            &spec,
            JobSpec::Delete { .. } | JobSpec::Rename { .. } | JobSpec::NewFolder { .. }
        );
        // Open the progress page from a detached task: this method is often
        // called from a click listener, and the nested window update that a
        // synchronous `window_handle.update` performs there is rejected
        // (the panel then never appears — "clicking Test does nothing").
        cx.spawn(async move |_, cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let panel = cx.new(|cx| {
                    let mut panel = crate::progress_panel::ProgressPanel::new(
                        panel_title,
                        handle,
                        cx,
                    );
                    // Registered inside the constructor's update, before the poll
                    // task can ever run, so no completion is missed.
                    panel.set_on_finished({
                        let weak = weak.clone();
                        let spec = spec.clone();
                        move |app, success, message, error| {
                            let _ = weak.update(app, |this, cx| {
                                // The engine now classifies a header-encrypted
                                // archive that a supplied password could not
                                // open as WrongPassword at the boundary; an
                                // open failure with no password is OpenFailed.
                                // Either way this is the retryable-password case
                                // the toolbar needs to surface, keyed on the
                                // typed kind instead of the old message
                                // substring match.
                                let password_issue = !success
                                    && match error {
                                        Some(task::TaskErrorKind::WrongPassword) => true,
                                        Some(task::TaskErrorKind::OpenFailed) => {
                                            password_was_supplied
                                        }
                                        _ => false,
                                    };
                                if password_issue {
                                    this.needs_password = true;
                                    this.status =
                                        Some("Wrong password — enter it to retry".into());
                                    // 7-Zip-style re-prompt: submitting
                                    // re-runs the same job with the password.
                                    if let Some(window_handle) = this.window {
                                        let weak = weak.clone();
                                        let spec = spec.clone();
                                        // The dialog submit must re-enter the
                                        // document: run it deferred so the
                                        // unique `app` borrow above ends first.
                                        cx.spawn(async move |_, cx| {
                                            let _ = window_handle.update(cx, |_, window, cx| {
                                                crate::document::dialogs::open_password_prompt(
                                                    window,
                                                    cx,
                                                    "Wrong password — enter it to retry",
                                                    move |password, _window, cx| {
                                                        let password = Some(
                                                            password::Password::new(password),
                                                        );
                                                        weak.update(cx, |this, cx| {
                                                            this.run_job(
                                                                spec.clone(),
                                                                password,
                                                                cx,
                                                            );
                                                        });
                                                    },
                                                );
                                            });
                                        })
                                        .detach();
                                    }
                                } else {
                                    this.status =
                                        Some(job_result_message(success, message, error));
                                }
                                if success {
                                    if rewrites_archive {
                                        // Follow a rename with the matching
                                        // move of any extracted copy before
                                        // the reload rescan turns stale paths
                                        // into local additions.
                                        if let Some((from, to)) = work_dir_move.as_ref() {
                                            this.move_work_dir_entry(from, to);
                                        }
                                        // Re-read the rewritten archive so the
                                        // overlay's base and indices reflect it.
                                        this.reload_from_archive(cx);
                                    } else {
                                        this.refresh_dirty(cx);
                                        this.explorer
                                            .update(cx, |explorer, cx| explorer.refresh(cx));
                                    }
                                }
                                cx.notify();
                            });
                        }
                    });
                    panel
                });
                globals::open_center_panel(cx, panel, window);
            });
        })
        .detach();
    }

    /// Moves an extracted copy under the work dir after an archive-side
    /// rename. Failures only surface in the status line: the reload that
    /// follows is authoritative and never leaves the archive wrong.
    fn move_work_dir_entry(&mut self, from_rel: &str, to_rel: &str) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let mut session = session_lock::lock(&session);
        if let Err(err) = session.rename_work_dir_entry(from_rel, to_rel) {
            self.status = Some(format!("Failed to move extracted copy: {err}").into());
        }
    }

    /// Re-reads the archive into the session overlay after an in-place
    /// rewrite (Delete/Rename/NewFolder ran on the archive file directly, so
    /// the overlay's base tree and entry indices are now stale). The reload
    /// runs on the background executor (it re-lists via the engine) and the
    /// view refreshes on the main thread once it lands.
    fn reload_from_archive(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    session_lock::lock(&session)
                        .reload()
                        .map_err(|err| err.to_string())
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.after_write(outcome, cx);
            });
        })
        .detach();
    }
}

/// Starts a folder-compress job on the shared TaskRunner and opens the
/// progress page for it. The shell's new-archive dialog and any future
/// compress entry point share this one assembly. `true` when the dialog
/// that asked may close (even if the engine was missing — that failure is
/// announced through a notification, not left hanging).
pub(crate) fn start_compress_job(
    job: task::CompressJob,
    password: Option<password::Password>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let spec = job.into_spec();
    // The unified funnel: `None` is the degraded (no engine) path — tell
    // the user, and report that the asking dialog may close.
    let Some(handle) = globals::jobs(cx).submit(spec.clone(), password.as_ref()) else {
        window.push_notification("7-Zip engine is not loaded", cx);
        return true;
    };
    let panel = cx.new(|cx| {
        crate::progress_panel::ProgressPanel::new(progress_title(&spec), handle, cx)
    });
    globals::open_center_panel(cx, panel, window);
    true
}

/// One-line, user-visible outcome of a background job. Kept in the status
/// line until the next action replaces it, so fast jobs still give feedback.
fn job_result_message(
    success: bool,
    message: &str,
    error: Option<task::TaskErrorKind>,
) -> SharedString {
    if success {
        "Completed successfully".into()
    } else {
        match error {
            Some(task::TaskErrorKind::Cancelled) => "Cancelled".into(),
            _ => format!("Failed: {message}").into(),
        }
    }
}

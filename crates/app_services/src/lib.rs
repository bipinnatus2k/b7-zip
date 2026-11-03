//! Application-level services (CONTEXT.md 应用服务): the update service, the
//! archive service, and the job service, aggregated in [`AppServices`] and
//! constructed once at startup by [`init`]. The aggregate is a gpui `Global`
//! in the zed `AppState` manner — process-lifetime capabilities readable from
//! anywhere, while the mutable state itself lives in the per-service entities.

mod archive;
mod jobs;
#[cfg(test)]
mod tests;
mod sessions;
mod toast_hub;
mod update;

pub use archive::{ArchiveAvailability, ArchiveService};
pub use jobs::{
    Job, JobEvent, JobOutcome, JobPhase, JobProgress, JobService, JobServiceEvent, SubmitError,
};
pub use sessions::SessionService;
pub use toast_hub::{ToastHub, push_toast_everywhere};
pub use update::{UpdateEvent, UpdateService, UpdateServiceError, UpdateStatus};

use gpui::{App, AppContext as _, Entity, Global};
use std::sync::Arc;

/// The process-wide service aggregate. Holds entity handles, never business
/// state of its own — subscribe to the services for state changes.
pub struct AppServices {
    update: Entity<UpdateService>,
    archive: Entity<ArchiveService>,
    jobs: Entity<JobService>,
    sessions: Entity<SessionService>,
}

impl Global for AppServices {}

impl AppServices {
    pub fn update(&self) -> Entity<UpdateService> {
        self.update.clone()
    }

    pub fn archive(&self) -> Entity<ArchiveService> {
        self.archive.clone()
    }

    pub fn jobs(&self) -> Entity<JobService> {
        self.jobs.clone()
    }

    pub fn sessions(&self) -> Entity<SessionService> {
        self.sessions.clone()
    }

    /// The instance [`init`] installed. Available unconditionally from the
    /// point init ran — the services exist for the whole process lifetime.
    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }
}

/// Construct the application services and install them as a global. Call once
/// at startup, before any window opens.
///
/// The engine wiring (ADR-0003 决定 2): init probes the bit7z runtime once and
/// the resulting availability is shared by the archive and job services. The
/// availability is a boot-time fact; should it ever become runtime-mutable
/// (e.g. hot plugging), `JobService` must subscribe to `ArchiveService`.
pub fn init(cx: &mut App) {
    let availability = match bit7z_rs::Bit7zEngine::new(bit7z_rs::locate_dll().as_deref()) {
        Ok(engine) => ArchiveAvailability::Ready(Arc::new(engine)),
        Err(error) => ArchiveAvailability::unavailable(error.to_string()),
    };
    install(cx, availability);
}

/// Installs the aggregate for a fixed availability — the test seam for
/// startup ([`init`] probes a real DLL, which would make tests
/// machine-dependent).
fn install(cx: &mut App, availability: ArchiveAvailability) {
    let engine = match &availability {
        ArchiveAvailability::Ready(engine) => Some(engine.clone()),
        ArchiveAvailability::Unavailable(_) => None,
    };
    let update = cx.new(|_| UpdateService::new());
    let archive = cx.new(|_| ArchiveService::new(availability));
    let jobs = cx.new(|_| JobService::new(engine));
    let sessions = cx.new(|_| SessionService::new());
    // The toast hub rides the aggregate's install point so anything that
    // could push a toast finds it installed.
    ToastHub::install(cx);
    cx.set_global(AppServices {
        update,
        archive,
        jobs,
        sessions,
    });
}

/// Test-support install: the aggregate with a caller-supplied availability
/// (the real init probes a DLL, which would make tests machine-dependent).
#[cfg(any(test, feature = "test-support"))]
pub fn install_for_test(cx: &mut App, availability: ArchiveAvailability) {
    install(cx, availability);
}

//! The self-update service (CONTEXT.md 更新服务): checks for, downloads, and
//! installs new releases of the application. The lifecycle mirrors zed's
//! `AutoUpdater`; the flow is not wired to a release feed yet, so the entry
//! points are inert stubs — they fail without touching status or emitting
//! events until the release plumbing lands.

use gpui::{EventEmitter, SharedString, Task};

/// The update lifecycle, mirroring zed `AutoUpdateStatus` so the UI can
/// present the same states (checking badge, download progress, restart
/// prompt, error notice).
#[derive(Clone, Debug, PartialEq)]
pub enum UpdateStatus {
    Idle,
    Checking,
    Downloading {
        version: SharedString,
        /// Download progress as a fraction in `0.0..=1.0`, or `None` when the
        /// total size is unknown.
        progress: Option<f32>,
    },
    Installing {
        version: SharedString,
    },
    Updated {
        version: SharedString,
    },
    Errored {
        error: SharedString,
    },
}

/// The transitions the service announces; the UI decides how to present them
/// (toast, badge). Status is the source of truth — events are the broadcast.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateEvent {
    UpdateAvailable {
        version: SharedString,
    },
    UpdateReadyToInstall {
        version: SharedString,
    },
    UpToDate,
}

/// Why an update flow cannot run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum UpdateServiceError {
    #[error("the update flow is not wired to a release feed yet")]
    NotYetWired,
}

/// The application's self-update capability (CONTEXT.md 更新服务). Owns the
/// update lifecycle independently of any window; UI subscribes to
/// [`UpdateEvent`] and reads [`Self::status`].
pub struct UpdateService {
    status: UpdateStatus,
}

impl EventEmitter<UpdateEvent> for UpdateService {}

impl Default for UpdateService {
    fn default() -> Self {
        Self::new()
    }
}

impl UpdateService {
    pub fn new() -> Self {
        Self {
            status: UpdateStatus::Idle,
        }
    }

    pub fn status(&self) -> &UpdateStatus {
        &self.status
    }

    /// Look for a newer release. Not wired yet: resolves to an error without
    /// touching [`Self::status`].
    pub fn check_for_update(&self) -> Task<Result<(), UpdateServiceError>> {
        Task::ready(Err(UpdateServiceError::NotYetWired))
    }

    /// Download the release found by [`Self::check_for_update`]. Not wired
    /// yet: resolves to an error without touching [`Self::status`].
    pub fn download(&self) -> Task<Result<(), UpdateServiceError>> {
        Task::ready(Err(UpdateServiceError::NotYetWired))
    }

    /// Install the downloaded release (quits and relaunches once real). Not
    /// wired yet: resolves without doing anything.
    pub fn install(&self) -> Task<()> {
        Task::ready(())
    }
}

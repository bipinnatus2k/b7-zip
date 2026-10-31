//! Application-level services (CONTEXT.md 应用服务): the update service and
//! the archive service, aggregated in [`AppServices`] and constructed once at
//! startup by [`init`]. The aggregate is a gpui `Global` in the zed `AppState`
//! manner — process-lifetime capabilities readable from anywhere, while the
//! mutable state itself lives in the per-service entities.

mod archive;
#[cfg(test)]
mod tests;
mod update;

pub use archive::{ArchiveAvailability, ArchiveService};
pub use update::{UpdateEvent, UpdateService, UpdateServiceError, UpdateStatus};

use gpui::{App, AppContext as _, Entity, Global};

/// The process-wide service aggregate. Holds entity handles, never business
/// state of its own — subscribe to the services for state changes.
pub struct AppServices {
    update: Entity<UpdateService>,
    archive: Entity<ArchiveService>,
}

impl Global for AppServices {}

impl AppServices {
    pub fn update(&self) -> Entity<UpdateService> {
        self.update.clone()
    }

    pub fn archive(&self) -> Entity<ArchiveService> {
        self.archive.clone()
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
/// The archive service starts unavailable — the engine wiring is pending and
/// lands with its own work package; it is not part of this framework.
pub fn init(cx: &mut App) {
    let update = cx.new(|_| UpdateService::new());
    let archive = cx.new(|_| {
        ArchiveService::new(ArchiveAvailability::unavailable(
            "the archive engine is not wired up yet",
        ))
    });
    cx.set_global(AppServices { update, archive });
}

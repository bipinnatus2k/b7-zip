//! Seam tests for the application services. Three agreed seams:
//!
//! 1. `ArchiveService` availability readers — an unavailable engine surfaces
//!    its reason verbatim (engine-missing is a product state, not an error).
//! 2. `UpdateService` stub contract — inert stubs fail without touching
//!    status or emitting events.
//! 3. `app_services::init` + `AppServices::global` — startup installs the
//!    aggregate exactly once, readable from anywhere.

use gpui::{App, AppContext as _};

use crate::{
    ArchiveAvailability, ArchiveService, UpdateService, UpdateServiceError, UpdateStatus, init,
    AppServices,
};

#[test]
fn unavailable_archive_service_surfaces_reason() {
    let service = ArchiveService::new(ArchiveAvailability::unavailable("engine dll missing"));

    assert!(!service.is_ready());
    assert!(matches!(
        service.availability(),
        ArchiveAvailability::Unavailable(_)
    ));
    let reason = service.engine().err().expect("engine should be unavailable");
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
fn init_installs_app_services(cx: &mut App) {
    init(cx);

    let services = AppServices::global(cx);
    assert_eq!(services.update().read(cx).status(), &UpdateStatus::Idle);
    assert!(!services.archive().read(cx).is_ready());
    assert!(services.archive().read(cx).engine().is_err());
}

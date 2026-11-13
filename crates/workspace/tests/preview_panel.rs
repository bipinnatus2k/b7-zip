//! The preview panel follows the active archive document through the dock
//! contract: nothing loads while its dock is dark, coming on duty picks up
//! the selection already standing, and the document's gate keeps loads from
//! flowing while the dock is closed. Runs the real shell (AppHost) the way
//! `app` works; assertions go through drawn bounds and the document's own
//! readers.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use bit7z_rs::{
    ArchiveEngine, ArchiveEntryBuilder, ArchiveError, ArchiveListing, CompressOptions, EngineOp,
    ExtractOptions, NameEncoding, TestResult,
};
use gpui::{AppContext as _, TestAppContext, VisualTestContext};
use password::Password;
use workspace::app_host::AppHost;
use workspace::windowing::WindowShape;

/// A listing-only engine that refuses every byte extraction — preview
/// loads end in the reader-facing message, never a body.
struct ListingOnlyEngine;

impl ArchiveEngine for ListingOnlyEngine {
    fn list(
        &self,
        _path: &Path,
        _password: Option<&Password>,
        _encoding: NameEncoding,
    ) -> Result<ArchiveListing, ArchiveError> {
        Ok(ArchiveListing {
            entries: vec![
                ArchiveEntryBuilder::new(0, "src/main.rs", "src/main.rs").build(),
                ArchiveEntryBuilder::new(1, "src/lib.rs", "src/lib.rs").build(),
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

    fn compress_items(
        &self,
        _: &[(PathBuf, String)],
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
        _: NameEncoding,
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

/// Boots the shell as `app` does, opens `demo.7z`, selects all visible
/// rows (they are file rows, so a preview candidate stands) — but leaves
/// the right dock closed by default.
fn ready_with_selection(
    cx: &mut TestAppContext,
) -> (gpui::Entity<AppHost>, &mut VisualTestContext) {
    cx.update(|cx| {
        settings::init_with_backend(
            Arc::new(settings::MemBackend::new(std::collections::BTreeMap::new())),
            cx,
        );
        app_services::install_for_test(
            cx,
            app_services::ArchiveAvailability::Ready(Arc::new(ListingOnlyEngine)),
        );
        gpui_kit::init(cx);
        ely_core::init_for_tests(cx);
        ely_core::theme::Theme::set_mode(ely_core::theme::Mode::Light, cx);
        appearance::init(cx);
    });
    let host_slot: Rc<RefCell<Option<gpui::Entity<AppHost>>>> = Rc::new(RefCell::new(None));
    let slot = host_slot.clone();
    let (_root, window_cx) = cx.add_window_view(move |window, cx| {
        let host = cx.new(|cx| AppHost::new(WindowShape::Main, None, window, cx));
        *slot.borrow_mut() = Some(host.clone());
        gpui_kit::component::Root::new(host, window, cx)
    });
    let host = host_slot.borrow_mut().take().expect("the build closure ran");
    window_cx.update(|window, cx| {
        host.update(cx, |host, cx| {
            host.open_archive_document(PathBuf::from("demo.7z"), window, cx)
        });
    });
    window_cx.run_until_parked();
    window_cx.update(|_window, cx| {
        let workspace = host.read(cx).workspace().clone();
        let pane = workspace.read(cx).active_pane().clone();
        let document = pane
            .read(cx)
            .active_item()
            .and_then(|item| item.to_any().downcast::<archive_document::ArchiveDocument>().ok())
            .expect("the archive tab is active");
        // Drill into `src` so the table shows file rows, then select them
        // all — the preview candidacy rides the first file row.
        document.update(cx, |document, cx| document.navigate_to("src", cx));
    });
    window_cx.run_until_parked();
    window_cx.update(|_window, cx| {
        let workspace = host.read(cx).workspace().clone();
        let pane = workspace.read(cx).active_pane().clone();
        let document = pane
            .read(cx)
            .active_item()
            .and_then(|item| item.to_any().downcast::<archive_document::ArchiveDocument>().ok())
            .expect("the archive tab is active");
        let explorer = document.read(cx).explorer().expect("ready").clone();
        explorer.update(cx, |explorer, cx| explorer.select_all_rows(cx));
    });
    window_cx.run_until_parked();
    window_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    (host, window_cx)
}

/// The active document's preview pipeline state.
fn preview_of(
    host: &gpui::Entity<AppHost>,
    window_cx: &mut VisualTestContext,
) -> Option<archive_document::Preview> {
    window_cx.update(|_window, cx| {
        let pane = host.read(cx).workspace().read(cx).active_pane().clone();
        let document = pane
            .read(cx)
            .active_item()
            .and_then(|item| item.to_any().downcast::<archive_document::ArchiveDocument>().ok())
            .expect("the archive tab is active");
        document.read(cx).preview().cloned()
    })
}

/// Toggles the right dock (the status-bar preview-panel button's action).
/// Three render cycles: placeholder frame, the deferred pick-up landing,
/// the body redraw.
fn toggle_right_dock(host: &gpui::Entity<AppHost>, window_cx: &mut VisualTestContext) {
    window_cx.update(|window, cx| {
        let workspace = host.read(cx).workspace().clone();
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_dock(workspace_core::panel::DockPosition::Right, window, cx)
        });
    });
    for _ in 0..3 {
        window_cx.run_until_parked();
        draw(window_cx);
    }
}

fn draw(window_cx: &mut VisualTestContext) {
    window_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

#[gpui::test]
async fn the_dock_gates_the_pipeline(cx: &mut TestAppContext) {
    let (host, window_cx) = ready_with_selection(cx);
    // Dark dock: the selection dance asks the pipeline for nothing.
    assert!(
        preview_of(&host, window_cx).is_none(),
        "a closed dock extracts no buffers"
    );

    // Coming on duty picks up the standing selection through the seam; the
    // mock's refusal lands as the reader-facing message in-plane.
    toggle_right_dock(&host, window_cx);
    let said = preview_of(&host, window_cx).expect("the panel asked the pipeline");
    assert_eq!(said.path(), "src/lib.rs", "the selection's first file row");
    assert!(
        matches!(said.step(), archive_document::PreviewStep::Message(..)),
        "the failed buffer lands as a message: {:?}",
        said.step()
    );
}

#[gpui::test]
async fn a_dark_dock_keeps_not_extracting(cx: &mut TestAppContext) {
    let (host, window_cx) = ready_with_selection(cx);
    toggle_right_dock(&host, window_cx);
    let loaded = preview_of(&host, window_cx).expect("the standing selection loaded");
    toggle_right_dock(&host, window_cx);

    // Re-emitting the selection while dark leaves the pipeline untouched:
    // no new load request, the previous body stays.
    window_cx.update(|_window, cx| {
        let pane = host.read(cx).workspace().read(cx).active_pane().clone();
        let document = pane
            .read(cx)
            .active_item()
            .and_then(|item| item.to_any().downcast::<archive_document::ArchiveDocument>().ok())
            .expect("the archive tab is active");
        let explorer = document.read(cx).explorer().expect("ready").clone();
        explorer.update(cx, |explorer, cx| explorer.select_all_rows(cx));
    });
    window_cx.run_until_parked();
    let after = preview_of(&host, window_cx).expect("the kept preview stays");
    assert_eq!(after.path(), loaded.path(), "the same body stands, no reload");
}

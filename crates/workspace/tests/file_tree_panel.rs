//! The files panel mirrors the active archive document: the working tree
//! (folders, empty folders, row order) drawn in the left dock, and the tree
//! driving the document's file table when a folder row is picked. Runs the
//! real shell (AppHost) with a nested mock engine; assertions go through
//! drawn bounds and the document's own readers. File-row activation rides
//! the same select/activate machinery the upstream tree's own tests cover,
//! so only the folder-pick wire is asserted end to end here.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use bit7z_rs::{
    ArchiveEngine, ArchiveEntryBuilder, ArchiveError, ArchiveListing, CompressOptions, EngineOp,
    ExtractOptions, NameEncoding, TestResult,
};
use gpui::{AppContext as _, Modifiers, TestAppContext, VisualTestContext, point, px};
use password::Password;
use workspace::app_host::AppHost;
use workspace::windowing::WindowShape;

/// A listing-only engine with a nested layout — the mirror's shapes
/// (folders above files, row order) come from here.
struct NestedMockEngine;

impl ArchiveEngine for NestedMockEngine {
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
                // Two levels below src: ui holds deep/, so both are pending
                // folder rows in the tree.
                ArchiveEntryBuilder::new(2, "src/ui/pane.rs", "src/ui/pane.rs").build(),
                ArchiveEntryBuilder::new(3, "src/ui/deep/hold.txt", "src/ui/deep/hold.txt")
                    .build(),
                // pkg also carries a sub-directory, so its row keeps a chevron.
                ArchiveEntryBuilder::new(4, "pkg/notes/todo.md", "pkg/notes/todo.md").build(),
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

/// Boots the shell as `app` does, with the nested engine behind the gate,
/// then opens `demo.7z` as the active tab and draws the left dock's tree.
fn mirror_ready(
    host: &gpui::Entity<AppHost>,
    window_cx: &mut VisualTestContext,
) {
    window_cx.update(|window, cx| {
        host.update(cx, |host, cx| {
            host.open_archive_document(PathBuf::from("demo.7z"), window, cx)
        });
    });
    window_cx.run_until_parked();
    window_cx.update(|window, cx| {
        let workspace = host.read(cx).workspace().clone();
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_dock(workspace_core::panel::DockPosition::Left, window, cx)
        });
    });
    draw(window_cx);
}

/// Boots the shell as `app` does, with the nested engine behind the gate.
fn build_host(
    cx: &mut TestAppContext,
) -> (gpui::Entity<AppHost>, &mut VisualTestContext) {
    cx.update(|cx| {
        settings::init_with_backend(
            Arc::new(settings::MemBackend::new(std::collections::BTreeMap::new())),
            cx,
        );
        app_services::install_for_test(
            cx,
            app_services::ArchiveAvailability::Ready(Arc::new(NestedMockEngine)),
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
    (
        host_slot
            .borrow_mut()
            .take()
            .expect("the build closure ran"),
        window_cx,
    )
}

fn draw(window_cx: &mut VisualTestContext) {
    window_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

/// The left dock's chevron bounds for a tree row: `tree-chevron-{path}` is
/// the row's only visible debug marker (the row itself carries none, so a
/// click target for the row body is derived from its chevron).
fn chevron_bounds(
    window_cx: &mut VisualTestContext,
    path: &str,
) -> Option<gpui::Bounds<gpui::Pixels>> {
    let key: &'static str =
        Box::leak(format!("tree-chevron-{path}").into_boxed_str());
    window_cx.debug_bounds(key)
}

/// The active document's explorer reader — what the tree drives.
fn current_path(host: &gpui::Entity<AppHost>, window_cx: &mut VisualTestContext) -> String {
    window_cx.update(|_window, cx| {
        let pane = host.read(cx).workspace().read(cx).active_pane().clone();
        let item = pane
            .read(cx)
            .active_item()
            .and_then(|item| {
                item.to_any()
                    .downcast::<archive_document::ArchiveDocument>()
                    .ok()
            })
            .expect("the archive tab is active");
        item.read(cx)
            .explorer()
            .map(|explorer| explorer.read(cx).current_path().to_string())
            .expect("the document is ready")
    })
}

/// One click on the body of the row carrying `path`'s chevron.
fn pick_row(window_cx: &mut VisualTestContext, path: &str) {
    let slot = chevron_bounds(window_cx, path).unwrap_or_else(|| panic!("{path}'s row is drawn"));
    let at = point(slot.left() + px(48.), slot.center().y);
    window_cx.simulate_click(at, Modifiers::none());
    window_cx.run_until_parked();
    draw(window_cx);
}

/// Expands the archive's root row so its pending top-level folders appear.
fn expand_root(window_cx: &mut VisualTestContext) {
    let slot = chevron_bounds(window_cx, "\u{0}root").expect("the root row is drawn");
    window_cx.simulate_mouse_down(slot.center(), gpui::MouseButton::Left, Modifiers::none());
    window_cx.run_until_parked();
    draw(window_cx);
}

#[gpui::test]
async fn the_files_panel_draws_the_active_document_tree(cx: &mut TestAppContext) {
    let (host, window_cx) = build_host(cx);
    draw(window_cx);
    // Nothing mirrored: not even the root row.
    assert!(chevron_bounds(window_cx, "pkg").is_none());
    mirror_ready(&host, window_cx);
    // The archive's own row stands above everything.
    assert!(
        chevron_bounds(window_cx, "\u{0}root").is_some(),
        "the archive's root row is drawn in the dock"
    );
    // Collapsed: its folders aren't on the list yet.
    assert!(
        chevron_bounds(window_cx, "pkg").is_none(),
        "top-level folders stay hidden until the root expands"
    );
    assert_eq!(current_path(&host, window_cx), "");
}

#[gpui::test]
async fn the_tree_starts_collapsed_and_expanding_loads_rows(cx: &mut TestAppContext) {
    let (host, window_cx) = build_host(cx);
    mirror_ready(&host, window_cx);
    expand_root(window_cx);
    // Collapsed: the pending sub-directory is not drawn yet.
    assert!(chevron_bounds(window_cx, "src/ui").is_none());
    // Toggling its chevron opens the row: ely asks for the children
    // (on_load), the panel materializes them from its snapshot, and the
    // deeper pending folder row appears.
    let slot = chevron_bounds(window_cx, "src").expect("src's row is drawn");
    window_cx.simulate_mouse_down(slot.center(), gpui::MouseButton::Left, Modifiers::none());
    window_cx.run_until_parked();
    draw(window_cx);
    assert!(
        chevron_bounds(window_cx, "src/ui").is_some(),
        "src's children materialize on its first expand"
    );
    // The freshly loaded rows drive the table like any other.
    pick_row(window_cx, "src/ui");
    assert_eq!(
        current_path(&host, window_cx),
        "src/ui",
        "a row under a just-loaded folder navigates the table"
    );
}

#[gpui::test]
async fn picking_a_folder_row_drives_the_file_table(cx: &mut TestAppContext) {
    let (host, window_cx) = build_host(cx);
    mirror_ready(&host, window_cx);
    expand_root(window_cx);
    pick_row(window_cx, "pkg");
    assert_eq!(
        current_path(&host, window_cx),
        "pkg",
        "the tree's folder pick navigates the document's file table"
    );
    // The tree keeps driving across navigations (no stuck source).
    pick_row(window_cx, "src");
    assert_eq!(current_path(&host, window_cx), "src");
}

#[gpui::test]
async fn the_root_row_navigates_back_to_the_archive_root(cx: &mut TestAppContext) {
    let (host, window_cx) = build_host(cx);
    mirror_ready(&host, window_cx);
    expand_root(window_cx);
    pick_row(window_cx, "pkg");
    assert_eq!(current_path(&host, window_cx), "pkg");
    // The root row is a pick like any folder's, and stands for the root
    // path: picking it returns the table to the archive root. (Enter on a
    // folder row folds the tree instead — ely's activation semantics — so
    // the pick is the way to navigate.)
    pick_row(window_cx, "\u{0}root");
    assert_eq!(
        current_path(&host, window_cx),
        "",
        "the root row stands for the archive root"
    );
}


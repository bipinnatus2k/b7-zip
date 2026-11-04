//! gpui-kit and ely live in one window: the shell (`AppHost`) renders under
//! both libraries' theme globals, wrapped in ely's root `FocusScope`, and
//! ely's Tab binding steps real focus inside the assembled shell. This is
//! the local counterpart of upstream's `compat/kit` integration suite.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{AppContext as _, FocusHandle, TestAppContext, VisualTestContext};
use workspace::app_host::AppHost;
use workspace::windowing::WindowShape;

/// Boots both libraries the way `app` does, then opens the real shell.
///
/// The production windows go through `gpui_kit::open_window`, which wraps the
/// view in gpui-kit's `Root`; the test build does the same so the dialog layer
/// (the theme palette's host) exists here too.
fn build_host(cx: &mut TestAppContext) -> (gpui::Entity<AppHost>, &mut VisualTestContext) {
    cx.update(|cx| {
        // The shell's chrome reads the settings store; tests install an
        // empty in-memory backend (the example harness's pattern).
        settings::init_with_backend(
            std::sync::Arc::new(settings::MemBackend::new(std::collections::BTreeMap::new())),
            cx,
        );
        // Opening an archive runs the engine gate; headless tests install
        // the aggregate with the listing-only mock engine so the gate
        // passes and the document opens without a real DLL.
        app_services::install_for_test(
            cx,
            app_services::ArchiveAvailability::Ready(std::sync::Arc::new(
                archive_document::test_support::MockArchiveEngine,
            )),
        );
        gpui_kit::init(cx);
        // Headless tests have no asset source, so `ely_core::init` (which
        // registers the embedded fonts) is replaced by its setup-only form.
        ely_core::init_for_tests(cx);
        // App runs light; ely's mode follows the same knob.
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

#[gpui::test]
async fn the_shell_draws_under_both_libraries(cx: &mut TestAppContext) {
    let (_host, window_cx) = build_host(cx);
    // One draw crosses both stacks: ely's FocusScope root, gpui_kit's
    // TitleBar/StatusBar/Tab strip, and the welcome tab.
    draw(window_cx);
}

#[gpui::test]
async fn the_theme_palette_opens_with_focus(cx: &mut TestAppContext) {
    let (_host, window_cx) = build_host(cx);
    draw(window_cx);
    // 查看 → 外观 → 切换主题…: the hosted palette claims focus and draws.
    window_cx.dispatch_action(app_action::SelectTheme);
    window_cx.run_until_parked();
    window_cx.update(|window, cx| {
        assert!(
            window.focused(cx).is_some(),
            "the theme palette takes focus when it opens"
        );
        window.draw(cx).clear(cx);
    });
}

#[gpui::test]
async fn tab_dispatches_through_the_root_scope(cx: &mut TestAppContext) {
    let (host, window_cx) = build_host(cx);
    draw(window_cx);
    let root: FocusHandle = window_cx.update(|_window, cx| host.read(cx).root_focus().clone());
    window_cx.update(|window, cx| window.focus(&root, cx));
    window_cx.simulate_keystrokes("tab");
    window_cx.update(|window, cx| {
        assert!(
            window.focused(cx).is_some(),
            "ely's FocusNext keeps focus inside the window"
        );
    });
}

#[gpui::test]
async fn about_opens_as_an_ely_dialog(cx: &mut TestAppContext) {
    let (_host, window_cx) = build_host(cx);
    draw(window_cx);
    // 帮助 → 关于 Bit7zFM: the action bubbles to the shell's handler, which
    // mounts ely's Dialog; the dialog claims focus and draws without panic.
    window_cx.dispatch_action(workspace::components::app_titlebar::About);
    window_cx.run_until_parked();
    window_cx.update(|window, cx| {
        assert!(
            window.focused(cx).is_some(),
            "the About dialog takes focus when it opens"
        );
        window.draw(cx).clear(cx);
    });
}

#[gpui::test]
async fn closing_an_opened_archive_removes_its_tab(cx: &mut TestAppContext) {
    use workspace_core::pane::Pane;

    let (host, window_cx) = build_host(cx);
    // 打开文件: the shell opens the archive as a tab next to the welcome.
    window_cx.update(|window, cx| {
        host.update(cx, |host, cx| {
            host.open_archive_document(std::path::PathBuf::from("demo.7z"), window, cx)
        })
    });
    let (archive_id, tab_id) = window_cx.update(|_window, cx| {
        let pane = host.read(cx).workspace().read(cx).active_pane().clone();
        let item = pane
            .read(cx)
            .items()
            .find(|item| item.tab_content_text(0, cx).contains("demo.7z"))
            .expect("the opened archive became a tab");
        (
            item.item_id(),
            Pane::tab_id(item.item_id()),
        )
    });

    // 关闭文件 through the tab strip's on_close glue: the pane must resolve
    // the tab id back and remove the item, leaving the welcome tab.
    window_cx.update(|window, cx| {
        let pane = host.read(cx).workspace().read(cx).active_pane().clone();
        pane.update(cx, |pane, cx| pane.close_tab_id(&tab_id, window, cx));
    });
    window_cx.run_until_parked();
    let remaining: Vec<String> = window_cx.update(|_window, cx| {
        let pane = host.read(cx).workspace().read(cx).active_pane().clone();
        pane.read(cx)
            .items()
            .map(|item| item.tab_content_text(0, cx).to_string())
            .collect()
    });
    assert!(
        !remaining.iter().any(|text| text.contains("demo.7z")),
        "the closed archive's tab is gone from the strip; strip is {remaining:?}"
    );
    draw(window_cx);
}

#[gpui::test]
async fn closing_one_of_two_archives_keeps_the_other_and_no_welcome(cx: &mut TestAppContext) {
    let (host, window_cx) = build_host(cx);
    for name in ["a.7z", "b.7z"] {
        open_archive(&host, window_cx, name);
    }
    let b_tab = tab_id_for(window_cx, &host, "b.7z");

    close_tab(window_cx, &host, &b_tab);
    assert_eq!(
        tab_texts(window_cx, &host),
        vec!["a.7z".to_string()],
        "closing b.7z removes only its tab and activates a.7z, no welcome intrudes"
    );
}

#[gpui::test]
async fn the_open_close_cycle_survives_the_welcome_fallback(cx: &mut TestAppContext) {
    // The reported sequence: a few open/close cycles work, but once every
    // tab is closed and the shell falls back to the welcome tab, reopening
    // broke — duplicates opened, closing a tab fell back to welcome even
    // with tabs left. The pane that empties out stays in the workspace's
    // pane mirror, so this cycle must hold indefinitely.
    let (host, window_cx) = build_host(cx);

    open_archive(&host, window_cx, "a.7z");
    let a_tab = tab_id_for(window_cx, &host, "a.7z");
    close_tab(window_cx, &host, &a_tab);
    assert_eq!(tab_texts(window_cx, &host), vec![WELCOME]);

    open_archive(&host, window_cx, "b.7z");
    assert_eq!(tab_texts(window_cx, &host), vec!["b.7z".to_string()]);

    // The same file focuses its existing tab instead of duplicating.
    open_archive(&host, window_cx, "b.7z");
    assert_eq!(tab_texts(window_cx, &host), vec!["b.7z".to_string()]);

    open_archive(&host, window_cx, "c.7z");
    assert_eq!(
        tab_texts(window_cx, &host),
        vec!["b.7z".to_string(), "c.7z".to_string()]
    );

    let c_tab = tab_id_for(window_cx, &host, "c.7z");
    close_tab(window_cx, &host, &c_tab);
    assert_eq!(
        tab_texts(window_cx, &host),
        vec!["b.7z".to_string()],
        "closing one of two tabs after a fallback must not fall back to welcome"
    );

    let b_tab = tab_id_for(window_cx, &host, "b.7z");
    close_tab(window_cx, &host, &b_tab);
    assert_eq!(tab_texts(window_cx, &host), vec![WELCOME]);
}

const WELCOME: &str = "New Tab";

fn open_archive(
    host: &gpui::Entity<AppHost>,
    window_cx: &mut gpui::VisualTestContext,
    name: &str,
) {
    window_cx.update(|window, cx| {
        host.update(cx, |host, cx| {
            host.open_archive_document(std::path::PathBuf::from(name), window, cx)
        })
    });
    // The in-place welcome close runs as a detached task.
    window_cx.run_until_parked();
}

fn tab_texts(window_cx: &mut gpui::VisualTestContext, host: &gpui::Entity<AppHost>) -> Vec<String> {
    window_cx.update(|_window, cx| {
        host.read(cx)
            .workspace()
            .read(cx)
            .active_pane()
            .read(cx)
            .items()
            .map(|item| item.tab_content_text(0, cx).to_string())
            .collect()
    })
}

fn tab_id_for(
    window_cx: &mut gpui::VisualTestContext,
    host: &gpui::Entity<AppHost>,
    name: &str,
) -> gpui::SharedString {
    window_cx.update(|_window, cx| {
        let pane = host.read(cx).workspace().read(cx).active_pane().clone();
        let item = pane
            .read(cx)
            .items()
            .find(|item| item.tab_content_text(0, cx).contains(name))
            .unwrap_or_else(|| panic!("{name} is open as a tab"));
        workspace_core::pane::Pane::tab_id(item.item_id())
    })
}

fn close_tab(
    window_cx: &mut gpui::VisualTestContext,
    host: &gpui::Entity<AppHost>,
    tab_id: &gpui::SharedString,
) {
    window_cx.update(|window, cx| {
        let pane = host.read(cx).workspace().read(cx).active_pane().clone();
        pane.update(cx, |pane, cx| pane.close_tab_id(tab_id, window, cx));
    });
    window_cx.run_until_parked();
}

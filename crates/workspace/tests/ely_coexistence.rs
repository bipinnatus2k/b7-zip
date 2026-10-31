//! gpui-kit and ely live in one window: the shell (`AppHost`) renders under
//! both libraries' theme globals, wrapped in ely's root `FocusScope`, and
//! ely's Tab binding steps real focus inside the assembled shell. This is
//! the local counterpart of upstream's `compat/kit` integration suite.

use gpui::{FocusHandle, TestAppContext, VisualTestContext};
use workspace::app_host::AppHost;
use workspace::windowing::WindowShape;

/// Boots both libraries the way `app` does, then opens the real shell.
fn build_host(cx: &mut TestAppContext) -> (gpui::Entity<AppHost>, &mut VisualTestContext) {
    cx.update(|cx| {
        // The shell's chrome reads the settings store; tests install an
        // empty in-memory backend (the example harness's pattern).
        settings::init_with_backend(
            std::sync::Arc::new(settings::MemBackend::new(std::collections::BTreeMap::new())),
            cx,
        );
        gpui_kit::init(cx);
        // Headless tests have no asset source, so `ely_core::init` (which
        // registers the embedded fonts) is replaced by its setup-only form.
        ely_core::init_for_tests(cx);
        // App runs light; ely's mode follows the same knob.
        ely_core::theme::Theme::set_mode(ely_core::theme::Mode::Light, cx);
    });
    cx.add_window_view(|window, cx| AppHost::new(WindowShape::Main, None, window, cx))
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

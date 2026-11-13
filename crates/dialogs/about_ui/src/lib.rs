use gpui::{
    App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, Styled, Window, WindowKind, WindowOptions, div, px, size,
};
use gpui_util::ResultExt;
use ui::traits::windows::{HostedOptions, HostedWindowExt};

/// The about window's content. Its render is static; the window title comes
/// from the hosted options (D10: no dead fields).
pub struct AboutDialog;

impl AboutDialog {
    pub fn view(_title: SharedString, cx: &mut App) -> Entity<AboutDialog> {
        cx.new(|_cx| Self)
    }

    /// Opens the about window tallied with the shell's other sub-windows
    /// (ui's hosted seam). The former hand-rolled kind `Dialog` — floating
    /// over, and blocking, the window that opened it — rides the
    /// `with_window_options` hook.
    pub fn show(cx: &mut App) {
        let title = "关于";
        let view = Self::view(SharedString::from(title), cx);
        cx.open_hosted_with(
            HostedOptions::new(title, size(px(360.0), px(400.0))).with_window_options(
                |options| WindowOptions {
                    kind: WindowKind::Dialog,
                    ..options
                },
            ),
            view,
        )
        .log_err();
    }
}

impl Render for AboutDialog {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        /// The app tagline, quiet by ely's palette discipline: color carries
        /// meaning, not decoration.
        const TAGLINE: &str = "7-Zip 风格的压缩包管理器,基于 GPUI 与 bit7z 构建。";

        let dialog = ely_core::shell::AboutDialog::new("关于 Bit7zFM", "")
            .description(TAGLINE);
        // The placeholder `example.com` link and the upstream "© 2026 Ely"
        // signature are removed (D13): no fake destination ships to users.

        div()
            .id("about-dialog")
            .size_full()
            .on_key_down(|event, window, _| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            })
            .child(dialog)
    }
}

//! The hosted password dialog (ADR-0004 决定 2, Q5): one masked field over
//! the document's retry. Confirm retries the open with the entered
//! password; cancel leaves the failed document untouched. The entry point
//! is the failed state's "输入密码…" button — model entities have no window
//! of their own, so there is no auto-popup.

use crate::ArchiveDocument;
use ely_core::buttons::Button;
use ely_core::forms::{PasswordInput, TextInput};
use ely_core::typography::Caption;
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, Styled, WeakEntity, Window, px, size,
};
use gpui_kit::component::{h_flex, v_flex};
use gpui_util::ResultExt;
use password::Password;
use ui::traits::windows::HostedWindowExt;

/// Opens the hosted dialog over `document`.
pub(crate) fn open(document: WeakEntity<ArchiveDocument>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| PasswordDialog::new(document, window, cx));
    cx.open_hosted("需要密码", size(px(380.0), px(180.0)), view).log_err();
}

/// One masked field; the only action is retrying the open.
pub(crate) struct PasswordDialog {
    input: Entity<TextInput>,
    document: WeakEntity<ArchiveDocument>,
    focus: FocusHandle,
}

impl PasswordDialog {
    fn new(
        document: WeakEntity<ArchiveDocument>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| TextInput::new(window, cx).masked());
        Self {
            input,
            document,
            focus: cx.focus_handle(),
        }
    }

    fn commit(&mut self, _event: &gpui::ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().to_string();
        if text.is_empty() {
            return;
        }
        self.document
            .update(cx, |document, cx| {
                document.retry_with_password(Password::new(text), cx);
            })
            .ok();
        window.remove_window();
    }
}

impl Focusable for PasswordDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PasswordDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .track_focus(&self.focus)
            .size_full()
            .p_4()
            .gap_3()
            .child(Caption::new("输入归档密码以重试打开。"))
            .child(PasswordInput::new(&self.input))
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("password-cancel", "取消")
                            .on_click(|_, window, _| window.remove_window()),
                    )
                    .child(
                        Button::new("password-confirm", "确定")
                            .primary()
                            .on_click(cx.listener(Self::commit)),
                    ),
            )
    }
}

//! The hosted password dialog (ADR-0004 决定 2, Q5): one masked field over
//! the document's retry. Confirm retries the open with the entered
//! password; cancel leaves the failed document untouched. It opens two
//! ways: automatically on `DocumentEvent::NeedsPassword` (the shell that
//! hosts the document subscribes and calls `open_password_prompt`), and
//! from the failed state's "输入密码…" button through the same method.

use crate::ArchiveDocument;
use ely_core::buttons::Button;
use ely_core::forms::{InputEvent, PasswordInput, TextInput};
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, IntoElement,
    ParentElement, Render, Styled, WeakEntity, Window, div, px, size,
};
use gpui_kit::component::h_flex;
use gpui_util::ResultExt;
use password::Password;
use ui::components::HostedDialog;
use ui::traits::windows::HostedWindowExt;

/// Opens the hosted dialog over `document`. The seam's modal default opens
/// it as a platform dialog: the shell behind it is disabled while the
/// password decision is open.
pub(crate) fn open(document: WeakEntity<ArchiveDocument>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| PasswordDialog::new(document, window, cx));
    cx.open_hosted("需要密码", size(px(380.0), px(260.0)), view)
        .log_err();
}

/// One masked field; the only action is retrying the open.
pub(crate) struct PasswordDialog {
    input: Entity<TextInput>,
    document: WeakEntity<ArchiveDocument>,
    focus: FocusHandle,
    /// The field's Enter emits `InputEvent::Submit`; this bridge commits
    /// the dialog. Owned by the entity (G16), created in the constructor
    /// (G1: never in render).
    _submit: gpui::Subscription,
}

impl PasswordDialog {
    fn new(
        document: WeakEntity<ArchiveDocument>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| TextInput::new(window, cx).masked());
        let submit = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::Submit = event {
                this.commit(&gpui::ClickEvent::default(), window, cx);
            }
        });
        Self {
            input,
            document,
            focus: cx.focus_handle(),
            _submit: submit,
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
        HostedDialog::new()
            .description("输入归档密码以重试打开。")
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .child(PasswordInput::new(&self.input)),
            )
            .footer(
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

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualContext as _, point, px};

    /// The dialog's masked field must actually paint inside the dialog and
    /// accept input (regression: a scrollable body wrapper once swallowed
    /// the field). The painting half is asserted through painted quads —
    /// the input's surface quad; the input half through a focus +
    /// keystroke round-trip.
    #[gpui::test]
    fn password_field_paints_and_takes_input(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            ely_core::init_for_tests(cx);
        });
        let (view, window_cx) = cx.add_window_view(|window, cx| {
            PasswordDialog::new(WeakEntity::<ArchiveDocument>::new_invalid(), window, cx)
        });
        let window_handle = window_cx.window_handle();

        // The field paints: an input-sized surface quad sits in the body
        // band between header and footer.
        window_cx.update(|window, _| {
            let scale = window.scale_factor();
            let quads = window.painted_quads();
            let field = quads.iter().find(|quad| {
                let height = quad.bounds.size.height.as_f32() / scale;
                let width = quad.bounds.size.width.as_f32() / scale;
                (24.0..48.0).contains(&height) && width > 200.0
            });
            assert!(
                field.is_some(),
                "the password input's surface quad must paint; quads: {}",
                quads.len()
            );
        });

        // The field accepts input: click it (the ely Input takes focus on
        // mouse-down), type, read back.
        let field_center = window_cx.update(|window, _| {
            let scale = window.scale_factor();
            let quads = window.painted_quads();
            let field = quads
                .iter()
                .find(|quad| {
                    let height = quad.bounds.size.height.as_f32() / scale;
                    let width = quad.bounds.size.width.as_f32() / scale;
                    (24.0..48.0).contains(&height) && width > 200.0
                })
                .expect("the password input's surface quad must paint");
            let bounds = field.bounds;
            point(
                px((bounds.left().as_f32() + bounds.size.width.as_f32() / 2.0) / scale),
                px((bounds.top().as_f32() + bounds.size.height.as_f32() / 2.0) / scale),
            )
        });
        window_cx.simulate_click(field_center, gpui::Modifiers::none());
        window_cx.update(|window, cx| {
            assert!(
                view.read(cx).input.read(cx).focus().is_focused(window),
                "clicking the field must focus it"
            );
        });
        window_cx.simulate_input("secret");
        window_cx.update(|_, cx| {
            let text = view.read(cx).input.read(cx).text().to_string();
            assert_eq!(text, "secret", "typed text must reach the field");
        });

        // Enter in the field emits InputEvent::Submit; the dialog commits
        // and closes (the document here is a dead weak handle, so the
        // retry is a no-op).
        window_cx.simulate_keystrokes("enter");
        window_cx.run_until_parked();
        let window_gone = window_cx
            .update_window(window_cx.window_handle(), |_, _, _| {})
            .is_err();
        assert!(window_gone, "enter must commit and close the dialog");
    }
}

//! The mode-switch feedback views: a toast (auto-dismisses) and a
//! notification (manual dismiss) shown when the windowing-mode test entry
//! flips the setting. Both exist to exercise core's toast/notification
//! layers end-to-end while the mode-switch flow is verified.

use gpui::{
    App, AppContext, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    px, prelude::FluentBuilder as _,
};
use gpui_kit::component::ActiveTheme;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{h_flex, v_flex};
use workspace_core::toast_layer::{ToastAction, ToastView};

/// Toast: auto-dismisses after the layer's default duration.
pub struct ModeSwitchToast {
    focus_handle: FocusHandle,
    message: SharedString,
}

impl ModeSwitchToast {
    pub fn new(message: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            message: message.into(),
        }
    }
}

impl Focusable for ModeSwitchToast {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<DismissEvent> for ModeSwitchToast {}

impl ToastView for ModeSwitchToast {
    fn action(&self) -> Option<ToastAction> {
        None
    }
}

impl Render for ModeSwitchToast {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .id("mode-switch-toast")
            .track_focus(&self.focus_handle)
            .gap_2()
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .child(div().text_size(px(12.)).child(self.message.clone()))
    }
}

/// Notification: a bottom-right card the user dismisses manually.
pub struct ModeSwitchNotification {
    focus_handle: FocusHandle,
    message: SharedString,
}

impl ModeSwitchNotification {
    pub fn new(message: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            message: message.into(),
        }
    }
}

impl Focusable for ModeSwitchNotification {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<DismissEvent> for ModeSwitchNotification {}

impl EventEmitter<workspace_core::notifications::SuppressEvent> for ModeSwitchNotification {}

impl workspace_core::notifications::Notification for ModeSwitchNotification {}

impl Render for ModeSwitchNotification {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        v_flex()
            .id("mode-switch-notification")
            .track_focus(&self.focus_handle)
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .text_size(px(12.))
                            .child(self.message.clone()),
                    )
                    .child(
                        Button::new("dismiss-mode-switch")
                            .ghost()
                            .label("知道了")
                            .on_click(move |_event, _window, cx| {
                                this.update(cx, |_, cx| cx.emit(DismissEvent));
                            }),
                    ),
            )
    }
}

//! Toolbar items: one collection segment per tab kind. Each item views the
//! pane's active tab and shows its buttons only when its own kind is active
//! (`ToolbarItemLocation::Hidden` otherwise) — that is the "toolbar follows
//! the tab type" behavior (工具栏随 Tab 切换).
//!
//! The archive segment's buttons dispatch the existing document-level
//! actions; their handlers arrive with the archive-document layer, so they
//! render disabled for now.

use gpui::{Context, EventEmitter, IntoElement, ParentElement, Render, Styled, Window};
use gpui_kit::component::button::{Button, ButtonVariants};
use workspace_core::item::ItemHandle;
use workspace_core::toolbar::{ToolbarItemEvent, ToolbarItemLocation, ToolbarItemView};

use crate::components::welcome::WelcomeScreen;

/// 新建 / 打开 — shown while a welcome tab is active.
pub struct WelcomeToolbarItem;

impl EventEmitter<ToolbarItemEvent> for WelcomeToolbarItem {}

impl ToolbarItemView for WelcomeToolbarItem {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        let is_welcome =
            active_pane_item.is_some_and(|item| item.to_any().downcast::<WelcomeScreen>().is_ok());
        if is_welcome {
            ToolbarItemLocation::PrimaryLeft
        } else {
            ToolbarItemLocation::Hidden
        }
    }
}

impl Render for WelcomeToolbarItem {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        gpui_kit::component::h_flex()
            .gap_1()
            .child(
                Button::new("toolbar-new-archive")
                    .ghost()
                    .label("新建压缩包…")
                    .on_click(|_event, window, cx| {
                        window.dispatch_action(Box::new(app_action::NewArchiveDialog), cx);
                    }),
            )
            .child(
                Button::new("toolbar-open-archive")
                    .ghost()
                    .label("打开压缩包…")
                    .on_click(|_event, window, cx| {
                        window.dispatch_action(Box::new(app_action::OpenArchiveDialog), cx);
                    }),
            )
    }
}

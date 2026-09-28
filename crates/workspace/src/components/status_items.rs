//! Status bar items: the dock-position toggles and the active-tab summary.
//! Each dock button sits at the status-bar edge nearest the dock it toggles
//! (left dock → far left, bottom → center, right → far right), per the
//! window-shell design. The bottom/right docks have no panels yet, so their
//! buttons stay commented out until those panels land.

use gpui::{Action, Context, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, px};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::button::{Button, ButtonVariants};
use workspace_core::dock;
use workspace_core::item::ItemHandle;
use workspace_core::status_bar::StatusItemView;

use crate::components::mock_archive::MockArchiveItem;

/// A status-bar button that dispatches an action (dock toggles, settings).
fn status_toggle_button(icon: IconName, action: Box<dyn Action>) -> Button {
    Button::new(SharedString::from(format!(
        "dock-toggle-{}",
        icon.path().replace('/', "-")
    )))
    .ghost()
    .icon(Icon::new(icon).size(px(14.)))
    .on_click(move |_event, window, cx| {
        window.dispatch_action(action.boxed_clone(), cx);
    })
}

/// Toggles the left dock. Lives at the far left of the status bar.
pub struct LeftDockToggle;

impl StatusItemView for LeftDockToggle {
    fn set_active_pane_item(
        &mut self,
        _active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }
}

impl Render for LeftDockToggle {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        status_toggle_button(IconName::PanelLeft, Box::new(dock::ToggleLeftDock))
    }
}

// /// Toggles the bottom dock (center of the status bar). Enable together with
// /// the first bottom-dock panel.
// pub struct BottomDockToggle;
//
// impl StatusItemView for BottomDockToggle { ... same shape ... }
// impl Render for BottomDockToggle {
//     fn render(...) -> impl IntoElement {
//         dock_toggle_button(IconName::PanelBottom, Box::new(dock::ToggleBottomDock))
//     }
// }

/// Opens settings. Lives at the far right of the status bar.
pub struct SettingsToggle;

impl StatusItemView for SettingsToggle {
    fn set_active_pane_item(
        &mut self,
        _active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }
}

impl Render for SettingsToggle {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        status_toggle_button(IconName::Settings, Box::new(app_action::ToggleSettings))
    }
}

/// Summarizes the active tab: mock archives show their (placeholder) entry
/// count; everything else shows the idle hint.
pub struct ActiveItemSummary {
    label: SharedString,
}

impl ActiveItemSummary {
    pub fn new() -> Self {
        Self {
            label: "就绪".into(),
        }
    }
}

impl Default for ActiveItemSummary {
    fn default() -> Self {
        Self::new()
    }
}

impl StatusItemView for ActiveItemSummary {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.label = active_pane_item
            .and_then(|item| item.to_any().downcast::<MockArchiveItem>().ok())
            .map(|archive| archive.read(cx).entry_summary())
            .unwrap_or_else(|| "就绪".into());
    }
}

impl Render for ActiveItemSummary {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().text_size(px(12.)).child(self.label.clone())
    }
}

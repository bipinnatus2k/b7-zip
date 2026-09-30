//! Status bar items: the dock-position toggles, the settings entry, and the
//! active-tab summary. Each dock button sits at the status-bar edge nearest
//! the dock it toggles (left dock → far left, bottom → center, right → far
//! right). The bottom/right docks have no panels yet, so their buttons stay
//! commented out until those panels land.
//!
//! The toggles call `Workspace::toggle_dock` directly instead of dispatching
//! the `Toggle*Dock` actions: action dispatch follows the focus path, and a
//! click on a status-bar button leaves the workspace subtree (or nothing at
//! all) focused, so the workspace's own handlers never saw those actions.

use gpui::{
    Context, IntoElement, ParentElement, Render, SharedString, Styled, WeakEntity, Window, div, px,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::button::{Button, ButtonVariants};
use workspace_core::item::ItemHandle;

use workspace_core::panel::DockPosition;
use workspace_core::status_bar::StatusItemView;
use workspace_core::workspace::Workspace;

use crate::components::mock_archive::MockArchiveItem;

/// Toggles the left dock. Lives at the far left of the status bar.
pub struct LeftDockToggle {
    workspace: WeakEntity<Workspace>,
}

impl LeftDockToggle {
    pub fn new(workspace: WeakEntity<Workspace>) -> Self {
        Self { workspace }
    }
}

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
        let workspace = self.workspace.clone();
        Button::new("status-toggle-left-dock")
            .ghost()
            .icon(Icon::new(IconName::PanelLeft).size(px(14.)))
            .on_click(move |_event, window, cx| {
                if let Some(workspace) = workspace.upgrade() {
                    workspace.update(cx, |workspace, cx| {
                        workspace.toggle_dock(DockPosition::Left, window, cx)
                    });
                }
            })
    }
}

// /// Toggles the bottom dock (center of the status bar). Enable together with
// /// the first bottom-dock panel: same shape as [`LeftDockToggle`] with
// /// `IconName::PanelBottom` and `DockPosition::Bottom`.
// pub struct BottomDockToggle;

/// Opens the settings panel — the real entry this slot anticipated (the old
/// mode-switch toggle was its test stand-in). Lives at the far right of the
/// status bar.
pub struct SettingsButton;

impl StatusItemView for SettingsButton {
    fn set_active_pane_item(
        &mut self,
        _active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }
}

impl Render for SettingsButton {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Button::new("status-settings")
            .ghost()
            .icon(Icon::new(IconName::Settings).size(px(14.)))
            .on_click(|_event, window, cx| {
                window.dispatch_action(Box::new(app_action::ToggleSettings), cx);
            })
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

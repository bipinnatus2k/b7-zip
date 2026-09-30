//! Dock panel abstractions decoupled from the wire protocol and settings.
//!
//! The original `dock.rs` re-exported `client::proto::PanelId` and exposed it
//! through `Panel::remote_id` and `panel_index_for_proto_id`. Core only needs
//! an opaque slot token; `workspace-collab` maps between [`PanelSlotId`] and
//! `proto::PanelId` at the protocol boundary.
//!
//! Excluded here:
//! - `Panel::hide_button_setting()` — carries settings content, belongs to
//!   the settings-interface layer.
//! - Serde derives on [`PanelSizeState`] — they return with the LayoutStore
//!   interface, when `serde` deliberately enters this crate's dependency set.
//!
//! The `PanelHandle` erasure trait and the `Dock` entity live in
//! [`crate::dock`](crate::dock).

use gpui::{
    Action, AnyElement, App, Axis, Context, Entity, EventEmitter, FocusHandle, Focusable, Pixels,
    Render, Window,
};

use crate::pane::Pane;

/// Opaque identity of a dock panel, used for layout/collaboration routing.
#[derive(Copy, Clone, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub struct PanelSlotId(pub u64);

/// Dock side. Serialized (snake_case) as the element type of the
/// `workspace.resize_all_panels_in_dock` settings leaf (stored via the
/// `Json<T>` wrapper).
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockPosition {
    Left,
    Bottom,
    Right,
}

impl DockPosition {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Bottom => "Bottom",
            Self::Right => "Right",
        }
    }

    pub fn axis(&self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Horizontal,
            Self::Bottom => Axis::Vertical,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PanelSizeState {
    pub size: Option<Pixels>,
    pub flex: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelEvent {
    ZoomIn,
    ZoomOut,
    Activate,
    Close,
}

pub trait Panel: Focusable + EventEmitter<PanelEvent> + Render + Sized {
    fn persistent_name() -> &'static str;
    fn panel_key() -> &'static str;
    /// The `Focusable::focus_handle` root identifies the panel's subtree for containment checks
    /// and must be tracked by the panel's root element. This method returns the handle that should
    /// receive focus when the panel is activated, such as a filter, commit, or message editor; it
    /// must be a focus-tree descendant of the root or containment checks such as Zen-mode auto-close
    /// and toggle-focus will misbehave.
    fn activation_focus_handle(&self, cx: &App) -> FocusHandle {
        self.focus_handle(cx)
    }
    fn position(&self, window: &Window, cx: &App) -> DockPosition;
    fn position_is_valid(&self, position: DockPosition) -> bool;
    fn set_position(&mut self, position: DockPosition, window: &mut Window, cx: &mut Context<Self>);
    fn default_size(&self, window: &Window, cx: &App) -> Pixels;
    fn min_size(&self, _window: &Window, _cx: &App) -> Option<Pixels> {
        None
    }
    fn initial_size_state(&self, _window: &Window, _cx: &App) -> PanelSizeState {
        PanelSizeState::default()
    }
    fn size_state_changed(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}
    fn supports_flexible_size(&self) -> bool {
        false
    }
    fn has_flexible_size(&self, _window: &Window, _cx: &App) -> bool {
        false
    }
    fn set_flexible_size(
        &mut self,
        _flexible: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }
    fn icon(&self, window: &Window, cx: &App) -> Option<AnyElement>;
    fn icon_tooltip(&self, window: &Window, cx: &App) -> Option<&'static str>;
    fn toggle_action(&self) -> Box<dyn Action>;
    fn icon_label(&self, _window: &Window, _cx: &App) -> Option<String> {
        None
    }
    fn is_zoomed(&self, _window: &Window, _cx: &App) -> bool {
        false
    }
    fn starts_open(&self, _window: &Window, _cx: &App) -> bool {
        false
    }
    fn set_zoomed(&mut self, _zoomed: bool, _window: &mut Window, _cx: &mut Context<Self>) {}
    fn set_active(&mut self, _active: bool, _window: &mut Window, _cx: &mut Context<Self>) {}
    /// Replaces `remote_id() -> Option<proto::PanelId>`: identity as far as
    /// core is concerned. `workspace-collab` maps to `proto::PanelId`.
    fn slot_id() -> Option<PanelSlotId> {
        None
    }
    /// The pane this panel hosts, when it embeds one (outline, project
    /// panel...). Consumers needing pane-scoped behavior (leader borders,
    /// item activation inside the panel) go through this; plain panels
    /// return `None`.
    fn pane(&self) -> Option<Entity<Pane>> {
        None
    }
    fn activation_priority(&self) -> u32;
    fn enabled(&self, _cx: &App) -> bool {
        true
    }
    fn is_agent_panel(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{IntoElement, TestAppContext, div, px};

    gpui::actions!(toy_panel, [ToggleToyPanel]);

    struct ToyPanel {
        focus_handle: FocusHandle,
        position: DockPosition,
    }

    impl EventEmitter<PanelEvent> for ToyPanel {}

    impl Focusable for ToyPanel {
        fn focus_handle(&self, _cx: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl Render for ToyPanel {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    impl Panel for ToyPanel {
        fn persistent_name() -> &'static str {
            "toy"
        }
        fn panel_key() -> &'static str {
            "Toy"
        }
        fn position(&self, _window: &Window, _cx: &App) -> DockPosition {
            self.position
        }
        fn position_is_valid(&self, position: DockPosition) -> bool {
            position != DockPosition::Bottom
        }
        fn set_position(
            &mut self,
            position: DockPosition,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) {
            self.position = position;
        }
        fn default_size(&self, _window: &Window, _cx: &App) -> Pixels {
            px(240.)
        }
        fn icon(&self, _window: &Window, _cx: &App) -> Option<AnyElement> {
            None
        }
        fn icon_tooltip(&self, _window: &Window, _cx: &App) -> Option<&'static str> {
            None
        }
        fn toggle_action(&self) -> Box<dyn Action> {
            Box::new(ToggleToyPanel)
        }
        fn activation_priority(&self) -> u32 {
            0
        }
    }

    #[gpui::test]
    fn dock_position_geometry(_cx: &mut TestAppContext) {
        assert_eq!(DockPosition::Left.axis(), Axis::Horizontal);
        assert_eq!(DockPosition::Right.axis(), Axis::Horizontal);
        assert_eq!(DockPosition::Bottom.axis(), Axis::Vertical);
        assert_eq!(DockPosition::Bottom.label(), "Bottom");
    }

    #[gpui::test]
    fn panel_defaults_hold_and_position_moves(cx: &mut TestAppContext) {
        assert!(ToyPanel::slot_id().is_none());
        let default_state = PanelSizeState::default();
        assert_eq!(default_state.size, None);
        assert_eq!(default_state.flex, None);

        let (panel, window_cx) = cx.add_window_view(|_window, cx| ToyPanel {
            focus_handle: cx.focus_handle(),
            position: DockPosition::Left,
        });
        let (size, zoomed, activation_is_root) = panel.update_in(window_cx, |panel, window, cx| {
            let root = panel.focus_handle(cx);
            (
                panel.default_size(window, cx),
                panel.is_zoomed(window, cx),
                panel.activation_focus_handle(cx) == root,
            )
        });
        assert_eq!(size, px(240.));
        assert!(!zoomed);
        assert!(activation_is_root);

        let position = panel.update_in(window_cx, |panel, window, cx| {
            assert!(panel.position_is_valid(DockPosition::Right));
            assert!(!panel.position_is_valid(DockPosition::Bottom));
            panel.set_position(DockPosition::Right, window, cx);
            panel.position(window, cx)
        });
        assert_eq!(position, DockPosition::Right);
    }
}

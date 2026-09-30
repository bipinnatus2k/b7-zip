use std::time::Duration;

use settings_leaf::impl_kv_string_enum;

use crate::panel::DockPosition;

/// Ported from `settings_content::workspace::BottomDockLayout`: where the
/// bottom dock sits relative to the left and right docks. A settings leaf
/// value (string-backed), assembled by the host layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BottomDockLayout {
    /// Contained between the left and right docks
    #[default]
    Contained,
    /// Takes up the full width of the window
    Full,
    /// Extends under the left dock while snapping to the right dock
    LeftAligned,
    /// Extends under the right dock while snapping to the right dock
    RightAligned,
}

impl_kv_string_enum!(BottomDockLayout);

/// Plain value describing focus-follows-mouse behavior.
///
/// The settings bridge in the assembly layer is responsible for reading these
/// values from wherever configuration lives; core never reaches for a global
/// settings store.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FocusFollowsMouse {
    pub enabled: bool,
    pub debounce: Duration,
}

impl Default for FocusFollowsMouse {
    fn default() -> Self {
        Self {
            enabled: false,
            debounce: Duration::from_millis(75),
        }
    }
}

/// Ported from `settings_content::workspace::ActivateOnClose`, the value
/// behind `ItemSettings::activate_on_close` that decides which tab becomes
/// active when the current one closes. A settings leaf value
/// (string-backed).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivateOnClose {
    #[default]
    History,
    Neighbour,
    LeftNeighbour,
}

impl_kv_string_enum!(ActivateOnClose);

/// Ported from `settings_content::workspace::CloseWindowWhenNoItems`, the
/// value behind `WorkspaceSettings::when_closing_with_no_tabs`. A settings
/// leaf value (string-backed).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseWindowWhenNoItems {
    #[default]
    PlatformDefault,
    CloseWindow,
    KeepWindowOpen,
}

impl_kv_string_enum!(CloseWindowWhenNoItems);

impl CloseWindowWhenNoItems {
    pub fn should_close(&self) -> bool {
        match self {
            CloseWindowWhenNoItems::PlatformDefault => cfg!(target_os = "macos"),
            CloseWindowWhenNoItems::CloseWindow => true,
            CloseWindowWhenNoItems::KeepWindowOpen => false,
        }
    }
}

/// The plain-value settings surface [`crate::pane::Pane`] reads.
///
/// The original pane consulted `WorkspaceSettings`/`ItemSettings`/
/// `TabBarSettings`/`PreviewTabsSettings` globals directly; core receives the
/// same values through this struct so no settings store is required. The
/// assembly layer observes its own settings store and calls
/// `Pane::update_config` on change, mirroring `Pane::settings_changed`.
#[derive(Clone, Debug, PartialEq)]
pub struct PaneConfig {
    pub preview_tabs_enabled: bool,
    pub max_tabs: Option<std::num::NonZeroUsize>,
    pub activate_on_close: ActivateOnClose,
    pub close_window_when_no_items: CloseWindowWhenNoItems,
    /// The `autosave` setting's `should_save_on_close()` answer, which the
    /// original read from `Item::workspace_settings`.
    pub autosave_should_save_on_close: bool,
    /// `WorkspaceSettings::active_pane_modifiers.inactive_opacity`: opacity
    /// applied when dimming inactive panes in the pane group. `None` disables
    /// the overlay. Defaults to `1.0` (indistinguishable from the active pane),
    /// matching Zed.
    pub inactive_pane_overlay_opacity: Option<f32>,
    /// `WorkspaceSettings::active_pane_modifiers.border_size`: inset border
    /// drawn around the active pane. `None` disables it. Defaults to `0.0`
    /// (no border), matching Zed.
    pub active_pane_border_size: Option<f32>,
    /// `WorkspaceSettings::focus_follows_mouse`, consumed by docks (and any
    /// later pane-side use). Defaults to disabled, matching Zed.
    pub focus_follows_mouse: FocusFollowsMouse,
    /// `WorkspaceSettings::resize_all_panels_in_dock`: docks in which a
    /// resize of the active panel applies to every panel sharing its sizing
    /// mode. Defaults to `[Left]`, matching Zed.
    pub resize_all_panels_in_dock: Vec<DockPosition>,
    /// `WorkspaceSettings::bottom_dock_layout`. Defaults to `Contained`,
    /// matching Zed.
    pub bottom_dock_layout: BottomDockLayout,
    /// `WorkspaceSettings::zoomed_padding`: inset a zoomed dock's overlay
    /// from the workspace edge on its anchored side. Defaults to true.
    pub zoomed_padding: bool,
}

impl Default for PaneConfig {
    fn default() -> Self {
        Self {
            preview_tabs_enabled: true,
            max_tabs: None,
            activate_on_close: ActivateOnClose::default(),
            close_window_when_no_items: CloseWindowWhenNoItems::default(),
            autosave_should_save_on_close: false,
            inactive_pane_overlay_opacity: Some(1.0),
            active_pane_border_size: Some(0.0),
            focus_follows_mouse: FocusFollowsMouse::default(),
            resize_all_panels_in_dock: vec![DockPosition::Left],
            bottom_dock_layout: BottomDockLayout::default(),
            zoomed_padding: true,
        }
    }
}

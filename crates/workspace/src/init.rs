//! Composition root for the workspace layer: the one place that installs
//! everything the crate needs at startup (Zed's `workspace::init` analog).
//! `WindowingPolicy` itself is installed by the binary — it needs the app's
//! `build_window_options`.

use gpui::App;

use crate::{keymap, windowing::WindowRegistry};

/// Installs the workspace layer's process-wide wiring. Call once at startup,
/// after `settings::init` and `WindowingPolicy::set_global`, before any
/// window is opened.
pub fn install(cx: &mut App) {
    keymap::install(cx);
    // Install the assembly search-bar seam + session-restore registration,
    // mirroring how `zed.rs` wires `PaneSearchBarCallbacks` at startup.
    workspace_zed::init(cx);
    WindowRegistry::install(cx);
}

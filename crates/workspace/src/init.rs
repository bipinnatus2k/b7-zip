//! Composition root for the workspace layer: the one place that installs
//! everything the crate needs at startup (Zed's `workspace::init` analog).
//! `AppState` itself is installed by the binary — it needs the app's
//! `build_window_options`.

use gpui::App;

use crate::keymap;

/// Installs the workspace layer's process-wide wiring. Call once at startup,
/// after `settings::init` and `AppState::set_global`, before any window.
pub fn install(cx: &mut App) {
    keymap::install(cx);
}

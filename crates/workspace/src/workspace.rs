//! Workspace layer: window shells, the open flow, and the window registry.
//!
//! Window model (CONTEXT.md 窗口与容器): a **main window** is the tabbed
//! shell (welcome tabs live only here); a **document window** carries exactly
//! one archive with no tab strip. The startup-snapshot
//! [`WindowingPolicy`] routes every open: single-window mode opens archives
//! as tabs in the main window, multi-window mode opens one document window
//! per archive — duplicates focus the existing tab/window instead.
//!
//! Module map:
//!
//! | module        | responsibility                                          |
//! |---------------|----------------------------------------------------------|
//! | [`state`]     | `WindowingPolicy` global (mode snapshot + window options)|
//! | [`windowing`] | window registry: shapes, per-path lookup, activation     |
//! | [`app_host`]  | the per-window shell: chrome slots, empty-state semantics|
//! | [`open`]      | the open flow: routing, singleton matching, creation     |
//! | [`components`]| shell components: title bar, panels, welcome, mock doc   |
//! | [`keymap`]    | the default keymap                                       |
//! | [`keys`]      | this crate's settings keys (general / recents groups)    |
//! | [`init`]      | composition root                                         |
//!
//! The container machinery itself (panes, docks, items, toolbar/status
//! collections) lives in `workspace_core`; this crate is the assembly.

pub mod app_host;
pub mod components;
pub mod init;
pub mod keymap;
pub mod keys;
pub mod open;
pub mod state;
pub mod windowing;

pub use app_host::AppHost;
pub use init::install;
pub use keys::general::WindowingMode;
pub use open::{open_archives, open_main_window, open_startup_window};
pub use state::WindowingPolicy;
pub use windowing::{WindowRegistry, WindowShape, activate_any_window};

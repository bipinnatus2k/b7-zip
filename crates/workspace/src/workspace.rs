//! Workspace layer: windows, workspace containers, and their content.
//!
//! One OS window hosts a [`MultiWorkspace`] container, which holds any
//! number of `gpui_workspace::Workspace`s — one per opened archive, plus the
//! pinned Home — switched by the top workspace tab bar. The windowing core
//! supports both business modes: single-window multi-workspace (default) and
//! multi-window with one workspace each (`settings.windowing_mode`).
//!
//! Module map (the partition mirrors the responsibilities of Zed's
//! `crates/workspace`):
//!
//! | module              | responsibility                                     |
//! |---------------------|----------------------------------------------------|
//! | [`state`]           | `AppState` global (store + window options builder) |
//! | [`workspace_store`] | window↔container registry                          |
//! | [`multi_workspace`] | the per-window container: tabs, activation, chrome |
//! | [`open`]            | the open flow: matching, placement, window creation|
//! | [`windowing`]       | window enumeration/activation helpers              |
//! | [`placeholder`]     | skeleton content; the document layer replaces this |
//! | [`actions`]         | container-level action vocabulary                  |
//! | [`keymap`]          | the default keymap                                 |
//! | [`init`]            | composition root                                   |
//!
//! `gpui-workspace` (the vendored Zed workspace core) supplies the
//! per-workspace machinery: docks, panes, and item tabs.


pub mod init;
pub(crate) mod keymap;
pub mod multi_workspace;
pub mod placeholder;
pub mod state;
mod app_host;
pub mod components;
mod app_service;

pub use init::install;
pub use state::AppState;

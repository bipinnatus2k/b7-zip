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

pub mod actions;
pub mod init;
pub(crate) mod keymap;
pub mod multi_workspace;
pub mod open;
pub mod placeholder;
pub mod state;
pub mod windowing;
pub mod workspace_store;

pub use init::install;
pub use multi_workspace::{MultiWorkspace, MultiWorkspaceEvent};
pub use open::{
    new_local, open_new, open_paths, OpenMode, OpenOptions, OpenResult, WorkspaceMatching,
};
pub use state::AppState;
pub use windowing::{
    activate_any_workspace_window, activate_any_workspace_window_async, workspace_for_window,
    workspace_windows,
};
pub use workspace_store::WorkspaceStore;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gpui::{AnyView, AppContext, TaskExt as _, TestAppContext, WindowOptions};
    use gpui_kit::component::Root;
    use gpui_workspace::Workspace;

    use crate::multi_workspace::MultiWorkspace;
    use crate::{placeholder, AppState, WorkspaceStore};

    type ShellWindow = gpui::WindowHandle<Root>;

    fn init_test_app(cx: &mut TestAppContext) {
        cx.update(|cx| {
            // The gpui-kit shell installs the theme global the components read.
            gpui_kit::init(cx);
            settings::init_with(
                Default::default(),
                std::env::temp_dir().join("bit7zfm-workspace-test-settings.json"),
                cx,
            );
            AppState::set_global(
                AppState {
                    workspace_store: cx.new(WorkspaceStore::new),
                    build_window_options: |_| WindowOptions::default(),
                },
                cx,
            );
            crate::install(cx);
        });
    }

    /// Opens a window the way `new_local` does: a Home workspace inside a
    /// container, rooted at the gpui-kit shell.
    fn open_home_window(cx: &mut TestAppContext) -> ShellWindow {
        cx.add_window(|window, cx| {
            let workspace = cx.new(|cx| {
                let mut workspace = Workspace::new(None, window, cx);
                placeholder::add_home(&mut workspace, window, cx);
                workspace
            });
            let container = cx.new(|cx| MultiWorkspace::new(workspace, window, cx));
            Root::new(AnyView::from(container), window, cx)
        })
    }

    fn container_for(
        window: &ShellWindow,
        cx: &mut TestAppContext,
    ) -> gpui::Entity<MultiWorkspace> {
        let any: gpui::AnyWindowHandle = (*window).into();
        cx.update(|cx| crate::windowing::workspace_for_window(&any, cx))
            .expect("the window hosts a workspace container")
    }

    fn held_count(container: &gpui::Entity<MultiWorkspace>, cx: &mut TestAppContext) -> usize {
        cx.update(|cx| container.read(cx).workspaces().count())
    }

    fn displayed_location(
        container: &gpui::Entity<MultiWorkspace>,
        cx: &mut TestAppContext,
    ) -> Option<PathBuf> {
        cx.update(|cx| placeholder::workspace_location(container.read(cx).workspace(), cx))
    }

    /// Creates an archive workspace inside `window` and displays it.
    fn open_archive_tab(
        window: &ShellWindow,
        container: &gpui::Entity<MultiWorkspace>,
        cx: &mut TestAppContext,
    ) -> gpui::Entity<Workspace> {
        let archive = window
            .update(cx, |_, window, cx| {
                cx.new(|cx| Workspace::new(None, window, cx))
            })
            .unwrap();
        window
            .update(cx, |_, window, cx| {
                container.update(cx, |multi_workspace, cx| {
                    multi_workspace.activate(archive.clone(), None, window, cx);
                });
            })
            .unwrap();
        archive
    }

    #[gpui::test]
    fn home_is_retained_and_closing_tabs_falls_back_to_it(cx: &mut TestAppContext) {
        init_test_app(cx);
        let window = open_home_window(cx);
        let container = container_for(&window, cx);
        assert_eq!(held_count(&container, cx), 1);
        assert_eq!(displayed_location(&container, cx), None);
        let home = cx.update(|cx| container.read(cx).workspace().clone());
        assert!(cx.update(|cx| container.read(cx).active_workspace_is_retained()));

        let archive = open_archive_tab(&window, &container, cx);
        assert_eq!(held_count(&container, cx), 2);
        assert_eq!(
            cx.update(|cx| container.read(cx).workspace().clone()),
            archive
        );
        // Home survived the navigation away (pinned, as in the fork).
        assert!(cx.update(|cx| container.read(cx).is_workspace_retained(&home)));

        // Closing the archive tab falls back to Home.
        window
            .update(cx, |_, window, cx| {
                container.update(cx, |multi_workspace, cx| {
                    multi_workspace.close_workspace(&archive, window, cx);
                });
            })
            .unwrap();
        assert_eq!(held_count(&container, cx), 1);
        assert_eq!(
            cx.update(|cx| container.read(cx).workspace().clone()),
            home
        );

        // The pinned Home itself refuses to close.
        window
            .update(cx, |_, window, cx| {
                container.update(cx, |multi_workspace, cx| {
                    multi_workspace.close_workspace(&home, window, cx);
                });
            })
            .unwrap();
        assert_eq!(held_count(&container, cx), 1);
    }

    #[gpui::test]
    fn the_displayed_workspace_owns_the_chrome_cell(cx: &mut TestAppContext) {
        init_test_app(cx);
        let window = open_home_window(cx);
        let container = container_for(&window, cx);
        let home = cx.update(|cx| container.read(cx).workspace().clone());
        assert!(cx.update(|cx| home.read(cx).owns_chrome()));

        let archive = open_archive_tab(&window, &container, cx);
        assert!(!cx.update(|cx| home.read(cx).owns_chrome()));
        assert!(cx.update(|cx| archive.read(cx).owns_chrome()));

        window
            .update(cx, |_, window, cx| {
                container.update(cx, |multi_workspace, cx| {
                    multi_workspace.close_workspace(&archive, window, cx);
                });
            })
            .unwrap();
        assert!(cx.update(|cx| home.read(cx).owns_chrome()));
    }

    #[gpui::test]
    async fn open_flow_places_workspaces_per_windowing_mode(cx: &mut TestAppContext) {
        init_test_app(cx);
        let archive = |name: &str| PathBuf::from(format!(r"C:\archives\{name}"));

        // Single-window (the default): the first open creates the window,
        // further archives become tabs inside it…
        cx.update(|cx| {
            workspace::open_paths(&[archive("a.7z")], AppState::global(cx), Default::default(), cx)
                .detach_and_log_err(cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);

        cx.update(|cx| {
            workspace::open_paths(&[archive("b.7z")], AppState::global(cx), Default::default(), cx)
                .detach_and_log_err(cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        let window_any = cx.windows().remove(0);
        let container = cx
            .update(|cx| crate::windowing::workspace_for_window(&window_any, cx))
            .unwrap();
        assert_eq!(held_count(&container, cx), 2);

        // …and re-opening an archive only re-displays its workspace.
        cx.update(|cx| {
            workspace::open_paths(&[archive("a.7z")], AppState::global(cx), Default::default(), cx)
                .detach_and_log_err(cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        assert_eq!(held_count(&container, cx), 2);
        assert_eq!(displayed_location(&container, cx), Some(archive("a.7z")));

        // Multi-window: the next archive gets a window of its own, whose
        // container anchors exactly that one workspace.
        cx.update(|cx| {
            settings::update(cx, |settings| {
                settings.windowing_mode = settings::WindowingMode::MultiWindow;
            });
        });
        cx.update(|cx| {
            workspace::open_paths(&[archive("c.7z")], AppState::global(cx), Default::default(), cx)
                .detach_and_log_err(cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 2);
        for window in cx.windows() {
            let container = cx
                .update(|cx| crate::windowing::workspace_for_window(&window, cx))
                .unwrap();
            let held = held_count(&container, cx);
            assert!(
                held == 2 || held == 1,
                "windows host either the multi-workspace or their single archive"
            );
            if held == 1 {
                assert_eq!(
                    displayed_location(&container, cx),
                    Some(archive("c.7z"))
                );
            }
        }
    }

    use crate as workspace;
}

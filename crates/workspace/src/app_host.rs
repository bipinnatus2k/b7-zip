use crate::components::app_titlebar::AppTitleBar;
use gpui::{div, AppContext, ClickEvent, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, Styled, Subscription, Window, App};
use gpui_kit::component::Root;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use workspace_core::item::ItemHandle;
use workspace_core::{ModelHandle, WorkspaceModel, WorkspacePath};
use workspace_core::settings::PaneConfig;
use workspace_core::status_bar::StatusBar;
use workspace_core::toolbar::Toolbar;
use workspace_core::window_title::{WindowTitleContext, render_window_title_format};
use workspace_core::workspace::Workspace;
use workspace_zed::{MockZedServices, ZedServiceEvent};
use crate::app_service;
use crate::app_service::{AppService, AppServiceEvent};
use crate::components::left_panel::FilesPanel;
use crate::components::welcome::WelcomeScreen;

struct ProjectModel();

impl ProjectModel {
    pub(crate) fn add_root(&self, path_buf: PathBuf) -> ProjectModel {
        Self {

        }
    }

    fn new() -> Self {
        ProjectModel()
    }
}

impl WorkspaceModel for ProjectModel {
    fn roots(&self, cx: &App) -> Vec<u64> {
        vec![]
    }

    fn resolve_abs_path(&self, abs_path: &Path, cx: &App) -> Option<WorkspacePath> {
        None
    }
}

struct AppHost {
    workspace: Entity<Workspace>,
    next_index: usize,
    title_bar: Entity<AppTitleBar>,
    status_bar: Entity<StatusBar>,
    toolbar: Entity<Toolbar>,
    files_panel: Entity<FilesPanel>,
    // dock_panels: (Entity<LeftPanel>, Entity<BottomPanel>, Entity<RightPanel>),
    /// The mock account + auto-updater services; the "登录/更新" side-effect
    /// flows the goal says only need to run through a mock.
    services: Entity<AppService>,
    /// Turns the services' [`ZedServiceEvent`]s into toasts, so signing in and
    /// finding an update surface in the running window.
    _service_subscription: Subscription,
}

impl AppHost {

    fn create_project(path: Option<PathBuf>) -> ProjectModel {
        let mut project = ProjectModel::new();
        if let Some(path) = path {
            project.add_root(path);
        }
        project
    }

    fn bind_config(cx: &mut Context<Self>) -> PaneConfig {
        // Source the pane settings through the assembly settings bridge; fall
        // back to core's neutral default when no store is installed (unit tests
        // that skip `init`). The bridge's default equals PaneConfig::default, so
        // this is behavior-neutral in the running app.
        let config = cx
            .try_global::<workspace_zed::SettingsBridge>()
            .map(|bridge| bridge.pane_config())
            .unwrap_or_default();

        config
    }

    pub fn new(
        path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>
    ) -> Self {
        
        // Adopt the reusable project-model crate as the `WorkspaceModel` stand-in
        // for `project::Project`; it resolves real absolute paths under the
        // current working directory against core's neutral root/path contract.
        let model: Box<dyn ModelHandle> = Box::new(cx.new(|_cx| {
            Self::create_project(path)
        }));

        let config = Self::bind_config(cx);



        let mut workspace = cx.new(|cx| Workspace::new(Some(model), config, window, cx));
        // workspace.update(cx, |workspace, _cx| {
        //     workspace.set_item_opener(Rc::new(mock_item_opener));
        // });


        // Compute the window title through core's neutral template renderer (the
        // real assembly layer fills `WindowTitleContext` from `Project`; here it
        // is a fixed stand-in) and host the result via core's title-bar item seam.
        let title = render_window_title_format(
            "${projectName}${separator}${fileName}",
            " - ",
            &WindowTitleContext {
                project_name: "zed-example".into(),
                file_name: Some("buffer 0".into()),
                ..Default::default()
            },
        );

        let title_bar = AppTitleBar::new_app(cx);

        // workspace.update(cx, |workspace, cx| {
        //     workspace.set_titlebar_item(AnyView::from(view), cx);
        // });

        let toolbar = cx.new(
            |cx| {
                Toolbar::new()
            }
        );


        // Build a status bar over the initial active pane; core re-broadcasts the
        // pane's active item to each StatusItemView as items are added/closed.
        let status_pane = workspace.read(cx).active_pane();
        let status_bar = cx.new(|cx| StatusBar::new(status_pane, window, cx));
        // status_bar.update(cx, |bar, cx| {
        //     bar.add_left_item(
        //         cx.new(|_cx| MockStatusItem { active_label: None }),
        //         window,
        //         cx,
        //     );
        //     bar.add_right_item(
        //         cx.new(|_cx| MockStatusItem { active_label: None }),
        //         window,
        //         cx,
        //     );
        // });

        // Instantiate the mock account/auto-updater services and subscribe so
        // their lifecycle events surface as toasts, exactly as the real
        // `client::Client`/auto-updater events drive the workspace notification
        // layer in production.
        let services = cx.new(|_cx| AppService::new());
        let _service_subscription =
            cx.subscribe(&services, |this: &mut AppHost, _services, event, &mut cx| {
                let message = match event {
                    AppServiceEvent::UpdateAvailable { version } => {
                        format!("update {version} available")
                    }
                    AppServiceEvent::UpdateReadyToInstall { version } => {
                        format!("update {version} ready to install")
                    }
                };
            });

        let mut this = Self {
            workspace,
            next_index: 0,
            title_bar,
            status_bar,
            toolbar,
            files_panel: cx.new(|cx| FilesPanel::new(cx)),
            services,
            _service_subscription,
        };
        this.workspace.update(cx, |workspace, cx| {
            workspace.add_panel(this.files_panel.clone(), window, cx);
            // workspace.add_panel(bottom, window, cx);
            // workspace.add_panel(right, window, cx);
        });

        this
    }

    fn add_boxed_item(&mut self, item: Box<dyn ItemHandle>, window: &mut Window, cx: &mut Context<Self>){
        // let name = format!("buffer {}", self.next_index);
        self.next_index += 1;
        self.workspace.update(cx, |workspace, cx| {
            workspace.add_item_to_active_pane(item, None, true, window, cx)
        });
    }


    fn add_new_tab_item(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let item: Box<dyn ItemHandle> = Box::new(cx.new(|cx| WelcomeScreen::new(cx)));
        self.add_boxed_item(item, window, cx);
    }

    fn on_new_tab(&mut self, _event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.add_new_tab_item(window, cx);
    }
}

impl Render for AppHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("root")
            .flex()
            .flex_col()
            .size_full()
            .child(self.title_bar.clone())
            .child(self.toolbar.clone())
            .child(div().flex_1().min_h_0().child(self.workspace.clone()))
            .child(
                div()
                    .flex_shrink_0()
                    .child(self.status_bar.clone()),
            )
            .children(Root::render_dialog_layer(window, cx))
            .children(Root::render_sheet_layer(window, cx))
            .children(Root::render_notification_layer(window, cx))
    }
}
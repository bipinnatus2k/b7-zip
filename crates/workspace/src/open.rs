//! The open flow: every path that turns user intent into "some archive is
//! visible in some window" funnels through here.
//!
//! Ported from Zed's decision chain (`open_paths` → `find_existing_workspace`
//! → `Workspace::new_local`, `workspace.rs:10946-11362`): the
//! [`WorkspaceMatching`] reuse policy, the [`OpenMode`] placement override,
//! and the requesting-window fallback. Two business adaptations:
//!
//! - Each archive becomes its **own** workspace tab, so `open_paths` matches
//!   and opens per path instead of loading a path list into one workspace
//!   (Zed's item-opening step is the document layer's to add).
//! - Zed's `add_dirs_to_sidebar` fallback slot decides between "add to the
//!   active window" and "open a new window"; here that decision **is** the
//!   windowing-mode setting (`single_window` → display a tab in the active
//!   window, `multi_window` → a new window per archive).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use gpui::{AnyView, AnyWindowHandle, App, AppContext, AsyncApp, Context, Entity, Task, Window};
use gpui_kit::component::Root;
use gpui_workspace::item::ItemHandle;
use gpui_workspace::Workspace;

use crate::multi_workspace::MultiWorkspace;
use crate::{placeholder, windowing, AppState};

/// Controls whether to reuse an existing workspace whose content presents
/// the given path, and how broadly to match. (Zed's enum, with the archive
/// semantics: a workspace's location is the archive it has open.)
///
/// `MatchExact` is the only mode implemented: the archive document layer
/// will define what sub-path matching means for archives.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WorkspaceMatching {
    /// Always open a new workspace. No matching against existing workspaces.
    None,
    /// Match the path against the archives already open in some workspace.
    #[default]
    MatchExact,
    /// Reserved: match paths inside existing archives (Zed matches files and
    /// directories inside worktrees, excluding the roots).
    MatchSubpaths,
    /// Reserved: match including sub-paths and fall back to any existing
    /// window (Zed's `zed -a` semantics).
    MatchSubdirectory,
}

/// Whether a new workspace lands in the existing window (as the displayed
/// tab), or in a window of its own. (Zed's `OpenMode`.)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenMode {
    /// Add the workspace to the requesting window without switching to it.
    Add,
    /// Add the workspace to the requesting window and display it.
    #[default]
    Activate,
    /// Ignore the requesting window; put the workspace in a new window.
    NewWindow,
}

#[derive(Clone, Default)]
pub struct OpenOptions {
    pub workspace_matching: WorkspaceMatching,
    /// The window a new workspace tab belongs in; `None` lets the flow pick
    /// (the active container window in single-window mode, a fresh window in
    /// multi-window mode or when none is open).
    pub requesting_window: Option<Entity<MultiWorkspace>>,
    pub open_mode: OpenMode,
}

impl OpenOptions {
    /// Whether the flow may reuse an existing workspace/window instead of
    /// always creating one. (Zed's `should_reuse_existing_window`: matching
    /// must be enabled and the mode must not force a new window.)
    fn reuse_enabled(&self) -> bool {
        self.workspace_matching != WorkspaceMatching::None && self.open_mode != OpenMode::NewWindow
    }
}

/// The result of opening paths via [`open_paths`]/[`new_local`]/[`open_new`].
pub struct OpenResult {
    pub window: AnyWindowHandle,
    pub multi_workspace: Entity<MultiWorkspace>,
    pub workspace: Entity<Workspace>,
    pub opened_items: Vec<Option<Result<Box<dyn ItemHandle>>>>,
}

/// Opens each archive path as its own workspace: an already-open archive is
/// re-displayed in whichever window holds it (per [`WorkspaceMatching`]);
/// the rest are placed per the windowing-mode setting. With no paths, opens
/// a fresh Home workspace.
pub fn open_paths(
    abs_paths: &[PathBuf],
    app_state: Arc<AppState>,
    open_options: OpenOptions,
    cx: &mut App,
) -> Task<Result<OpenResult>> {
    let abs_paths = abs_paths.to_vec();
    cx.spawn(async move |cx| {
        // Zed canonicalizes through the fs executor before matching, so
        // links and casing can't duplicate workspaces. `dunce` keeps the
        // `\\?\` prefixes off the resulting display paths.
        let canonicalized = cx
            .background_executor()
            .spawn(async move {
                abs_paths
                    .iter()
                    .map(|path| dunce::canonicalize(path).unwrap_or_else(|_| path.clone()))
                    .collect::<Vec<_>>()
            })
            .await;

        let mut result: Option<OpenResult> = None;
        for path in canonicalized {
            result = Some(if let Some((window, container, workspace)) =
                cx.update(|cx| find_existing_workspace(&path, &open_options, cx))
            {
                display_existing(window, container, workspace, cx)
            } else {
                let mut this = open_options.clone();
                if this.reuse_enabled() && this.requesting_window.is_none() {
                    // Zed's fallback slot: no workspace matched, so pick
                    // where a new one lands — here, from the windowing-mode
                    // setting.
                    let single_window = cx.update(|cx| {
                        settings::global(cx).windowing_mode
                            == settings::WindowingMode::SingleWindow
                    });
                    if single_window {
                        this.requesting_window = cx.update(|cx| active_or_first_container(cx));
                    } else {
                        this.open_mode = OpenMode::NewWindow;
                    }
                }
                let task =
                    cx.update(|cx| new_local(vec![path], app_state.clone(), this.requesting_window, None, this.open_mode, cx));
                task.await?
            });
        }

        match result {
            Some(result) => Ok(result),
            // No paths at all: a fresh Home workspace, as Zed's empty
            // `new_local` call does.
            None => {
                let task = cx.update(|cx| {
                    new_local(
                        Vec::new(),
                        app_state,
                        open_options.requesting_window,
                        None,
                        open_options.open_mode,
                        cx,
                    )
                });
                task.await
            }
        }
    })
}

/// Opens a fresh Home workspace in a new window (or, with a requesting
/// window and non-`NewWindow` mode, in that window). Port of Zed's
/// `open_new`.
pub fn open_new(
    open_options: OpenOptions,
    app_state: Arc<AppState>,
    cx: &mut App,
    init: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static + Send,
) -> Task<Result<()>> {
    let addition = open_options.open_mode;
    let task = new_local(
        Vec::new(),
        app_state,
        open_options.requesting_window,
        Some(Box::new(init)),
        addition,
        cx,
    );
    cx.spawn(async move |cx| {
        let result = task.await?;
        cx.update(|cx| {
            result
                .window
                .update(cx, |_, window: &mut Window, _: &mut App| {
                    window.activate_window()
                })
                .ok();
        });
        Ok(())
    })
}

/// The single workspace-creation path: builds a [`Workspace`], runs `init`
/// to fill its content, and hosts it either in the requesting window's
/// container (per [`OpenMode`]) or in a brand-new window whose container
/// anchors it. Port of Zed's `Workspace::new_local`, minus the persistence
/// lookups (deferred).
pub fn new_local(
    abs_paths: Vec<PathBuf>,
    app_state: Arc<AppState>,
    requesting_window: Option<Entity<MultiWorkspace>>,
    init: Option<Box<dyn FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + Send>>,
    open_mode: OpenMode,
    cx: &mut App,
) -> Task<Result<OpenResult>> {
    cx.spawn(async move |cx| {
        let paths = cx
            .background_executor()
            .spawn(async move {
                abs_paths
                    .iter()
                    .map(|path| dunce::canonicalize(path).unwrap_or_else(|_| path.clone()))
                    .collect::<Vec<_>>()
            })
            .await;

        let window_to_replace = match open_mode {
            OpenMode::NewWindow => None,
            _ => requesting_window,
        };

        // Content for the workspace when the caller supplied no init: the
        // document layer's item opening will replace this fallback.
        let fallback_init: Box<dyn FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + Send> =
            Box::new(move |workspace, window, cx| {
                placeholder::add_skeleton_content(workspace, &paths, window, cx);
            });
        let init = init.unwrap_or(fallback_init);

        let (window, container, workspace): (
            AnyWindowHandle,
            Entity<MultiWorkspace>,
            Entity<Workspace>,
        ) = if let Some(container) = window_to_replace {
            let Some(window) = cx.update(|cx| window_for_container(&container, cx)) else {
                anyhow::bail!("the requesting window no longer hosts a workspace container");
            };
            let workspace = cx.update({
                let container = container.clone();
                move |cx| {
                    window.update(cx, |_, window: &mut Window, cx: &mut App| {
                        let workspace = cx.new(|cx| {
                            let mut workspace = Workspace::new(None, window, cx);
                            // Run init while building the entity so items are
                            // in place before the first render (as in Zed).
                            init(&mut workspace, window, cx);
                            workspace
                        });
                        container.update(cx, |multi_workspace, cx| match open_mode {
                            OpenMode::Activate => {
                                multi_workspace.activate(workspace.clone(), None, window, cx)
                            }
                            OpenMode::Add => multi_workspace.add(workspace.clone(), window, cx),
                            OpenMode::NewWindow => unreachable!("filtered above"),
                        });
                        workspace
                    })
                }
            })?;
            (window, container, workspace)
        } else {
            let (window, container, workspace) = cx
                .update(
                    |cx| -> Result<(AnyWindowHandle, Entity<MultiWorkspace>, Entity<Workspace>)> {
                        let options = (app_state.build_window_options)(cx);
                        let stored = std::cell::RefCell::new(None);
                        let window = cx.open_window(options, {
                            |window, cx| {
                                let workspace = cx.new(|cx| {
                                    let mut workspace = Workspace::new(None, window, cx);
                                    init(&mut workspace, window, cx);
                                    workspace
                                });
                                let container =
                                    cx.new(|cx| MultiWorkspace::new(workspace.clone(), window, cx));
                                *stored.borrow_mut() =
                                    Some((container.clone(), workspace.clone()));
                                cx.new(|cx| {
                                    Root::new(AnyView::from(container.clone()), window, cx)
                                })
                            }
                        })?;
                        let (container, workspace) = stored
                            .into_inner()
                            .expect("the window's view tree was just built");
                        anyhow::Ok((window.into(), container, workspace))
                    },
                )?;
            (window, container, workspace)
        };

        // Zed activates the window here for NewWindow/Activate; do it
        // unconditionally — re-displaying an archive in a background window
        // should surface that window too.
        cx.update(|cx| {
            window
                .update(cx, |_, window: &mut Window, _: &mut App| {
                    window.activate_window()
                })
                .ok();
        });

        Ok(OpenResult {
            window,
            multi_workspace: container,
            workspace,
            // The document layer fills this when paths become items.
            opened_items: Vec::new(),
        })
    })
}

/// Searches every open container for a workspace presenting `location`.
/// (Port of `find_existing_workspace`, `MatchExact` only — see
/// [`WorkspaceMatching`].)
fn find_existing_workspace(
    location: &Path,
    open_options: &OpenOptions,
    cx: &App,
) -> Option<(AnyWindowHandle, Entity<MultiWorkspace>, Entity<Workspace>)> {
    if open_options.workspace_matching == WorkspaceMatching::None {
        return None;
    }

    for (window, container) in AppState::try_global(cx)?
        .workspace_store
        .read(cx)
        .containers_with_windows()
    {
        let Some(container) = container.upgrade() else {
            continue;
        };
        for workspace in container.read(cx).workspaces().cloned().collect::<Vec<_>>() {
            if placeholder::workspace_location(&workspace, cx).as_deref() == Some(location) {
                return Some((window, container, workspace));
            }
        }
    }
    None
}

/// Brings `window` forward and displays `workspace` in its container.
fn display_existing(
    window: AnyWindowHandle,
    container: Entity<MultiWorkspace>,
    workspace: Entity<Workspace>,
    cx: &mut AsyncApp,
) -> OpenResult {
    cx.update(|cx| {
        window
            .update(cx, |_, window: &mut Window, cx: &mut App| {
                window.activate_window();
                container.update(cx, |multi_workspace, cx| {
                    multi_workspace.activate(workspace.clone(), None, window, cx);
                });
            })
            .ok();
        OpenResult {
            window,
            multi_workspace: container,
            workspace,
            opened_items: Vec::new(),
        }
    })
}

/// The container window to add a workspace tab to: the active window if it
/// hosts a container, else the first container window. `None` when only
/// fresh windows remain an option.
fn active_or_first_container(cx: &App) -> Option<Entity<MultiWorkspace>> {
    cx.active_window()
        .and_then(|window| windowing::workspace_for_window(&window, cx))
        .or_else(|| {
            let state = AppState::try_global(cx)?;
            state
                .workspace_store
                .read(cx)
                .containers()
                .find_map(|container| container.upgrade())
        })
}

/// The window hosting `container`, per the store.
fn window_for_container(container: &Entity<MultiWorkspace>, cx: &App) -> Option<AnyWindowHandle> {
    AppState::try_global(cx)?
        .workspace_store
        .read(cx)
        .containers_with_windows()
        .find(|(_, row_container)| row_container == &container.downgrade())
        .map(|(window, _)| window)
}

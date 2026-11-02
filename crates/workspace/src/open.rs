//! The open flow. Every entry point — CLI args, the single-instance pipe,
//! `on_open_urls`, tray actions — lands here. The startup-snapshot windowing
//! mode ([`WindowingPolicy`]) decides where a newly opened archive goes: a
//! tab in the main window, or one document window per archive (CONTEXT.md
//! 窗口模式/压缩文档). Behaviors other than plain open (decompress, compress,
//! test, properties) belong to the archive-document layer and are logged for
//! now.

use ely_core::shell::Hosted;
use gpui::{
    AnyEntity, App, AppContext, Bounds, IntoElement, Pixels, SharedString, Size, WindowBounds,
    WindowHandle, WindowOptions,
};
use std::path::PathBuf;

use crate::keys::general::WindowingMode;
use crate::keys::recents;

use crate::app_host::AppHost;
use crate::state::WindowingPolicy;
use crate::windowing::{RegisteredWindow, WindowRegistry, WindowShape};

/// Opens the startup shell for the snapshotted windowing mode: the main
/// window in single-window mode; an empty document window (welcome content,
/// takes the first opened archive) in multi-window mode.
pub fn open_startup_window(cx: &mut App) -> anyhow::Result<()> {
    match WindowingPolicy::global(cx).windowing_mode {
        WindowingMode::SingleWindow => open_main_window(cx),
        WindowingMode::MultiWindow => {
            open_document_window(None, cx);
            Ok(())
        }
    }
}

/// Opens the shell's main window, or focuses the existing one.
pub fn open_main_window(cx: &mut App) -> anyhow::Result<()> {
    if let Some(existing) = cx.global::<WindowRegistry>().main_window() {
        activate(existing.window, cx);
        return Ok(());
    }

    let options = (WindowingPolicy::global(cx).build_window_options)(cx);
    let (window_handle, host) = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| AppHost::new(WindowShape::Main, None, window, cx))
    })?;
    cx.global_mut::<WindowRegistry>().insert(
        window_handle,
        WindowShape::Main,
        None,
        AnyEntity::from(host),
    );
    Ok(())
}

/// Opens archives from any external entry point, routing each canonical path
/// by the windowing-mode snapshot.
pub fn open_archives(paths: &[PathBuf], cx: &mut App) {
    let mode = WindowingPolicy::global(cx).windowing_mode;
    for path in paths {
        let canonical = match dunce::canonicalize(path) {
            Ok(canonical) => canonical,
            Err(error) => {
                log::warn!("open: cannot resolve path {path:?}: {error}");
                continue;
            }
        };
        recents::push(cx, &canonical.to_string_lossy());
        match mode {
            WindowingMode::SingleWindow => open_into_main_window(canonical, cx),
            WindowingMode::MultiWindow => open_document_window(Some(canonical), cx),
        }
    }
}

/// Opens `path` as a tab in the main window (creating the window if needed).
/// The shell enforces the single-tab rule per path.
fn open_into_main_window(path: PathBuf, cx: &mut App) {
    if let Err(error) = open_main_window(cx) {
        log::error!("open: main window unavailable: {error:#}");
        return;
    }
    let Some(registered) = cx.global::<WindowRegistry>().main_window() else {
        return;
    };
    let Ok(host) = registered.host.downcast::<AppHost>() else {
        log::error!("open: main window host is not an AppHost");
        return;
    };
    let _ = registered.window.update(cx, |_, window, cx| {
        host.update(cx, |host, cx| host.open_archive_document(path, window, cx));
    });
}

/// Focuses the document window already showing `path`, fills the empty
/// startup document window with it, or opens a new document window.
fn open_document_window(path: Option<PathBuf>, cx: &mut App) {
    if let Some(path) = path.as_ref() {
        if let Some(existing) = cx.global::<WindowRegistry>().document_window_for_path(path) {
            activate(existing, cx);
            return;
        }
        if let Some(empty) = cx.global::<WindowRegistry>().empty_document_window() {
            fill_empty_document_window(empty, path.clone(), cx);
            return;
        }
    }

    let options = (WindowingPolicy::global(cx).build_window_options)(cx);
    let opened = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| AppHost::new(WindowShape::Document, path.clone(), window, cx))
    });
    match opened {
        Ok((window_handle, host)) => {
            cx.global_mut::<WindowRegistry>().insert(
                window_handle,
                WindowShape::Document,
                path,
                AnyEntity::from(host),
            );
            activate(window_handle, cx);
        }
        Err(error) => {
            log::error!("failed to open document window for {path:?}: {error:#}")
        }
    }
}

/// Loads the first archive into an empty document window and records the
/// window as its owner (CONTEXT.md 空态: the window itself transitions from
/// empty to loaded).
fn fill_empty_document_window(empty: RegisteredWindow, path: PathBuf, cx: &mut App) {
    let Ok(host) = empty.host.downcast::<AppHost>() else {
        log::error!("open: document window host is not an AppHost");
        return;
    };
    let result = empty.window.update(cx, |_, window, cx| {
        host.update(cx, |host, cx| {
            host.open_archive_document(path.clone(), window, cx)
        })
    });
    match result {
        Ok(()) => cx
            .global_mut::<WindowRegistry>()
            .set_document_path(empty.window, path),
        Err(error) => log::error!("open: filling the startup window failed: {error:#}"),
    }
}

fn activate(window: gpui::AnyWindowHandle, cx: &mut App) {
    let _ = window.update(cx, |_, window, _cx| window.activate_window());
}

//! The open flow. Every entry point — CLI args, the single-instance pipe,
//! `on_open_urls`, tray actions — lands here. The startup-snapshot windowing
//! mode ([`WindowingPolicy`]) decides where a newly opened archive goes: a
//! tab in the main window, or one document window per archive (CONTEXT.md
//! 窗口模式/压缩文档). Behaviors other than plain open (decompress, compress,
//! test, properties) belong to the archive-document layer and are logged for
//! now.

use std::path::PathBuf;

use gpui::{AnyEntity, App, AppContext};
use settings::WindowingMode;

use crate::app_host::AppHost;
use crate::state::WindowingPolicy;
use crate::windowing::{WindowRegistry, WindowShape};

/// Opens the shell's main window, or focuses the existing one.
pub fn open_main_window(cx: &mut App) -> anyhow::Result<()> {
    if let Some(existing) = cx.global::<WindowRegistry>().main_window() {
        let _ = existing
            .window
            .update(cx, |_, window, _cx| window.activate_window());
        return Ok(());
    }

    let options = (WindowingPolicy::global(cx).build_window_options)(cx);
    let (window_handle, host) = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| AppHost::new(WindowShape::Main, None, window, cx))
    })?;
    cx.global_mut::<WindowRegistry>()
        .insert(window_handle, WindowShape::Main, None, AnyEntity::from(host));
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
        match mode {
            WindowingMode::SingleWindow => open_into_main_window(canonical, cx),
            WindowingMode::MultiWindow => open_document_window(canonical, cx),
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

/// Focuses the document window already showing `path`, or opens a new one.
fn open_document_window(path: PathBuf, cx: &mut App) {
    if let Some(existing) = cx.global::<WindowRegistry>().document_window_for_path(&path) {
        let _ = existing.update(cx, |_, window, _cx| window.activate_window());
        return;
    }

    let options = (WindowingPolicy::global(cx).build_window_options)(cx);
    let opened = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| AppHost::new(WindowShape::Document, Some(path.clone()), window, cx))
    });
    match opened {
        Ok((window_handle, host)) => {
            cx.global_mut::<WindowRegistry>().insert(
                window_handle,
                WindowShape::Document,
                Some(path),
                AnyEntity::from(host),
            );
            let _ = window_handle.update(cx, |_, window, _cx| window.activate_window());
        }
        Err(error) => log::error!("failed to open document window for {path:?}: {error:#}"),
    }
}

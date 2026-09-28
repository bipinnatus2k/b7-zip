//! Window registry: which windows exist, their shape, and which archive each
//! document window carries. The "one archive = one tab / one window"
//! singleton rule (CONTEXT.md 压缩文档) resolves through this registry, and
//! the tray's "bring up a window" lands in [`activate_any_window`].
//!
//! Entries carry the shell entity (`AppHost`, erased) alongside the handle:
//! a window's root view is the gpui-kit `Root` wrapper, so the shell is not
//! reachable by downcasting the handle — the open flow takes it from here.

use std::path::{Path, PathBuf};

use gpui::{AnyEntity, AnyWindowHandle, App, Global, WindowId};

/// What a registered window is. `Main` windows are the tabbed shell (the
/// only place welcome tabs exist); `Document` windows carry exactly one
/// archive and no tab strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowShape {
    Main,
    Document,
}

/// A live workspace window: the handle for activation plus the erased shell
/// entity for driving it.
#[derive(Clone)]
pub struct RegisteredWindow {
    pub window: AnyWindowHandle,
    pub host: AnyEntity,
}

struct WindowEntry {
    window: AnyWindowHandle,
    shape: WindowShape,
    document_path: Option<PathBuf>,
    host: AnyEntity,
}

/// Process-wide list of live workspace windows. The open flow inserts entries
/// on creation; the `on_window_closed` hook installed by
/// [`WindowRegistry::install`] removes them.
pub struct WindowRegistry {
    entries: Vec<WindowEntry>,
    _window_closed: Option<gpui::Subscription>,
}

impl Default for WindowRegistry {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            _window_closed: None,
        }
    }
}

impl Global for WindowRegistry {}

impl WindowRegistry {
    /// Installs the registry and its window-closed cleanup. Call once at
    /// startup, before any window is opened.
    pub fn install(cx: &mut App) {
        let mut registry = Self::default();
        registry._window_closed = Some(cx.on_window_closed(|cx, window_id| {
            cx.global_mut::<WindowRegistry>().remove(window_id);
        }));
        cx.set_global(registry);
    }

    fn remove(&mut self, window_id: WindowId) {
        self.entries
            .retain(|entry| entry.window.window_id() != window_id);
    }

    /// Registers a live window. Called by the open flow right after the
    /// window is created.
    pub fn insert(
        &mut self,
        window: AnyWindowHandle,
        shape: WindowShape,
        document_path: Option<PathBuf>,
        host: AnyEntity,
    ) {
        self.entries.push(WindowEntry {
            window,
            shape,
            document_path,
            host,
        });
    }

    /// The most recently opened main window, if any.
    pub fn main_window(&self) -> Option<RegisteredWindow> {
        self.entries
            .iter()
            .rev()
            .find(|entry| entry.shape == WindowShape::Main)
            .map(|entry| RegisteredWindow {
                window: entry.window,
                host: entry.host.clone(),
            })
    }

    /// The document window currently showing `path`, if any. Paths must be
    /// canonical on both sides (the open flow canonicalizes before calling).
    pub fn document_window_for_path(&self, path: &Path) -> Option<AnyWindowHandle> {
        self.entries
            .iter()
            .rev()
            .find(|entry| {
                entry.shape == WindowShape::Document && entry.document_path.as_deref() == Some(path)
            })
            .map(|entry| entry.window)
    }

    /// The most recent document window still in its empty state (the startup
    /// window of a multi-window session). The first opened archive fills it
    /// instead of spawning another window.
    pub fn empty_document_window(&self) -> Option<RegisteredWindow> {
        self.entries
            .iter()
            .rev()
            .find(|entry| entry.shape == WindowShape::Document && entry.document_path.is_none())
            .map(|entry| RegisteredWindow {
                window: entry.window,
                host: entry.host.clone(),
            })
    }

    /// Records that the given window now shows `path` (an empty startup
    /// document window took its first archive).
    pub fn set_document_path(&mut self, window: AnyWindowHandle, path: PathBuf) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.window == window)
        {
            entry.document_path = Some(path);
        }
    }
}

/// Activates the most relevant window: the main window if one exists,
/// otherwise the newest window of any shape. Returns whether a window was
/// found (the tray uses the answer to decide whether to open a fresh one).
pub fn activate_any_window(cx: &mut App) -> bool {
    let registry = cx.global::<WindowRegistry>();
    let target = registry
        .main_window()
        .map(|registered| registered.window)
        .or_else(|| {
            registry
                .entries
                .last()
                .map(|entry| entry.window)
        });
    let Some(window) = target else {
        return false;
    };
    let _ = window.update(cx, |_, window, _cx| window.activate_window());
    true
}

//! The toast hub: a registry of the per-window [`Toaster`] entities so
//! layers that hold no window (the archive document model, job machinery)
//! can still surface a short message in a named window. `AppHost` registers
//! its toaster at construction; a push into a window that has died is a
//! quiet no-op.

use std::collections::HashMap;
use std::sync::RwLock;

use ely_core::feedback::{Toast, Toaster};
use gpui::{App, Global, WeakEntity};

#[derive(Default)]
pub struct ToastHub {
    /// Keyed by the window id (one `Toaster` per window, like the viewport).
    windows: RwLock<HashMap<u64, WeakEntity<Toaster>>>,
}

impl Global for ToastHub {}

impl ToastHub {
    /// The hub instance [`crate::install`] created. Panic-free by design of
    /// the install point: anything that could push a toast runs after init.
    pub fn install(cx: &mut App) {
        cx.set_global(Self::default());
    }

    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    /// Registers a window's toaster. `id` distinguishes windows; grab it
    /// with `window.window_handle().window_id().as_u64()` on both ends.
    pub fn register(&self, id: u64, toaster: WeakEntity<Toaster>) {
        self.windows.write().unwrap().insert(id, toaster);
    }

    /// The registered destination of the window `id`, if any — a peek, the
    /// registry keeps its entry.
    pub fn destination(&self, id: u64) -> Option<WeakEntity<Toaster>> {
        let windows = self.windows.read().unwrap();
        windows.get(&id).cloned()
    }

    /// Every registered destination, oldest first; callers take the handles
    /// out so the delivery's `cx` borrow never overlaps the registry's.
    pub fn destinations(&self) -> Vec<WeakEntity<Toaster>> {
        self.windows.read().unwrap().values().cloned().collect()
    }

    /// Forgets the window `id`'s destination (a dead window's cleanup).
    pub fn unregister(&self, id: u64) {
        self.windows.write().unwrap().remove(&id);
    }
}

/// The delivery convenience over [`ToastHub`]: the two-step (take the
/// handles, then update the entities) that keeps borrowck honest. Marks
/// the message in every live registered window — the same semantics the
/// job service's finish toasts ride — and stays quiet when no window
/// registered. Lives next to the hub because the borrow dance is the
/// hub's whole point.
pub fn push_toast_everywhere(cx: &mut App, toast: Toast) {
    let destinations: Vec<WeakEntity<Toaster>> =
        cx.global::<ToastHub>().destinations();
    let silent = destinations.is_empty();
    for destination in destinations {
        if let Some(toaster) = destination.upgrade() {
            let toast = toast.clone();
            toaster.update(cx, |toaster, cx| {
                toaster.push(toast, cx);
            });
        }
    }
    if silent {
        log::debug!("toast with no live destination");
    }
}

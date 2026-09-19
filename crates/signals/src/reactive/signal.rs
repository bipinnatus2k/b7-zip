//! `Signal` — an observable state cell backed by a gpui entity.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::{App, AppContext, Entity};

/// A clonable handle to a piece of reactive state. React's `useState` value:
/// reading is cheap, writing notifies every observer (see [`super::watch`]).
///
/// All clones share one backing entity, so passing a `Signal` around — or
/// providing it as context — gives every holder the same live value.
pub struct Signal<T> {
    entity: Entity<T>,
    /// Bumped on every mutation. Lets consumers memoize derived state
    /// (e.g. a table's sorted display order) against a cheap number
    /// instead of recomputing per frame. Shared by all handle clones.
    version: Arc<AtomicU64>,
}

impl<T: 'static> Signal<T> {
    /// Create a new signal holding `value`.
    pub fn new(cx: &mut App, value: T) -> Self {
        Signal {
            entity: cx.new(|_cx| value),
            version: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Monotonic (wrapping) counter of mutations through this handle.
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    /// The backing entity — pass to `cx.observe(...)` or [`super::watch`].
    pub fn entity(&self) -> &Entity<T> {
        &self.entity
    }

    /// Borrow the current value.
    pub fn read<'a>(&self, cx: &'a App) -> &'a T {
        self.entity.read(cx)
    }

    /// Clone out the current value.
    pub fn get(&self, cx: &App) -> T
    where
        T: Clone,
    {
        self.entity.read(cx).clone()
    }

    /// Replace the value and notify observers.
    pub fn set<C: AppContext>(&self, cx: &mut C, value: T) {
        self.entity.update(cx, |slot, cx| {
            *slot = value;
            cx.notify();
        });
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    /// Replace the value and notify observers, unless the new value equals
    /// the current one — then nothing happens (no notify).
    pub fn set_if_changed<C: AppContext>(&self, cx: &mut C, value: T)
    where
        T: PartialEq,
    {
        self.entity.update(cx, |slot, cx| {
            if *slot != value {
                *slot = value;
                cx.notify();
                self.version.fetch_add(1, Ordering::Relaxed);
            }
        });
    }

    /// Mutate the value in place and notify observers.
    pub fn update<C: AppContext>(&self, cx: &mut C, f: impl FnOnce(&mut T)) {
        self.entity.update(cx, |slot, cx| {
            f(slot);
            cx.notify();
        });
        self.version.fetch_add(1, Ordering::Relaxed);
    }
}

impl<T> Clone for Signal<T> {
    fn clone(&self) -> Self {
        Signal {
            entity: self.entity.clone(),
            version: Arc::clone(&self.version),
        }
    }
}

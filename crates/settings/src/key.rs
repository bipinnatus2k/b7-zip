//! Typed key handles: the read/write surface of one setting.

use std::marker::PhantomData;

use gpui::App;

use crate::leaf::KvLeaf;
use crate::store;

/// The schema kind of a leaf value, inferred by `keys!` from the declared
/// type. Purely descriptive metadata (schema export, future settings UI);
/// the read/write path goes through [`KvLeaf`](crate::KvLeaf), not this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KvBase {
    Bool,
    Int,
    Float,
    Str,
    StrList,
    Json,
}

/// [`KvBase`] plus the `Option` nullability flag. Copy so that keys stay
/// const-constructible (a `Box`-carrying enum would not be).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KvShape {
    pub base: KvBase,
    pub nullable: bool,
}

/// Static metadata attached to every key by `keys!`.
#[derive(Debug, Clone, Copy)]
pub struct KeyMeta {
    /// The key's `///` doc comment (schema description).
    pub description: &'static str,
    /// Dotted group name (the first path segment).
    pub group: &'static str,
    /// Display label of the group (future settings UI).
    pub label: &'static str,
    pub kind: KvShape,
    /// Old paths this key answers to; the store migrates them at load.
    pub aliases: &'static [&'static str],
}

/// A typed handle to one setting: the dotted path, its default, and its
/// metadata. Zero-sized and const-constructible so a whole key tree is a
/// `static`. `keys!` generates one per field; reading and writing go through
/// the global [`SettingsStore`](crate::SettingsStore).
pub struct Key<T: KvLeaf> {
    path: &'static str,
    default: fn() -> T,
    meta: KeyMeta,
    marker: PhantomData<fn() -> T>,
}

// Key's Copy/Clone/Debug must be manual: deriving would impose bounds on T,
// which only appears behind fn pointers and PhantomData.
impl<T: KvLeaf> Clone for Key<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: KvLeaf> Copy for Key<T> {}

impl<T: KvLeaf> std::fmt::Debug for Key<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Key").field("path", &self.path).finish()
    }
}

impl<T: KvLeaf> Key<T> {
    pub const fn new(path: &'static str, default: fn() -> T, meta: KeyMeta) -> Self {
        Self {
            path,
            default,
            meta,
            marker: PhantomData,
        }
    }

    /// The dotted KV path of this key.
    pub const fn path(&self) -> &'static str {
        self.path
    }

    /// The value this key yields while no entry is stored.
    pub fn default_value(&self) -> T {
        (self.default)()
    }

    pub const fn meta(&self) -> &KeyMeta {
        &self.meta
    }

    /// Reads the current value at the use site. Absent entry → default;
    /// `null` → `None` for `Option` keys; a stored value → decoded. A value
    /// that fails to decode falls back to the default (bad values are
    /// already scrubbed at load, this is a defensive last resort).
    pub fn get(&self, cx: &App) -> T {
        store::global(cx).get(self)
    }

    /// Writes the value (one observer notification, one debounced disk
    /// write). For `Option` keys, `None` is stored as an explicit `null` —
    /// distinct from [`Self::reset`].
    pub fn set(&self, value: T, cx: &mut App) {
        store::update(cx, |store| store.set(self, value));
    }

    /// Deletes the entry so the key falls back to its default. Works for
    /// every key, independent of what its default is.
    pub fn reset(&self, cx: &mut App) {
        store::update(cx, |store| store.reset(self));
    }
}

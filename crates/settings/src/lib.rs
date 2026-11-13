//! Application settings: a dot-path KV store with typed key handles.
//!
//! The model (ADR-0001): a setting is a KV entry addressed by a dotted path
//! (`telemetry.enabled`). Modules declare their keys as a struct tree with the
//! [`keys!`] macro — every level is a struct, every field is a [`Key<T>`]
//! handle — and register via `inventory`; this crate knows no concrete keys.
//! Storage is abstracted behind [`SettingsBackend`] (KV-shaped: bulk load +
//! incremental write), with a single `settings.json` file as the v1 backend.
//!
//! ```ignore
//! telemetry::settings().enabled.get(cx)          // read at the use site
//! telemetry::settings().dsn.set(None, cx)        // explicit None (stored as null)
//! settings::update(cx, |s| {                     // batch: one observer fire,
//!     s.set(&key, value);                        // one debounced disk write
//!     s.reset(&other_key);
//! });
//! ```
//!
//! Value semantics (ADR-0001): leaves are KV-basic types only (the
//! [`KvLeaf`] whitelist); `Option` keys are three-state — absent entry →
//! default, `null` → explicit `None`, value → `Some(v)`; `reset` is a
//! generic delete-to-default operation for every key. Unknown paths survive
//! load/save round-trips untouched. Bad stored values fall back to the
//! default and are recorded in [`SettingsStore::errors`].

pub mod backend;
pub mod key;
pub mod leaf;
pub mod registry;
pub mod schema;
mod store;
#[cfg(test)]
mod tests;

// The `keys!` expansion addresses this crate as `::settings`; make that
// resolve inside the crate itself too (tests declare keys here).
extern crate self as settings;

pub use backend::{BackendError, JsonFileBackend, MemBackend, SettingsBackend};
pub use key::{Key, KeyMeta, KvBase, KvShape};
pub use leaf::{Json, KvLeaf, KvValue, impl_kv_string_enum};
pub use registry::{RegisteredKey, registered_keys, validate_paths, validate_registry};
pub use schema::json_schema;
pub use store::{KeyError, SettingsStore, flush, global, init, init_with_backend, update};

/// The key-tree declaration macro. See `settings_macros` for the DSL.
pub use settings_macros::keys;

use paths::config_dir;
use std::path::PathBuf;

/// File the settings persist to: `<config_dir>/settings.json`.
pub fn settings_file() -> PathBuf {
    config_dir().join("settings.json")
}

/// Re-exports the macro layer's dependencies so `keys!` expansions can reach
/// them through one path without each module crate adding direct deps.
pub mod private {
    pub use inventory;
    pub use serde_json;
}

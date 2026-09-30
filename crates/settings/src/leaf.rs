//! Re-export of the [`KvLeaf`](settings_leaf::KvLeaf) whitelist from
//! [`settings_leaf`] — the gpui-free leaf layer that framework-agnostic
//! crates can also depend on directly. Kept as a module so the settings
//! crate's public API surface stays stable.

pub use settings_leaf::{Json, KvLeaf, KvValue, impl_kv_string_enum};

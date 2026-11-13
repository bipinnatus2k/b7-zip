//! The key registry: every `keys!` group contributes one
//! [`RegisteredKey`] per key via `inventory`; this crate collects them at
//! startup without knowing any module.

use crate::key::KvShape;
use crate::leaf::KvValue;

/// One registered setting key: everything the store and the (future) UI need
/// to know without the concrete `Key<T>` type. The `default` and `validate`
/// function pointers are typed on the declaring side by `keys!`.
pub struct RegisteredKey {
    /// Dotted KV path, e.g. `telemetry.enabled`.
    pub path: &'static str,
    pub kind: KvShape,
    /// The key's `///` doc comment.
    pub description: &'static str,
    /// Dotted group name (the first path segment).
    pub group: &'static str,
    /// Display label of the group.
    pub label: &'static str,
    /// Old paths this key answers to; migrated at load time.
    pub aliases: &'static [&'static str],
    /// Legal values for a string-backed enum key (dropdown rendering); empty
    /// for everything else.
    pub variants: &'static [&'static str],
    /// True for application-state keys (e.g. recents) that live in the file
    /// but are not user preferences — the settings panel skips them (see
    /// CONTEXT.md 设置 / 最近打开).
    pub state: bool,
    /// The default value, as JSON (schema export and documentation).
    pub default: fn() -> KvValue,
    /// Whether a stored JSON value is representable by the key's type; the
    /// store scrubs values that fail this at load time.
    pub validate: fn(&KvValue) -> bool,
}

pub mod private {
    pub use inventory;
    pub use serde_json;
}

inventory::collect!(RegisteredKey);

/// Every key registered by any linked `keys!` group. Note that a crate's
/// keys only join this registry while the crate is linked into the binary —
/// which is always true for crates the app actually uses.
pub fn registered_keys() -> impl Iterator<Item = &'static RegisteredKey> {
    inventory::iter::<RegisteredKey>.into_iter()
}

/// Startup invariant (ADR-0001): the registry must be unique and
/// prefix-free — no key path may equal another (duplicate declaration) or be
/// a dotted prefix of another (a path cannot be both a value and a subtree).
/// Violations panic at init; a dedicated test runs the same check.
pub fn validate_registry() -> Result<(), String> {
    let keys: Vec<&RegisteredKey> = registered_keys().collect();
    validate_paths(&keys)
}

pub fn validate_paths(keys: &[&RegisteredKey]) -> Result<(), String> {
    let mut sorted: Vec<&RegisteredKey> = keys.iter().copied().collect();
    sorted.sort_by_key(|key| key.path);
    for pair in sorted.windows(2) {
        let (first, second) = (pair[0].path, pair[1].path);
        if first == second {
            return Err(format!("duplicate settings key path `{first}`"));
        }
        // Sorting guarantees that a prefix conflict, if any, shows up between
        // adjacent entries: everything sorting between `a.b` and `a.b.c`
        // would itself start with `a.b.`.
        if second.as_bytes().get(first.len()) == Some(&b'.') && second.starts_with(first) {
            return Err(format!(
                "settings key `{first}` is a prefix of `{second}`: a path cannot be both a value and a subtree"
            ));
        }
    }
    Ok(())
}

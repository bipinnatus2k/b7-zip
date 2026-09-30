//! The KV leaf whitelist: value types that may back a settings key
//! (ADR-0001). Deliberately free of gpui/settings-store dependencies so
//! framework-agnostic crates (e.g. `workspace_core`) can implement
//! [`KvLeaf`] for their own value types without pulling in the UI stack.
//!
//! Settings are KV entries, so leaves must be KV-basic: scalars, `Option`s
//! of scalars (three-state), string lists, string-backed enums, and the
//! [`Json`] escape hatch that stores a complex value as a JSON string for
//! the application layer to decode. Arbitrary structs and maps are
//! deliberately not implementable: the trait is only implemented here, and
//! `keys!` rejects anything without an impl at compile time.

use serde::Serialize;
use serde_json::Value;

/// The KV value wire type. Restricted by the leaf impls to booleans,
/// numbers, strings, `null` and arrays of strings.
pub type KvValue = Value;

/// A value type that can round-trip through the KV store. Implemented only
/// for the whitelist below plus string-backed enums (via
/// [`impl_kv_string_enum!`]); do not add impls outside this module — a new
/// scalar kind belongs here, next to the others.
pub trait KvLeaf: Clone + Send + Sync + Serialize + 'static {
    fn to_kv(&self) -> KvValue;
    /// `None` marks a value the key's type cannot represent; the store
    /// demotes it to the default.
    fn from_kv(value: &KvValue) -> Option<Self>;
}

impl KvLeaf for bool {
    fn to_kv(&self) -> KvValue {
        Value::from(*self)
    }

    fn from_kv(value: &KvValue) -> Option<Self> {
        value.as_bool()
    }
}

impl KvLeaf for i64 {
    fn to_kv(&self) -> KvValue {
        Value::from(*self)
    }

    fn from_kv(value: &KvValue) -> Option<Self> {
        value.as_i64()
    }
}

impl KvLeaf for u64 {
    fn to_kv(&self) -> KvValue {
        Value::from(*self)
    }

    fn from_kv(value: &KvValue) -> Option<Self> {
        value.as_u64()
    }
}

impl KvLeaf for f64 {
    fn to_kv(&self) -> KvValue {
        // NaN/infinity have no JSON number; they degrade to null (→ default).
        serde_json::Number::from_f64(*self)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }

    fn from_kv(value: &KvValue) -> Option<Self> {
        value.as_f64()
    }
}

impl KvLeaf for f32 {
    fn to_kv(&self) -> KvValue {
        serde_json::Number::from_f64(f64::from(*self))
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }

    fn from_kv(value: &KvValue) -> Option<Self> {
        value.as_f64().map(|value| value as f32)
    }
}

impl KvLeaf for String {
    fn to_kv(&self) -> KvValue {
        Value::String(self.clone())
    }

    fn from_kv(value: &KvValue) -> Option<Self> {
        value.as_str().map(str::to_owned)
    }
}

impl KvLeaf for Vec<String> {
    fn to_kv(&self) -> KvValue {
        Value::Array(
            self.iter()
                .map(|entry| Value::String(entry.clone()))
                .collect(),
        )
    }

    fn from_kv(value: &KvValue) -> Option<Self> {
        let entries = value.as_array()?;
        let mut out = Vec::with_capacity(entries.len());
        for entry in entries {
            out.push(entry.as_str()?.to_owned());
        }
        Some(out)
    }
}

/// `Option<T>` is three-state (ADR-0001): no entry → the key's default,
/// `null` → explicit `None`, a value → `Some(v)`.
impl<T: KvLeaf> KvLeaf for Option<T> {
    fn to_kv(&self) -> KvValue {
        match self {
            Some(value) => value.to_kv(),
            None => Value::Null,
        }
    }

    fn from_kv(value: &KvValue) -> Option<Self> {
        match value {
            Value::Null => Some(None),
            stored => T::from_kv(stored).map(Some),
        }
    }
}

/// Escape hatch for complex values (e.g. `Vec<Enum>`): stored as a JSON
/// string in the KV map — the same trick Firefox prefs use — and decoded by
/// the application layer through the typed wrapper.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct Json<T>(pub T);

impl<T> KvLeaf for Json<T>
where
    T: serde::de::DeserializeOwned + Clone + Send + Sync + Serialize + 'static,
{
    fn to_kv(&self) -> KvValue {
        Value::String(serde_json::to_string(&self.0).unwrap_or_default())
    }

    fn from_kv(value: &KvValue) -> Option<Self> {
        let encoded = value.as_str()?;
        serde_json::from_str(encoded).ok().map(Json)
    }
}

pub mod private {
    pub use serde_json;
}

/// Implements [`KvLeaf`] for string-backed enums (the enum itself must
/// derive `Serialize`/`Deserialize` with a string representation). `keys!`
/// infers the `Str` kind for such types by name.
#[macro_export]
macro_rules! impl_kv_string_enum {
    ($($ty:ty),* $(,)?) => { $(
        impl $crate::KvLeaf for $ty {
            fn to_kv(&self) -> $crate::KvValue {
                ::settings_leaf::private::serde_json::to_value(self)
                    .unwrap_or($crate::KvValue::Null)
            }

            fn from_kv(value: &$crate::KvValue) -> Option<Self> {
                ::settings_leaf::private::serde_json::from_value(value.clone()).ok()
            }
        }
    )* };
}

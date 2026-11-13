//! Storage backends: the persistence seam behind the settings store.
//!
//! The trait is KV-shaped (ADR-0001) — bulk load, incremental write — so the
//! v1 JSON file can be swapped for a real KV store (SQLite table, registry)
//! without touching the store or any key declaration.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Mutex;

use crate::leaf::KvValue;

pub type DirtyBatch = BTreeMap<String, Option<KvValue>>;

#[derive(Debug)]
pub struct BackendError(pub String);

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for BackendError {}

pub trait SettingsBackend: Send + Sync + 'static {
    /// The full current KV map, paths flattened (`a.b` → value).
    fn load_all(&self) -> Result<BTreeMap<String, KvValue>, BackendError>;
    /// Applies an incremental batch; `None` deletes the path. Never loses
    /// paths absent from the batch.
    fn write(&self, dirty: &DirtyBatch) -> Result<(), BackendError>;
}

/// The v1 backend: one `settings.json`, nested JSON (isomorphic to the
/// dotted paths), rewritten atomically per batch. The in-memory copy of the
/// full map lives here so concurrent writers (debounce task + exit flush)
/// always serialize into the same state.
pub struct JsonFileBackend {
    path: PathBuf,
    state: Mutex<BTreeMap<String, KvValue>>,
}

impl JsonFileBackend {
    /// Loads and flattens the file. A missing file starts empty; a corrupt
    /// file logs an error and starts empty too (the next write replaces it —
    /// acceptable at this scale, and preferable to stranding the user with
    /// an unparseable store).
    pub fn new(path: PathBuf) -> Self {
        let state = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<KvValue>(&text) {
                Ok(nested) => {
                    let mut flat = BTreeMap::new();
                    flatten("", &nested, &mut flat);
                    flat
                }
                Err(error) => {
                    zlog::error!("settings file is corrupt, starting from defaults: {error}");
                    BTreeMap::new()
                }
            },
            Err(_) => BTreeMap::new(),
        };
        Self {
            path,
            state: Mutex::new(state),
        }
    }

    fn persist(&self, state: &BTreeMap<String, KvValue>) -> Result<(), BackendError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| BackendError(format!("create dirs: {error}")))?;
        }
        let nested = nest(state);
        let json = serde_json::to_string_pretty(&nested)
            .map_err(|error| BackendError(format!("serialize: {error}")))?;
        // Write-then-rename so a crash mid-write cannot truncate the file.
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|error| BackendError(format!("write: {error}")))?;
        std::fs::rename(&tmp, &self.path)
            .map_err(|error| BackendError(format!("rename: {error}")))?;
        Ok(())
    }
}

impl SettingsBackend for JsonFileBackend {
    fn load_all(&self) -> Result<BTreeMap<String, KvValue>, BackendError> {
        // J7: a poisoned lock still carries self-consistent data (the poison
        // only means some *other* thread panicked mid-update), so recover
        // instead of panicking the whole settings stack.
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(state.clone())
    }

    fn write(&self, dirty: &DirtyBatch) -> Result<(), BackendError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (path, value) in dirty {
            match value {
                Some(value) => {
                    state.insert(path.clone(), value.clone());
                }
                None => {
                    state.remove(path);
                }
            }
        }
        self.persist(&state)
    }
}

/// In-memory backend for tests and embeddings.
pub struct MemBackend(Mutex<BTreeMap<String, KvValue>>);

impl MemBackend {
    pub fn new(state: BTreeMap<String, KvValue>) -> Self {
        Self(Mutex::new(state))
    }
}

impl SettingsBackend for MemBackend {
    fn load_all(&self) -> Result<BTreeMap<String, KvValue>, BackendError> {
        Ok(self.0.lock().expect("mem backend").clone())
    }

    fn write(&self, dirty: &DirtyBatch) -> Result<(), BackendError> {
        let mut state = self.0.lock().expect("mem backend");
        for (path, value) in dirty {
            match value {
                Some(value) => {
                    state.insert(path.clone(), value.clone());
                }
                None => {
                    state.remove(path);
                }
            }
        }
        Ok(())
    }
}

/// Nested JSON → flat dotted map. (Empty objects vanish; they carry no
/// entry, and the rewrite of an all-empty file is an empty file.)
fn flatten(prefix: &str, value: &KvValue, out: &mut BTreeMap<String, KvValue>) {
    match value {
        KvValue::Object(map) => {
            for (segment, child) in map {
                let path = if prefix.is_empty() {
                    segment.clone()
                } else {
                    format!("{prefix}.{segment}")
                };
                flatten(&path, child, out);
            }
        }
        leaf => {
            out.insert(prefix.to_string(), leaf.clone());
        }
    }
}

/// Flat dotted map → nested JSON. Conflicts cannot arise: a loaded file
/// nests scalars and objects at disjoint nodes, registered paths are
/// prefix-free (enforced at startup), and `SettingsStore::set` prunes
/// unknown descendants of a leaf it overwrites. A pathological path that
/// would collide with a scalar (only possible mid-session if the invariant
/// above were violated) is skipped rather than persisted.
fn nest(flat: &BTreeMap<String, KvValue>) -> KvValue {
    let mut root = KvValue::Object(serde_json::Map::new());
    for (path, value) in flat {
        nest_one(&mut root, path, value);
    }
    root
}

fn nest_one(root: &mut KvValue, path: &str, value: &KvValue) {
    let Some(parent) = descend(root, path) else {
        return; // pathological scalar/subtree collision; see nest() docs
    };
    let Some(last) = path.rsplit('.').next() else {
        return;
    };
    parent.insert(last.to_string(), value.clone());
}

/// Walks (creating on the way) to the object map that holds `path`'s leaf.
fn descend<'a>(
    node: &'a mut KvValue,
    path: &str,
) -> Option<&'a mut serde_json::Map<String, KvValue>> {
    let mut segments = path.split('.');
    let _last = segments.next_back()?;
    let mut node = node;
    for segment in segments {
        node = node
            .as_object_mut()?
            .entry(segment.to_string())
            .or_insert_with(|| KvValue::Object(serde_json::Map::new()));
    }
    node.as_object_mut()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn flatten_nest_round_trips() {
        let nested = json!({
            "telemetry": { "enabled": true, "dsn": null },
            "workspace": { "focus": { "enabled": false } },
            "unknown": { "future": { "key": 42 } }
        });
        let mut flat = BTreeMap::new();
        flatten("", &nested, &mut flat);
        assert_eq!(flat.len(), 4);
        assert_eq!(flat["telemetry.enabled"], json!(true));
        assert_eq!(flat["telemetry.dsn"], json!(null));
        assert_eq!(flat["workspace.focus.enabled"], json!(false));
        assert_eq!(flat["unknown.future.key"], json!(42));
        assert_eq!(nest(&flat), nested);
    }

    #[test]
    fn file_backend_round_trips_and_preserves_unknown_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let backend = JsonFileBackend::new(path.clone());

        let mut dirty = DirtyBatch::new();
        dirty.insert("telemetry.enabled".into(), Some(json!(true)));
        dirty.insert("hand.added".into(), Some(json!("kept")));
        backend.write(&dirty).unwrap();

        let reloaded = JsonFileBackend::new(path.clone());
        let values = reloaded.load_all().unwrap();
        assert_eq!(values["telemetry.enabled"], json!(true));
        assert_eq!(values["hand.added"], json!("kept"));

        let mut dirty = DirtyBatch::new();
        dirty.insert("telemetry.enabled".into(), None);
        reloaded.write(&dirty).unwrap();

        let after_delete = JsonFileBackend::new(path).load_all().unwrap();
        assert!(!after_delete.contains_key("telemetry.enabled"));
        assert_eq!(after_delete["hand.added"], json!("kept"));
    }
}

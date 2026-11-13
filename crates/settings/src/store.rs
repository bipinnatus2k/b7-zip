//! The in-memory store global: the read/write path, load-time scrubbing,
//! alias migration, and the debounced write queue.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{App, Global};

use crate::backend::{DirtyBatch, JsonFileBackend, SettingsBackend};
use crate::key::Key;
use crate::leaf::{KvLeaf, KvValue};

use crate::settings_file;

/// A stored value that a key's type cannot represent, recorded at load time
/// so the future settings UI can surface it (`zlog` carries the same
/// message).
#[derive(Debug, Clone)]
pub struct KeyError {
    pub path: String,
    pub message: String,
}

/// The in-memory KV store, registered as a GPUI global. Reads never touch
/// the backend; writes mutate this map, queue the change, and fire global
/// observers once per `update` batch.
pub struct SettingsStore {
    values: BTreeMap<String, KvValue>,
    errors: Vec<KeyError>,
    staging: DirtyBatch,
    backend: Arc<dyn SettingsBackend>,
    write_tx: mpsc::UnboundedSender<DirtyBatch>,
}

impl Global for SettingsStore {}

/// Read-only access to the store.
pub fn global(cx: &App) -> &SettingsStore {
    cx.global::<SettingsStore>()
}

/// Mutates the store: one observer notification and one write-queue batch
/// for the whole closure, however many keys it touches.
pub fn update<R>(cx: &mut App, f: impl FnOnce(&mut SettingsStore) -> R) -> R {
    let store = cx.global_mut::<SettingsStore>();
    let result = f(store);
    store.dispatch_staging();
    result
}

/// Forces a synchronous reconciliation of the backend with the in-memory
/// state (exit hook). Merge-only batches cannot express deletions, so the
/// batch also explicitly deletes every path the backend holds that memory
/// does not — this covers pruned junk, migrated aliases and scrubbed values
/// even when the debounce task has not caught up yet.
pub fn flush(cx: &mut App) {
    let store = cx.global_mut::<SettingsStore>();
    store.staging.clear();
    let current = store.values.clone();
    let backend = store.backend.clone();
    // J7: an unreadable backend must be observable — the flush still treats
    // the disk as empty (memory wins) but records the failure.
    let on_disk = backend.load_all().unwrap_or_else(|error| {
        zlog::warn!("settings flush: backend unreadable, treating disk as empty: {error}");
        Default::default()
    });
    let mut batch: DirtyBatch = current
        .iter()
        .map(|(path, value)| (path.clone(), Some(value.clone())))
        .collect();
    for path in on_disk.keys() {
        if !current.contains_key(path) {
            batch.insert(path.clone(), None);
        }
    }
    if let Err(error) = backend.write(&batch) {
        zlog::error!("settings flush failed: {error}");
    }
}

/// Loads (or creates) the settings file and registers the global store.
/// Panics on a malformed key registry — a programming error the first test
/// run should catch, not a runtime condition.
pub fn init(cx: &mut App) {
    init_with_backend(Arc::new(JsonFileBackend::new(settings_file())), cx);
}

/// Installs the store over an explicit backend — the embedding/test flavor
/// of [`init`].
pub fn init_with_backend(backend: Arc<dyn SettingsBackend>, cx: &mut App) {
    if let Err(error) = crate::validate_registry() {
        panic!("settings key registry is invalid: {error}");
    }
    let mut values = backend.load_all().unwrap_or_else(|error| {
        zlog::error!("settings backend load failed, starting from defaults: {error}");
        BTreeMap::new()
    });
    let mut staging = DirtyBatch::new();
    for removed in migrate_aliases(&mut values) {
        staging.insert(removed, None);
    }
    let (errors, scrubbed) = scrub_known_keys(&mut values);
    for removed in scrubbed {
        staging.insert(removed, None);
    }
    let (write_tx, write_rx) = mpsc::unbounded();
    cx.set_global(SettingsStore {
        values,
        errors,
        staging,
        backend: backend.clone(),
        write_tx,
    });
    // Flush the load-time removals (aliases, scrubbed values) into the write
    // queue so the file heals without waiting for the first mutation.
    cx.global_mut::<SettingsStore>().dispatch_staging();
    spawn_writer(backend, write_rx, cx);
}

impl SettingsStore {
    /// Reads one key (ADR-0001 three-state semantics): absent entry → the
    /// key's default; `null` → explicit `None` for `Option` keys; a stored
    /// value → decoded. An undecodable value falls back to the default.
    pub fn get<T: KvLeaf>(&self, key: &Key<T>) -> T {
        match self.values.get(key.path()) {
            Some(value) => T::from_kv(value).unwrap_or_else(|| key.default_value()),
            None => key.default_value(),
        }
    }

    /// Writes one key. For `Option` keys, `None` is stored as an explicit
    /// `null` — distinct from deleting via [`Self::reset`]. Unknown entries
    /// nested under the leaf's path (hand-edit junk) are pruned so the file
    /// cannot grow unreachable subtrees under a scalar.
    pub fn set<T: KvLeaf>(&mut self, key: &Key<T>, value: T) {
        let path = key.path();
        let stored = value.to_kv();
        for removed in self.prune_descendants(path) {
            self.staging.insert(removed, None);
        }
        self.values.insert(path.to_string(), stored.clone());
        self.staging.insert(path.to_string(), Some(stored));
    }

    /// The raw stored value at a dotted path, `None` = absent (the
    /// registered key's default applies). Registry-generic reads for the
    /// data-driven settings panel.
    pub fn value_at(&self, path: &str) -> Option<KvValue> {
        self.values.get(path).cloned()
    }

    /// Writes by dotted path, validating against the registered key — the
    /// generic write side of [`Self::value_at`]. The value must decode as
    /// the key's type (the same check load-time scrubbing applies).
    pub fn set_at(&mut self, path: &str, value: KvValue) -> Result<(), String> {
        let Some(key) = crate::registered_keys().find(|key| key.path == path) else {
            return Err(format!("unknown settings path `{path}`"));
        };
        if !(key.validate)(&value) {
            return Err(format!(
                "`{path}` rejects {:?}: not representable as the key's type",
                value
            ));
        }
        for removed in self.prune_descendants(path) {
            self.staging.insert(removed, None);
        }
        self.values.insert(path.to_string(), value.clone());
        self.staging.insert(path.to_string(), Some(value));
        Ok(())
    }

    /// Deletes by dotted path so the key falls back to its default — the
    /// generic form of [`Self::reset`].
    pub fn reset_at(&mut self, path: &str) -> Result<(), String> {
        if !crate::registered_keys().any(|key| key.path == path) {
            return Err(format!("unknown settings path `{path}`"));
        }
        for removed in self.prune_descendants(path) {
            self.staging.insert(removed, None);
        }
        self.values.remove(path);
        self.staging.insert(path.to_string(), None);
        Ok(())
    }

    /// Deletes the entry so the key falls back to its default. Works for
    /// every key regardless of what its default is.
    pub fn reset<T: KvLeaf>(&mut self, key: &Key<T>) {
        let path = key.path();
        for removed in self.prune_descendants(path) {
            self.staging.insert(removed, None);
        }
        self.values.remove(path);
        self.staging.insert(path.to_string(), None);
    }

    /// Load-time errors (values demoted to defaults), for the future
    /// settings UI.
    pub fn errors(&self) -> &[KeyError] {
        &self.errors
    }

    fn prune_descendants(&mut self, path: &str) -> Vec<String> {
        let prefix = format!("{path}.");
        let mut removed = Vec::new();
        self.values.retain(|key, _| {
            if key.starts_with(&prefix) {
                removed.push(key.clone());
                false
            } else {
                true
            }
        });
        removed
    }

    fn dispatch_staging(&mut self) {
        if self.staging.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut self.staging);
        if self.write_tx.unbounded_send(batch).is_err() {
            zlog::warn!("settings writer is gone; changes were not queued to disk");
        }
    }
}

/// Moves `alias` entries to their new paths when the new path is unset.
/// The alias entry is consumed either way, so renames do not linger.
/// Returns the paths that were consumed (queued for deletion on disk).
fn migrate_aliases(values: &mut BTreeMap<String, KvValue>) -> Vec<String> {
    let mut removed = Vec::new();
    for key in crate::registered_keys() {
        for alias in key.aliases {
            if let Some(value) = values.remove(*alias) {
                zlog::info!("settings: migrated `{alias}` → `{}`", key.path);
                values.entry(key.path.to_string()).or_insert(value);
                removed.push(alias.to_string());
            }
        }
    }
    removed
}

/// Demotes stored values that a key's type cannot represent to the default
/// (by removing them) and records an error per key — one bad key never
/// touches its siblings (ADR-0001). Returns the errors plus the paths that
/// were removed (queued for deletion on disk so the file self-heals).
fn scrub_known_keys(values: &mut BTreeMap<String, KvValue>) -> (Vec<KeyError>, Vec<String>) {
    let mut errors = Vec::new();
    let mut removed = Vec::new();
    for key in crate::registered_keys() {
        let bad = values
            .get(key.path)
            .is_some_and(|value| !(key.validate)(value));
        if bad {
            zlog::warn!(
                "settings: `{}` holds an unusable value; using the default",
                key.path
            );
            errors.push(KeyError {
                path: key.path.to_string(),
                message: "stored value does not match the key's type; using the default".into(),
            });
            values.remove(key.path);
            removed.push(key.path.to_string());
        }
    }
    (errors, removed)
}

/// The write queue: coalesce batches, wait out a trailing debounce so bursts
/// of mutations produce one disk write, then apply. The backend merges each
/// batch into its own state, so this racing an exit flush is harmless.
fn spawn_writer(
    backend: Arc<dyn SettingsBackend>,
    mut rx: mpsc::UnboundedReceiver<DirtyBatch>,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        let debounce = Duration::from_millis(500);
        while let Some(first) = rx.next().await {
            let mut batch = first;
            while let Ok(more) = rx.try_recv() {
                batch.extend(more);
            }
            cx.background_executor().timer(debounce).await;
            while let Ok(more) = rx.try_recv() {
                batch.extend(more);
            }
            let backend = backend.clone();
            cx.background_executor()
                .spawn(async move {
                    if let Err(error) = backend.write(&batch) {
                        zlog::error!("settings write failed: {error}");
                    }
                })
                .await;
        }
    })
    .detach();
}

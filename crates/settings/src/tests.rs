//! Store, registry and backend behavior tests (ADR-0001 semantics).

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use serde_json::json;

use crate::backend::{MemBackend, SettingsBackend};
use crate::key::{Key, KeyMeta, KvBase, KvShape};
use crate::leaf::{Json, KvLeaf};
use crate::registry::{RegisteredKey, validate_paths};
use crate::{flush, init_with_backend, update};

fn meta(base: KvBase, nullable: bool) -> KeyMeta {
    KeyMeta {
        description: "test key",
        group: "test",
        label: "test",
        kind: KvShape { base, nullable },
        aliases: &[],
    }
}

fn bool_key(path: &'static str) -> Key<bool> {
    Key::new(path, || false, meta(KvBase::Bool, false))
}

fn opt_key(path: &'static str) -> Key<Option<String>> {
    Key::new(path, || None, meta(KvBase::Str, true))
}

fn registered(path: &'static str) -> RegisteredKey {
    RegisteredKey {
        path,
        kind: KvShape {
            base: KvBase::Str,
            nullable: false,
        },
        description: "",
        group: "test",
        label: "test",
        aliases: &[],
        variants: &[],
        state: false,
        default: || json!("x"),
        validate: |value| value.is_string(),
    }
}

#[test]
fn registry_rejects_duplicate_paths() {
    let owned = [registered("a.b"), registered("a.b")];
    let keys: Vec<&RegisteredKey> = owned.iter().collect();
    assert!(validate_paths(&keys).is_err());
}

#[test]
fn registry_rejects_prefix_conflicts() {
    let owned = [registered("a.b"), registered("a.b.c")];
    let keys: Vec<&RegisteredKey> = owned.iter().collect();
    assert!(validate_paths(&keys).is_err());
}

#[test]
fn registry_allows_sibling_paths() {
    let owned = [registered("a.b"), registered("a.b2"), registered("a.c")];
    let keys: Vec<&RegisteredKey> = owned.iter().collect();
    assert!(validate_paths(&keys).is_ok());
}

fn round_trip<T: KvLeaf + PartialEq + std::fmt::Debug>(value: T, encoded: serde_json::Value) {
    assert_eq!(T::to_kv(&value), encoded);
    assert_eq!(T::from_kv(&encoded), Some(value));
}

fn rejected<T: KvLeaf + PartialEq + std::fmt::Debug>(encoded: serde_json::Value) {
    assert_eq!(T::from_kv(&encoded), None);
}

#[test]
fn leaves_round_trip_through_kv() {
    round_trip(true, json!(true));
    round_trip(-5i64, json!(-5));
    round_trip(7u64, json!(7));
    round_trip(1.5f64, json!(1.5));
    round_trip("hi".to_string(), json!("hi"));
    round_trip(vec!["a".to_string(), "b".to_string()], json!(["a", "b"]));
    round_trip(Json(vec![3u32]), json!("[3]"));
    // Rejected shapes demote to the default.
    rejected::<bool>(json!("yes"));
    rejected::<String>(json!(3));
    rejected::<Vec<String>>(json!(["a", 1]));
}

// One keys! group so the registry-driven paths (aliases, scrubbing, schema)
// have production-shaped keys to run against.
mod fixtures {
    crate::keys! {
        /// 测试组
        pub group testgroup, label = "测试" {
            /// 标志位
            pub flag: bool = false,
            /// 改过名的键
            #[alias("testgroup.old_name")]
            pub renamed: i64 = 0,
            /// 可为空的字符串
            pub nick: Option<String> = None,
        }
    }
}

use fixtures::settings as test_settings;

/// Exposes the backend the store was built with, for state assertions.
struct BackendHolder(Arc<dyn SettingsBackend>);

impl gpui::Global for BackendHolder {}

fn init_test_store(cx: &mut gpui::App, state: BTreeMap<String, serde_json::Value>) {
    init_test_store_with_backend(cx, Arc::new(MemBackend::new(state)));
}

fn init_test_store_with_backend(cx: &mut gpui::App, backend: Arc<dyn SettingsBackend>) {
    init_with_backend(backend.clone(), cx);
    cx.set_global(BackendHolder(backend));
}

fn stored_state(cx: &gpui::App) -> BTreeMap<String, serde_json::Value> {
    cx.global::<BackendHolder>().0.load_all().unwrap()
}

#[gpui::test]
fn three_state_option_semantics(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| init_test_store(cx, BTreeMap::new()));

    // Absent → default (None here).
    cx.update(|cx| assert_eq!(opt_key("test.missing").get(cx), None));

    // Some → stored value.
    cx.update(|cx| opt_key("test.missing").set(Some("x".into()), cx));
    cx.update(|cx| assert_eq!(opt_key("test.missing").get(cx), Some("x".into())));

    // Explicit None → null, not deletion.
    cx.update(|cx| opt_key("test.missing").set(None, cx));
    cx.update(|cx| assert_eq!(opt_key("test.missing").get(cx), None));
    cx.update(flush);
    cx.update(|cx| assert_eq!(stored_state(cx)["test.missing"], json!(null)));

    // reset → default, for any default.
    cx.update(|cx| opt_key("test.missing").reset(cx));
    cx.update(|cx| assert_eq!(opt_key("test.missing").get(cx), None));

    // The point of three-state: a default of `Some` must survive reset.
    cx.update(|cx| {
        let opacity = Key::new("test.opacity", || Some(1.0), meta(KvBase::Float, true));
        assert_eq!(opacity.get(cx), Some(1.0));
        opacity.set(None, cx);
        assert_eq!(opacity.get(cx), None, "explicit None must disable");
        opacity.reset(cx);
        assert_eq!(opacity.get(cx), Some(1.0), "reset restores the default");
    });
}

#[gpui::test]
fn keys_declared_via_macro_are_live(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| init_test_store(cx, BTreeMap::new()));
    cx.update(|cx| {
        assert!(!test_settings().flag.get(cx));
        test_settings().flag.set(true, cx);
        assert!(test_settings().flag.get(cx));
        test_settings().flag.reset(cx);
        assert!(!test_settings().flag.get(cx));
        assert_eq!(test_settings().renamed.get(cx), 0);
    });
}

#[gpui::test]
fn aliases_migrate_at_load(cx: &mut gpui::TestAppContext) {
    let mut state = BTreeMap::new();
    state.insert("testgroup.old_name".to_string(), json!(42));
    cx.update(|cx| init_test_store(cx, state));
    cx.update(|cx| assert_eq!(test_settings().renamed.get(cx), 42));
}

#[gpui::test]
fn bad_values_demote_to_default_and_are_recorded(cx: &mut gpui::TestAppContext) {
    let mut state = BTreeMap::new();
    state.insert("testgroup.flag".to_string(), json!("not-a-bool"));
    state.insert("testgroup.nick".to_string(), json!(3));
    cx.update(|cx| init_test_store(cx, state));
    cx.update(|cx| {
        assert!(!test_settings().flag.get(cx), "bad bool falls back");
        assert_eq!(test_settings().nick.get(cx), None, "bad option falls back");
        let mut error_paths: Vec<_> = crate::global(cx)
            .errors()
            .iter()
            .map(|error| error.path.clone())
            .collect();
        error_paths.sort();
        assert_eq!(error_paths, vec!["testgroup.flag", "testgroup.nick"]);
    });
}

#[gpui::test]
fn unknown_paths_survive_and_flush_writes_them(cx: &mut gpui::TestAppContext) {
    let mut state = BTreeMap::new();
    state.insert("hand.added.future".to_string(), json!({"deep": 1}));
    cx.update(|cx| init_test_store(cx, state));
    cx.update(|cx| test_settings().flag.set(true, cx));
    cx.update(flush);
    cx.update(|cx| {
        let stored = stored_state(cx);
        assert_eq!(stored["testgroup.flag"], json!(true));
        assert_eq!(stored["hand.added.future"], json!({"deep": 1}));
    });
}

#[gpui::test]
fn set_prunes_unknown_descendants_of_a_leaf(cx: &mut gpui::TestAppContext) {
    let mut state = BTreeMap::new();
    state.insert("testgroup.flag.junk".to_string(), json!(1));
    cx.update(|cx| init_test_store(cx, state));
    cx.update(|cx| test_settings().flag.set(true, cx));
    cx.update(flush);
    cx.update(|cx| {
        let stored = stored_state(cx);
        assert!(!stored.contains_key("testgroup.flag.junk"));
        assert_eq!(stored["testgroup.flag"], json!(true));
    });
}

#[gpui::test]
fn update_batch_notifies_observers_once_per_update(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| init_test_store(cx, BTreeMap::new()));
    let fires = Rc::new(Cell::new(0usize));
    cx.update({
        let fires = fires.clone();
        |cx| {
            cx.observe_global::<crate::SettingsStore>(move |_| {
                fires.set(fires.get() + 1);
            })
            .detach();
        }
    });
    cx.update(|cx| {
        update(cx, |store| {
            store.set(&bool_key("test.a"), true);
            store.set(&bool_key("test.b"), true);
        });
    });
    cx.update(|cx| {
        update(cx, |store| {
            store.reset(&bool_key("test.a"));
        });
    });
    assert_eq!(fires.get(), 2, "one fire per update batch");
}

#[gpui::test]
fn flush_writes_nested_file_shape(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let backend: Arc<dyn SettingsBackend> = Arc::new(crate::JsonFileBackend::new(path.clone()));
    cx.update(|cx| init_test_store_with_backend(cx, backend));
    cx.update(|cx| test_settings().flag.set(true, cx));
    cx.update(flush);

    let text = std::fs::read_to_string(&path).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed["testgroup"]["flag"], json!(true));
}

#[test]
fn schema_contains_registered_keys() {
    let schema = crate::json_schema();
    let group = &schema["properties"]["testgroup"];
    assert_eq!(group["title"], "测试");
    assert_eq!(group["properties"]["flag"]["type"], "boolean");
    assert_eq!(group["properties"]["flag"]["default"], json!(false));
    assert_eq!(group["properties"]["renamed"]["type"], "integer");
    assert_eq!(
        group["properties"]["nick"]["type"],
        json!(["null", "string"])
    );
    assert_eq!(group["properties"]["nick"]["default"], json!(null));
}

#[gpui::test]
fn path_apis_round_trip(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| init_test_store(cx, BTreeMap::new()));
    cx.update(|cx| {
        assert!(
            crate::global(cx).value_at("testgroup.flag").is_none(),
            "absent → None"
        );
        update(cx, |store| {
            store.set_at("testgroup.flag", json!(true)).unwrap();
            assert_eq!(store.value_at("testgroup.flag"), Some(json!(true)));
        });
        // The typed read agrees with the raw path write.
        assert!(test_settings().flag.get(cx));
    });
    cx.update(|cx| {
        update(cx, |store| store.reset_at("testgroup.flag").unwrap());
        assert!(crate::global(cx).value_at("testgroup.flag").is_none());
        assert!(!test_settings().flag.get(cx), "reset → default");
    });
}

#[gpui::test]
fn path_apis_reject_unknown_paths_and_bad_values(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| init_test_store(cx, BTreeMap::new()));
    cx.update(|cx| {
        update(cx, |store| {
            assert!(store.set_at("nope.key", json!(1)).is_err());
            assert!(store.set_at("testgroup.flag", json!("yes")).is_err());
            assert!(store.reset_at("nope.key").is_err());
            // Rejections leave the state untouched.
            assert!(store.value_at("testgroup.flag").is_none());
        });
    });
}

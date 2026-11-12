//! The document's user-facing settings keys (ADR-0001, ADR-0005). Live in
//! this crate — not in `settings` — because the archive document owns the
//! values' meaning, the same rule the appearance keys follow.
//!
//! The user-facing key is the global default; the per-archive overrides live
//! in the `state` group (application state, hidden from the settings panel).
//! The preview no longer holds a key: it is a workspace dock panel whose
//! visibility the dock toggles (the old `preview.auto_show` strip gate
//! retired with the strip).

pub mod archives {
    use bit7z_rs::NameEncoding;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum NameEncodingChoice {
        #[default]
        Auto,
        System,
    }

    settings::impl_kv_string_enum!(NameEncodingChoice);

    impl NameEncodingChoice {
        pub fn to_name_encoding(self) -> NameEncoding {
            match self {
                Self::Auto => NameEncoding::Auto,
                Self::System => NameEncoding::Default,
            }
        }
    }

    settings::keys! {
        /// 压缩文件
        pub group archives, label = "压缩文件" {
            /// 打开归档时的文件名编码；auto = 自动检测。
            #[variants("auto", "system")]
            pub name_encoding: NameEncodingChoice = NameEncodingChoice::Auto,
        }
    }

    /// The policy for a document without a per-archive override. Tests
    /// without a settings store fall back to auto detection.
    pub fn current_policy(cx: &gpui::App) -> NameEncoding {
        if cx.try_global::<settings::SettingsStore>().is_none() {
            return NameEncoding::Auto;
        }
        settings().name_encoding.get(cx).to_name_encoding()
    }
}

pub mod archives_state {
    use bit7z_rs::{NameEncoding, NameFingerprint};
    use serde::{Deserialize, Serialize};
    use settings::Json;
    use std::path::Path;

    /// One explicit per-archive choice. `fingerprint` is the ZIP
    /// name-directory CRC32; a changed directory invalidates the entry.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct NameEncodingOverride {
        pub path: String,
        pub fingerprint: u32,
        pub encoding: NameEncoding,
        pub last_used_unix: i64,
    }

    settings::keys! {
        /// 压缩文件状态（应用状态，不进设置面板）
        pub group archives_state, label = "压缩文件状态", state {
            /// 用户显式选择的逐档编码覆盖（LRU 上限 64）。
            pub name_encoding_overrides: Json<Vec<NameEncodingOverride>> =
                Json(Vec::new()),
        }
    }

    pub(super) const MAX_OVERRIDES: usize = 64;

    fn normalize_path(path: &Path) -> String {
        path.to_string_lossy().to_lowercase()
    }

    fn now_unix() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0)
    }

    /// The explicit override for `path`, if the user made one before.
    pub fn override_for(path: &Path, cx: &gpui::App) -> Option<NameEncodingOverride> {
        if cx.try_global::<settings::SettingsStore>().is_none() {
            return None;
        }
        let key = normalize_path(path);
        settings()
            .name_encoding_overrides
            .get(cx)
            .0
            .into_iter()
            .find(|entry| entry.path == key)
    }

    /// Persists an explicit choice. `Auto` removes the override instead.
    pub fn remember(
        path: &Path,
        fingerprint: Option<NameFingerprint>,
        encoding: NameEncoding,
        cx: &mut gpui::App,
    ) {
        if cx.try_global::<settings::SettingsStore>().is_none() {
            return;
        }
        if matches!(encoding, NameEncoding::Auto) {
            forget(path, cx);
            return;
        }
        let Some(fingerprint) = fingerprint else {
            return;
        };
        let key = normalize_path(path);
        let now = now_unix();
        settings::update(cx, |store| {
            let mut overrides = store.get(&settings().name_encoding_overrides).0;
            upsert_override(&mut overrides, key, fingerprint.0, encoding, now);
            store.set(&settings().name_encoding_overrides, Json(overrides));
        });
    }

    pub(super) fn upsert_override(
        overrides: &mut Vec<NameEncodingOverride>,
        key: String,
        fingerprint: u32,
        encoding: NameEncoding,
        now: i64,
    ) {
        overrides.retain(|entry| entry.path != key);
        overrides.push(NameEncodingOverride {
            path: key,
            fingerprint,
            encoding,
            last_used_unix: now,
        });
        if overrides.len() > MAX_OVERRIDES {
            overrides.sort_by_key(|entry| entry.last_used_unix);
            let excess = overrides.len() - MAX_OVERRIDES;
            overrides.drain(..excess);
        }
    }

    /// Drops an override (explicit "auto" or a stale fingerprint).
    pub fn forget(path: &Path, cx: &mut gpui::App) {
        if cx.try_global::<settings::SettingsStore>().is_none() {
            return;
        }
        let key = normalize_path(path);
        settings::update(cx, |store| {
            let mut overrides = store.get(&settings().name_encoding_overrides).0;
            let before = overrides.len();
            overrides.retain(|entry| entry.path != key);
            if overrides.len() != before {
                store.set(&settings().name_encoding_overrides, Json(overrides));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::archives::NameEncodingChoice;
    use super::archives_state::*;
    use bit7z_rs::NameEncoding;

    #[test]
    fn choice_maps_to_the_two_global_policies() {
        assert_eq!(
            NameEncodingChoice::Auto.to_name_encoding(),
            NameEncoding::Auto
        );
        assert_eq!(
            NameEncodingChoice::System.to_name_encoding(),
            NameEncoding::Default
        );
    }

    #[test]
    fn overrides_are_deduped_and_capped() {
        let mut overrides = Vec::new();
        for index in 0..(MAX_OVERRIDES + 5) {
            upsert_override(
                &mut overrides,
                format!("c:/{index}.zip"),
                index as u32,
                NameEncoding::Default,
                index as i64,
            );
        }
        assert_eq!(overrides.len(), MAX_OVERRIDES);

        upsert_override(
            &mut overrides,
            "c:/0.zip".into(),
            0,
            NameEncoding::Default,
            999,
        );
        assert_eq!(overrides.len(), MAX_OVERRIDES);
        assert_eq!(overrides.last().unwrap().path, "c:/0.zip");
    }
}

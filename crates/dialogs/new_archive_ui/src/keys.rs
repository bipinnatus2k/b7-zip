//! The new-archive dialog's last-used keys (ADR-0003 决定 5, M3). The group
//! is application state — it lives in settings.json but never shows in the
//! settings panel (ADR-0001 `, state`). The password deliberately has no
//! key: last-used persistence never sees secrets (task's `CompressOptions`
//! carries no password field by construction).
//!
//! Format and level ride the `Json<T>` escape hatch: `task` owns the enums
//! and stays settings-free, so no `impl_kv_string_enum` can live there.

use settings::Json;
use task::{FormatSpec, LevelSpec};

settings::keys! {
    /// 新建压缩包
    pub group new_archive, label = "新建压缩包", state {
        /// 上次使用的压缩格式。
        pub format: Json<FormatSpec> = Json(FormatSpec::SevenZip),
        /// 上次使用的压缩等级。
        pub level: Json<LevelSpec> = Json(LevelSpec::Normal),
        /// 上次是否加密文件名。
        pub encrypt_headers: bool = false,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use settings::{Json, MemBackend, init_with_backend};
    use task::{FormatSpec, LevelSpec};

    use super::settings;

    #[gpui::test]
    fn last_used_keys_round_trip(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            init_with_backend(Arc::new(MemBackend::new(BTreeMap::new())), cx);

            // An absent entry falls back to the factory default.
            assert_eq!(settings().format.get(cx).0, FormatSpec::SevenZip);
            assert_eq!(settings().level.get(cx).0, LevelSpec::Normal);
            assert!(!settings().encrypt_headers.get(cx));

            // The write-back is what the next launch reads back.
            settings().format.set(Json(FormatSpec::Zip), cx);
            settings().level.set(Json(LevelSpec::Ultra), cx);
            settings().encrypt_headers.set(true, cx);
            assert_eq!(settings().format.get(cx).0, FormatSpec::Zip);
            assert_eq!(settings().level.get(cx).0, LevelSpec::Ultra);
            assert!(settings().encrypt_headers.get(cx));
        });
    }
}

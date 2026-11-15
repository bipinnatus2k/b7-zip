//! The extract dialog's last-used keys (ADR-0003 决定 5, M4). Application
//! state — never shown in the settings panel (ADR-0001 `, state`). The
//! overwrite policy and the advanced toggles persist; the destination is
//! per-archive (the shared contract's default target) and the scope is
//! fixed to the whole archive until the document layer brings selections.
//! No password key, ever.

use settings::Json;
use task::OverwriteSpec;

use crate::AdvancedOptions;

settings::keys! {
    /// 解压
    pub group extract, label = "解压", state {
        /// 上次使用的覆盖策略。
        pub overwrite: Json<OverwriteSpec> = Json(OverwriteSpec::Ask),
        /// 上次使用的高级选项。
        pub advanced: Json<AdvancedOptions> = Json(AdvancedOptions::default()),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use settings::{Json, MemBackend, init_with_backend};
    use task::OverwriteSpec;

    use super::settings;

    #[gpui::test]
    fn overwrite_policy_round_trips(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            init_with_backend(Arc::new(MemBackend::new(BTreeMap::new())), cx);

            assert_eq!(settings().overwrite.get(cx).0, OverwriteSpec::Ask);
            settings()
                .overwrite
                .set(Json(OverwriteSpec::AutoRename), cx);
            assert_eq!(settings().overwrite.get(cx).0, OverwriteSpec::AutoRename);
        });
    }

    #[gpui::test]
    fn advanced_options_round_trip(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            init_with_backend(Arc::new(MemBackend::new(BTreeMap::new())), cx);

            // Factory default: the first two toggles are on.
            let defaults = settings().advanced.get(cx).0;
            assert!(defaults.open_folder && defaults.flatten);
            assert!(!defaults.delete_source && !defaults.keep_broken && !defaults.background);

            settings().advanced.set(
                Json(super::super::AdvancedOptions {
                    open_folder: false,
                    flatten: false,
                    delete_source: false,
                    keep_broken: true,
                    background: false,
                }),
                cx,
            );
            let stored = settings().advanced.get(cx).0;
            assert!(!stored.open_folder && !stored.flatten && stored.keep_broken);
            assert!(!stored.delete_source && !stored.background);
        });
    }
}

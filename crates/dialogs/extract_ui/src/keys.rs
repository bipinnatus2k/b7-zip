//! The extract dialog's last-used keys (ADR-0003 决定 5, M4). Application
//! state — never shown in the settings panel (ADR-0001 `, state`). Only the
//! overwrite policy persists: the destination is per-archive (the archive's
//! own directory by default) and the scope is fixed to the whole archive
//! until the document layer brings selections. No password key, ever.

use settings::Json;
use task::OverwriteSpec;

settings::keys! {
    /// 解压
    pub group extract, label = "解压", state {
        /// 上次使用的覆盖策略。
        pub overwrite: Json<OverwriteSpec> = Json(OverwriteSpec::Ask),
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
}

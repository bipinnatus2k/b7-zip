//! Shell-owned settings keys (ADR-0001). The `general` group carries the
//! session-level windowing mode; the `recents` group is application state —
//! it lives in the settings file but is not a user-facing preference (see
//! CONTEXT.md 设置 / 最近打开: the future settings panel will not show it).

pub mod general {
    /// Session-level windowing mode (CONTEXT.md 窗口模式): where newly
    /// opened archives go. The binary snapshots it into
    /// [`crate::state::WindowingPolicy`] at startup; changing the setting
    /// mid-session takes effect on the next launch.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
    #[serde(rename_all = "snake_case")]
    pub enum WindowingMode {
        /// One window hosts any number of workspace tabs.
        #[default]
        SingleWindow,
        /// Every workspace opens in its own window.
        MultiWindow,
    }

    settings::impl_kv_string_enum!(WindowingMode);

    settings::keys! {
        /// 通用
        pub group general, label = "通用" {
            /// 新压缩文档的落点：主窗口 Tab 还是独立文档窗口（仅启动时读取）。
            #[variants("single_window", "multi_window")]
            pub windowing_mode: WindowingMode = WindowingMode::SingleWindow,
        }
    }
}

pub mod recents {
    use gpui::App;
    use settings::update;

    settings::keys! {
        /// 最近打开
        pub group recents, label = "最近打开", state {
            /// 最近打开的压缩文档路径，最新在前。
            pub archives: Vec<String> = Vec::new(),
        }
    }

    /// How many entries `archives` keeps.
    pub const MAX_RECENT_ARCHIVES: usize = 10;

    /// Moves `path` to the front of the recent list (deduped, capped).
    /// Returns true when the list changed.
    pub fn push(cx: &mut App, path: &str) -> bool {
        update(cx, |store| {
            let mut archives = store.get(&settings().archives);
            if archives.first().is_some_and(|first| first == path) {
                return false;
            }
            archives.retain(|entry| entry != path);
            archives.insert(0, path.to_string());
            archives.truncate(MAX_RECENT_ARCHIVES);
            store.set(&settings().archives, archives);
            true
        })
    }
}

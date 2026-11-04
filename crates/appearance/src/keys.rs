//! Appearance settings keys (ADR-0001): the theme pair and the mode
//! preference. Lives here rather than in `settings` because the appearance
//! crate owns the values' meaning and application.

/// How the application picks its light/dark mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppearanceMode {
    /// Follow the operating system's appearance.
    #[default]
    System,
    /// Always the light theme.
    Light,
    /// Always the dark theme.
    Dark,
}

settings::impl_kv_string_enum!(AppearanceMode);

settings::keys! {
    /// 外观
    pub group appearance, label = "外观" {
        /// 明暗模式：跟随系统、浅色或深色。
        #[variants("system", "light", "dark")]
        pub mode: AppearanceMode = AppearanceMode::System,
        /// 浅色模式使用的主题。
        pub light: String = String::from("Default Light"),
        /// 深色模式使用的主题。
        pub dark: String = String::from("Default Dark"),
    }
}

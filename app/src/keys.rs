//! App-owned settings keys (ADR-0001): telemetry and crash reporting. These
//! keys live here because the app binary owns the crash-reporting wiring;
//! the `telemetry` crate only sends events and stays settings-free.

use settings::keys;

settings::keys! {
    /// 遥测与崩溃上报
    pub group telemetry, label = "遥测" {
        /// 崩溃后下次启动上传 Sentry（默认关闭）。
        pub enabled: bool = false,
        /// Sentry DSN；留空视为禁用。
        pub dsn: Option<String> = None,
    }
}

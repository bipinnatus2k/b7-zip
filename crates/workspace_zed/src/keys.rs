//! The assembly layer's workspace settings keys (ADR-0001). Declared here —
//! not in `workspace_core` — because the `keys!` macro needs the settings
//! store; the leaf value types come from core, which only depends on the
//! gpui-free `settings_leaf` layer. [`SettingsBridge`](crate::SettingsBridge)
//! assembles these into core's neutral `PaneConfig`.

pub mod workspace {
    use settings::Json;
    use workspace_core::panel::DockPosition;
    use workspace_core::settings::{ActivateOnClose, BottomDockLayout, CloseWindowWhenNoItems};

    settings::keys! {
        /// 工作区与窗格
        pub group workspace, label = "工作区" {
            /// 预览 Tab
            pub preview_tabs {
                /// 启用预览 Tab（压缩包条目内容预览）。
                pub enabled: bool = true,
            }
            /// 单窗格 Tab 数上限；缺省/null = 不限。
            pub max_tabs: Option<u64> = None,
            /// 当前 Tab 关闭后激活哪个 Tab。
            pub activate_on_close: ActivateOnClose = ActivateOnClose::History,
            /// 最后一个 Tab 关闭时是否关闭窗口。
            pub close_window_when_no_items: CloseWindowWhenNoItems =
                CloseWindowWhenNoItems::PlatformDefault,
            /// 关闭 Tab 时是否自动保存文档。
            pub autosave_should_save_on_close: bool = false,
            /// 非激活窗格遮罩不透明度；null = 关闭遮罩。
            pub inactive_pane_overlay_opacity: Option<f32> = Some(1.0),
            /// 激活窗格描边宽度；null = 无描边。
            pub active_pane_border_size: Option<f32> = Some(0.0),
            /// 焦点跟随鼠标
            pub focus_follows_mouse {
                /// 鼠标悬停切换激活窗格。
                pub enabled: bool = false,
                /// 切换防抖毫秒数。
                pub debounce_ms: u64 = 75,
            },
            /// 拖动面板分隔时同模式面板一起缩放（JSON 编码叶子）。
            pub resize_all_panels_in_dock: Json<Vec<DockPosition>> =
                Json(vec![DockPosition::Left]),
            /// 底部 dock 布局。
            pub bottom_dock_layout: BottomDockLayout = BottomDockLayout::Contained,
            /// 放大 dock 与工作区边缘的内边距。
            pub zoomed_padding: bool = true,
        }
    }
}

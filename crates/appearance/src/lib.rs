//! Application appearance: the theme pair, the mode preference, and the
//! gpui-kit → ely projection.
//!
//! The feature mirrors gpui-kit's gallery: a registry-backed theme catalogue,
//! a light/dark theme per mode, and a persisted choice. It differs in where
//! the catalogue comes from — the gallery watches `./themes`, this app embeds
//! the same upstream sets (see the private `themes` module) — and in reaching
//! both component families: the chosen gpui-kit theme is projected onto ely's
//! palette so dialogs, forms and toasts follow the shell.
//!
//! # Interface
//!
//! - [`init`] once per process, after `settings::init` and both component
//!   libraries' `init`: registers the catalogue, wires the settings observer
//!   and the quick-mode actions, and applies the stored selection.
//! - [`observe_window`] per window: follows OS appearance changes while the
//!   mode preference is [`AppearanceMode::System`]. Detach or keep the
//!   returned [`Subscription`].
//! - [`light_theme_names`] / [`dark_theme_names`]: the theme picker's options.
//!
//! All state lives in the settings store (`appearance.mode`,
//! `appearance.light`, `appearance.dark`); every write — the settings panel,
//! the title-bar menu's [`UseLightMode`] family — goes through the store, and
//! the store observer applies the result. That keeps one code path for
//! applying and one source of truth for persistence.

mod keys;
mod palette;
mod themes;

use std::rc::Rc;

use app_action::{UseDarkMode, UseLightMode, UseSystemMode};
use gpui::{App, Global, SharedString, Subscription, Window, WindowAppearance};
use gpui_kit::component::{Theme as KitTheme, ThemeColor, ThemeConfig, ThemeMode};
use settings::SettingsStore;

pub use keys::AppearanceMode;

/// Settings paths the theme picker rows bind to; the settings panel uses them
/// to render registry dropdowns instead of free-text fields.
pub const LIGHT_THEME_KEY: &str = "appearance.light";
pub const DARK_THEME_KEY: &str = "appearance.dark";

/// Registers the embedded theme catalogue and applies the stored selection.
///
/// Call after `gpui_kit::init`, `ely_core::init` and `settings::init`.
pub fn init(cx: &mut App) {
    themes::register(cx);

    cx.observe_global::<SettingsStore>(|cx| apply_selection(cx, None))
        .detach();

    cx.on_action(|_: &UseSystemMode, cx| set_preference(AppearanceMode::System, cx));
    cx.on_action(|_: &UseLightMode, cx| set_preference(AppearanceMode::Light, cx));
    cx.on_action(|_: &UseDarkMode, cx| set_preference(AppearanceMode::Dark, cx));

    apply_selection(cx, None);
}

/// Follows OS appearance changes for one window while the preference is
/// [`AppearanceMode::System`]. The callback also fires on registration, so a
/// window that opens after the preference changed converges immediately.
pub fn observe_window(window: &mut Window) -> Subscription {
    window.observe_window_appearance(|window, cx| {
        if mode_preference(cx) == Some(AppearanceMode::System) {
            apply_selection(cx, Some(window.appearance()));
        }
    })
}

/// Registered light themes in picker order (defaults first, then by name).
pub fn light_theme_names(cx: &App) -> Vec<SharedString> {
    themes::names(cx, ThemeMode::Light)
}

/// Registered dark themes in picker order.
pub fn dark_theme_names(cx: &App) -> Vec<SharedString> {
    themes::names(cx, ThemeMode::Dark)
}

/// The stored mode preference; [`AppearanceMode::System`] while the settings
/// store is absent (tests that never call `settings::init`).
pub fn mode(cx: &App) -> AppearanceMode {
    mode_preference(cx).unwrap_or_default()
}

/// The stored mode preference, or `None` while the settings store is absent
/// (tests that never call `settings::init`).
fn mode_preference(cx: &App) -> Option<AppearanceMode> {
    cx.try_global::<SettingsStore>()
        .map(|_| keys::settings().mode.get(cx))
}

fn set_preference(mode: AppearanceMode, cx: &mut App) {
    keys::settings().mode.set(mode, cx);
}

/// What the last application installed, so unrelated settings writes and
/// repeated appearance callbacks do not re-run the theme (and its fades).
#[derive(Clone, PartialEq, Eq)]
struct AppliedSelection {
    mode: ThemeMode,
    light: SharedString,
    dark: SharedString,
}

struct Applied(AppliedSelection);

impl Global for Applied {}

fn apply_selection(cx: &mut App, appearance: Option<WindowAppearance>) {
    if cx.try_global::<SettingsStore>().is_none() {
        return;
    }

    let settings = keys::settings();
    let mode = resolve_mode(
        settings.mode.get(cx),
        appearance.unwrap_or_else(|| cx.window_appearance()),
    );
    let light = resolve_config(cx, &settings.light.get(cx), ThemeMode::Light);
    let dark = resolve_config(cx, &settings.dark.get(cx), ThemeMode::Dark);

    let selection = AppliedSelection {
        mode,
        light: light.name.clone(),
        dark: dark.name.clone(),
    };
    if cx
        .try_global::<Applied>()
        .is_some_and(|applied| applied.0 == selection)
    {
        return;
    }

    apply(cx, mode, light, dark);
    cx.set_global(Applied(selection));
}

fn resolve_mode(preference: AppearanceMode, appearance: WindowAppearance) -> ThemeMode {
    match preference {
        AppearanceMode::System => ThemeMode::from(appearance),
        AppearanceMode::Light => ThemeMode::Light,
        AppearanceMode::Dark => ThemeMode::Dark,
    }
}

/// A stored theme name, or the registry default when the name is unknown or
/// names the other mode (hand-edited settings files).
fn resolve_config(cx: &App, name: &str, mode: ThemeMode) -> Rc<ThemeConfig> {
    match themes::config(cx, name) {
        Some(config) if config.mode == mode => config,
        Some(_) => {
            log::warn!("appearance: `{name}` is not a {mode:?} theme; using the default");
            themes::default_config(cx, mode)
        }
        None => {
            log::warn!("appearance: unknown theme `{name}`; using the default");
            themes::default_config(cx, mode)
        }
    }
}

fn apply(cx: &mut App, mode: ThemeMode, light: Rc<ThemeConfig>, dark: Rc<ThemeConfig>) {
    let current = if mode.is_dark() {
        dark.clone()
    } else {
        light.clone()
    };
    KitTheme::update(cx, |theme| {
        // Both slots so a later mode switch loads the chosen theme without
        // another settings read; `apply_config` installs the current one and
        // switches the mode in the same transaction.
        theme.light_theme = light;
        theme.dark_theme = dark;
        theme.apply_config(&current);
    });
    sync_ely(cx);
}

/// Projects the active gpui-kit light/dark themes onto ely's palette.
///
/// gpui-kit is the single source of truth: the shell, tables and settings UI
/// are all its components, while ely owns the dialogs and forms. The
/// projection is one-way by design — writing both globals back and forth
/// would make the last writer win on every refresh.
fn sync_ely(cx: &mut App) {
    let (light, dark, mode) = {
        let theme = KitTheme::global(cx);
        (
            theme.light_theme.clone(),
            theme.dark_theme.clone(),
            theme.mode,
        )
    };

    let light = palette::from_kit(
        &resolved_colors(&light),
        ely_core::theme::Palette::light(false),
    );
    let dark = palette::from_kit(
        &resolved_colors(&dark),
        ely_core::theme::Palette::dark(false),
    );

    // Install the non-current slot first so only the visible mode fades.
    ely_core::theme::Theme::set_palette(ely_core::theme::Mode::Light, Some(light), cx);
    ely_core::theme::Theme::set_palette(ely_core::theme::Mode::Dark, Some(dark), cx);
    ely_core::theme::Theme::set_mode_now(
        match mode {
            ThemeMode::Light => ely_core::theme::Mode::Light,
            ThemeMode::Dark => ely_core::theme::Mode::Dark,
        },
        cx,
    );
}

/// The concrete colors a theme config resolves to: gpui-kit's defaults for
/// the config's mode, with the file's overrides applied.
fn resolved_colors(config: &Rc<ThemeConfig>) -> ThemeColor {
    let mut theme = if config.mode.is_dark() {
        KitTheme::from(ThemeColor::dark().as_ref())
    } else {
        KitTheme::from(ThemeColor::light().as_ref())
    };
    theme.apply_config(config);
    theme.colors
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, WindowAppearance};
    use gpui_kit::component::{ActiveTheme as _, ThemeMode};

    use super::{AppearanceMode, resolve_mode};

    #[test]
    fn system_preference_follows_the_appearance() {
        assert_eq!(
            resolve_mode(AppearanceMode::System, WindowAppearance::Dark),
            ThemeMode::Dark
        );
        assert_eq!(
            resolve_mode(AppearanceMode::System, WindowAppearance::VibrantDark),
            ThemeMode::Dark
        );
        assert_eq!(
            resolve_mode(AppearanceMode::System, WindowAppearance::Light),
            ThemeMode::Light
        );
    }

    #[test]
    fn explicit_preferences_ignore_the_appearance() {
        assert_eq!(
            resolve_mode(AppearanceMode::Light, WindowAppearance::Dark),
            ThemeMode::Light
        );
        assert_eq!(
            resolve_mode(AppearanceMode::Dark, WindowAppearance::Light),
            ThemeMode::Dark
        );
    }

    /// The settings store is the only write path: changing the keys must move
    /// the gpui-kit theme and the ely projection together.
    #[gpui::test]
    async fn stored_selection_drives_both_component_libraries(cx: &mut TestAppContext) {
        cx.update(|cx| {
            settings::init_with_backend(
                std::sync::Arc::new(settings::MemBackend::new(Default::default())),
                cx,
            );
            gpui_kit::init(cx);
            ely_core::init_for_tests(cx);
            super::init(cx);
        });

        cx.update(|cx| {
            settings::update(cx, |store| {
                store
                    .set_at("appearance.light", serde_json::json!("Ayu Light"))
                    .unwrap();
                store
                    .set_at("appearance.dark", serde_json::json!("Ayu Dark"))
                    .unwrap();
                store
                    .set_at("appearance.mode", serde_json::json!("dark"))
                    .unwrap();
            });
        });
        cx.run_until_parked();

        cx.read(|cx| {
            let kit = cx.theme();
            assert_eq!(kit.theme_name().to_string(), "Ayu Dark");
            assert!(kit.is_dark());

            let ely = ely_core::theme::ActiveTheme::theme(cx);
            assert_eq!(ely.mode(), ely_core::theme::Mode::Dark);
            // The projection is the same resolved colors the kit paints.
            assert_eq!(ely.colors.bg, kit.background);
            assert_eq!(ely.colors.surface, kit.group_box);
            assert_eq!(ely.colors.accent, kit.primary);

            // Picker options are split by the theme's own mode.
            let light = super::light_theme_names(cx);
            assert!(light.iter().any(|name| name.to_string() == "Ayu Light"));
            assert!(light.iter().all(|name| name.to_string() != "Ayu Dark"));
            assert!(!super::dark_theme_names(cx).is_empty());
        });

        // Flipping the mode keeps the stored pair: the light slot now shows.
        cx.update(|cx| {
            settings::update(cx, |store| {
                store
                    .set_at("appearance.mode", serde_json::json!("light"))
                    .unwrap();
            });
        });
        cx.run_until_parked();

        cx.read(|cx| {
            let kit = cx.theme();
            assert_eq!(kit.theme_name().to_string(), "Ayu Light");
            assert!(!kit.is_dark());

            let ely = ely_core::theme::ActiveTheme::theme(cx);
            assert_eq!(ely.mode(), ely_core::theme::Mode::Light);
            assert_eq!(ely.colors.bg, kit.background);
        });

        // The title-bar quick toggle is an action: it writes the same key.
        cx.update(|cx| cx.dispatch_action(&app_action::UseDarkMode));
        cx.run_until_parked();
        cx.read(|cx| {
            assert_eq!(cx.theme().theme_name().to_string(), "Ayu Dark");
            assert_eq!(super::mode(cx), AppearanceMode::Dark);
        });
    }
}

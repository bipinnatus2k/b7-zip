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
//! - [`begin_preview`] / [`preview_theme`] / [`cancel_preview`] /
//!   [`commit_preview`]: the live preview a theme palette drives. Preview
//!   applications read settings but never write them; only the commit does.
//!
//! All state lives in the settings store (`appearance.mode`,
//! `appearance.light`, `appearance.dark`); every write — the settings panel,
//! the title-bar menu's [`UseLightMode`] family, the palette's commit — goes
//! through the store, and the store observer applies the result. That keeps
//! one code path for applying and one source of truth for persistence.

mod keys;
mod palette;
mod themes;

use std::rc::Rc;

use app_action::{UseDarkMode, UseLightMode, UseSystemMode};
use gpui::{App, Global, SharedString, Subscription, Window, WindowAppearance};
use gpui_kit::component::{Theme as KitTheme, ThemeColor, ThemeConfig, ThemeMode};
use settings::{KvValue, SettingsStore};

pub use keys::AppearanceMode;

/// Settings paths the theme picker rows bind to; the settings panel uses them
/// to render registry dropdowns instead of free-text fields.
pub const LIGHT_THEME_KEY: &str = "appearance.light";
pub const DARK_THEME_KEY: &str = "appearance.dark";

/// The mode key, written on commit when the picked theme's mode differs from
/// what the preference currently resolves to.
const MODE_KEY: &str = "appearance.mode";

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

/// Starts a live preview session. The palette calls this as it opens; until
/// the session ends, the settings observer leaves the screen alone and
/// [`preview_theme`] is the only thing that moves the theme.
pub fn begin_preview(cx: &mut App) {
    cx.set_global(Previewing(true));
}

/// Applies `name` to both component families without persisting anything.
/// Outside a preview session this is a no-op, so a stray palette callback
/// cannot change the committed theme.
pub fn preview_theme(cx: &mut App, name: &str) {
    if !previewing(cx) {
        return;
    }
    let Some(config) = themes::config(cx, name) else {
        return;
    };
    let mode = config.mode;
    let (mut light, mut dark) = configured_pair(cx);
    if mode.is_dark() {
        dark = config;
    } else {
        light = config;
    }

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

/// Ends the session and restores the stored selection — the palette's
/// cancel/Escape path. A no-op when the session already ended (the dialog's
/// close callback fires again after a commit).
pub fn cancel_preview(cx: &mut App) {
    if !take_previewing(cx) {
        return;
    }
    apply_selection(cx, None);
}

/// Ends the session and persists `name`: its mode's slot, plus the mode
/// preference when the picked theme's mode is not what the preference
/// currently resolves to. The screen already shows the previewed theme, so
/// the store observer usually finds nothing left to apply.
pub fn commit_preview(cx: &mut App, name: &str) {
    if !take_previewing(cx) {
        return;
    }

    let Some(config) = themes::config(cx, name) else {
        apply_selection(cx, None);
        return;
    };
    if cx.try_global::<SettingsStore>().is_none() {
        return;
    }

    let slot = if config.mode.is_dark() {
        DARK_THEME_KEY
    } else {
        LIGHT_THEME_KEY
    };
    let switch_mode =
        resolve_mode(keys::settings().mode.get(cx), cx.window_appearance()) != config.mode;

    settings::update(cx, |store| {
        if let Err(error) = store.set_at(slot, KvValue::String(name.to_string())) {
            log::warn!("appearance: cannot persist theme: {error}");
        }
        if switch_mode {
            let mode = if config.mode.is_dark() {
                "dark"
            } else {
                "light"
            };
            if let Err(error) = store.set_at(MODE_KEY, KvValue::String(mode.to_string())) {
                log::warn!("appearance: cannot persist mode: {error}");
            }
        }
    });
}

/// The committed light/dark pair: the settings selection, or the globals when
/// no store is installed (tests).
fn configured_pair(cx: &App) -> (Rc<ThemeConfig>, Rc<ThemeConfig>) {
    match cx.try_global::<SettingsStore>() {
        Some(_) => {
            let settings = keys::settings();
            (
                resolve_config(cx, &settings.light.get(cx), ThemeMode::Light),
                resolve_config(cx, &settings.dark.get(cx), ThemeMode::Dark),
            )
        }
        None => {
            let theme = KitTheme::global(cx);
            (theme.light_theme.clone(), theme.dark_theme.clone())
        }
    }
}

/// Whether a preview session is open. The settings observer checks this so a
/// write made elsewhere during a preview does not fight the highlighted theme.
struct Previewing(bool);

impl Global for Previewing {}

fn previewing(cx: &App) -> bool {
    cx.try_global::<Previewing>().is_some_and(|state| state.0)
}

fn take_previewing(cx: &mut App) -> bool {
    let was_previewing = previewing(cx);
    if was_previewing {
        cx.set_global(Previewing(false));
    }
    was_previewing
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
    // A preview owns the screen until it ends; see `begin_preview`.
    if previewing(cx) {
        return;
    }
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

    /// Boots the two component libraries and the appearance layer over an
    /// empty in-memory settings store.
    fn boot(cx: &mut TestAppContext) {
        cx.update(|cx| {
            settings::init_with_backend(
                std::sync::Arc::new(settings::MemBackend::new(Default::default())),
                cx,
            );
            gpui_kit::init(cx);
            ely_core::init_for_tests(cx);
            super::init(cx);
        });
    }

    /// Stores a committed light/dark pair and a mode preference, then lets the
    /// store observer settle.
    fn store_theme_pair(cx: &mut TestAppContext, mode: &str) {
        cx.update(|cx| {
            settings::update(cx, |store| {
                store
                    .set_at("appearance.light", serde_json::json!("Ayu Light"))
                    .unwrap();
                store
                    .set_at("appearance.dark", serde_json::json!("Ayu Dark"))
                    .unwrap();
                store
                    .set_at("appearance.mode", serde_json::json!(mode))
                    .unwrap();
            });
        });
        cx.run_until_parked();
    }

    /// The settings store is the only write path: changing the keys must move
    /// the gpui-kit theme and the ely projection together.
    #[gpui::test]
    async fn stored_selection_drives_both_component_libraries(cx: &mut TestAppContext) {
        boot(cx);
        store_theme_pair(cx, "dark");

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

    /// While the palette is open the highlight owns the screen; closing it
    /// without a commit puts the stored selection back and persists nothing.
    #[gpui::test]
    async fn preview_follows_the_highlight_and_cancel_restores(cx: &mut TestAppContext) {
        boot(cx);
        store_theme_pair(cx, "light");

        // A preview outside a session is inert.
        cx.update(|cx| super::preview_theme(cx, "Gruvbox Dark"));
        cx.run_until_parked();
        cx.read(|cx| assert_eq!(cx.theme().theme_name().to_string(), "Ayu Light"));

        cx.update(|cx| {
            super::begin_preview(cx);
            super::preview_theme(cx, "Gruvbox Dark");
        });
        cx.run_until_parked();

        cx.read(|cx| {
            let kit = cx.theme();
            assert_eq!(kit.theme_name().to_string(), "Gruvbox Dark");
            assert!(kit.is_dark());
            let ely = ely_core::theme::ActiveTheme::theme(cx);
            assert_eq!(ely.mode(), ely_core::theme::Mode::Dark);
            assert_eq!(ely.colors.bg, kit.background);
            // The preview never touched the store.
            assert_eq!(
                settings::global(cx).value_at("appearance.dark"),
                Some(serde_json::json!("Ayu Dark"))
            );
        });

        cx.update(super::cancel_preview);
        cx.run_until_parked();

        cx.read(|cx| {
            let kit = cx.theme();
            assert_eq!(kit.theme_name().to_string(), "Ayu Light");
            assert!(!kit.is_dark());
            assert_eq!(
                ely_core::theme::ActiveTheme::theme(cx).mode(),
                ely_core::theme::Mode::Light
            );
        });
    }

    /// Confirming the palette persists the highlighted theme and keeps it on
    /// screen; the dialog's later close callback must not revert it.
    #[gpui::test]
    async fn commit_persists_the_previewed_theme(cx: &mut TestAppContext) {
        boot(cx);
        store_theme_pair(cx, "light");

        cx.update(|cx| {
            super::begin_preview(cx);
            super::preview_theme(cx, "Gruvbox Dark");
            super::commit_preview(cx, "Gruvbox Dark");
        });
        cx.run_until_parked();

        cx.read(|cx| {
            assert_eq!(
                settings::global(cx).value_at("appearance.dark"),
                Some(serde_json::json!("Gruvbox Dark"))
            );
            // The picked theme is dark, so the light preference had to move.
            assert_eq!(
                settings::global(cx).value_at("appearance.mode"),
                Some(serde_json::json!("dark"))
            );
            let kit = cx.theme();
            assert_eq!(kit.theme_name().to_string(), "Gruvbox Dark");
            assert!(kit.is_dark());
        });

        cx.update(super::cancel_preview);
        cx.run_until_parked();
        cx.read(|cx| assert_eq!(cx.theme().theme_name().to_string(), "Gruvbox Dark"));
    }

    /// Picking a theme whose mode the preference already resolves to keeps
    /// that preference (system-following survives), only the slot is written.
    #[gpui::test]
    async fn committing_a_matching_theme_keeps_the_mode_preference(cx: &mut TestAppContext) {
        boot(cx);
        cx.update(|cx| cx.set_window_appearance(Some(WindowAppearance::Light)));

        cx.update(|cx| {
            super::begin_preview(cx);
            super::preview_theme(cx, "Ayu Light");
            super::commit_preview(cx, "Ayu Light");
        });
        cx.run_until_parked();

        cx.read(|cx| {
            assert_eq!(
                settings::global(cx).value_at("appearance.light"),
                Some(serde_json::json!("Ayu Light"))
            );
            assert_eq!(settings::global(cx).value_at("appearance.mode"), None);
            assert_eq!(super::mode(cx), AppearanceMode::System);
            assert_eq!(cx.theme().theme_name().to_string(), "Ayu Light");
        });
    }
}

//! The embedded theme catalogue.
//!
//! The theme files are vendored from gpui-kit's `themes/` directory
//! (Apache-2.0, longbridge/gpui-kit) so a packaged build has the same theme
//! list the upstream gallery shows without shipping loose JSON next to the
//! binary. `themes/README.md` records provenance; keep the names here in sync
//! with the files.
//!
//! gpui-kit's `ThemeRegistry` starts with only `Default Light` / `Default
//! Dark` (a JSON twin of its `ThemeColor` defaults), so these sets extend
//! rather than replace the built-ins.

use std::rc::Rc;

use gpui::{App, SharedString};
use gpui_kit::component::{ThemeConfig, ThemeMode, ThemeRegistry};

/// One JSON `ThemeSet` per upstream file, embedded at compile time.
const EMBEDDED_THEME_SETS: &[&str] = &[
    include_str!("../themes/adventure.json"),
    include_str!("../themes/alduin.json"),
    include_str!("../themes/asciinema.json"),
    include_str!("../themes/aurora.json"),
    include_str!("../themes/ayu.json"),
    include_str!("../themes/catppuccin.json"),
    include_str!("../themes/everforest.json"),
    include_str!("../themes/fahrenheit.json"),
    include_str!("../themes/flexoki.json"),
    include_str!("../themes/gruvbox.json"),
    include_str!("../themes/harper.json"),
    include_str!("../themes/hybrid.json"),
    include_str!("../themes/jellybeans.json"),
    include_str!("../themes/kibble.json"),
    include_str!("../themes/macos-classic.json"),
    include_str!("../themes/mellifluous.json"),
    include_str!("../themes/molokai.json"),
    include_str!("../themes/solarized.json"),
    include_str!("../themes/spaceduck.json"),
    include_str!("../themes/tokyonight.json"),
    include_str!("../themes/twilight.json"),
];

/// Adds the embedded theme sets to the process-wide registry. Idempotent:
/// `load_themes_from_str` keeps the first registration of a name.
pub(crate) fn register(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    for content in EMBEDDED_THEME_SETS {
        if let Err(error) = registry.load_themes_from_str(content) {
            log::error!("appearance: embedded theme set failed to parse: {error}");
        }
    }
}

/// A registered theme by name, whichever mode it belongs to.
pub(crate) fn config(cx: &App, name: &str) -> Option<Rc<ThemeConfig>> {
    ThemeRegistry::global(cx)
        .themes()
        .get(&SharedString::from(name))
        .cloned()
}

/// The registry's built-in fallback for `mode` (`Default Light` / `Default
/// Dark`), used when the stored name is unknown or names the wrong mode.
pub(crate) fn default_config(cx: &App, mode: ThemeMode) -> Rc<ThemeConfig> {
    let registry = ThemeRegistry::global(cx);
    match mode {
        ThemeMode::Light => registry.default_light_theme().clone(),
        ThemeMode::Dark => registry.default_dark_theme().clone(),
    }
}

/// Every registered theme of `mode`, sorted the way the registry sorts them
/// (defaults first, then by name) — the option list for a theme picker.
pub fn names(cx: &App, mode: ThemeMode) -> Vec<SharedString> {
    ThemeRegistry::global(cx)
        .sorted_themes()
        .into_iter()
        .filter(|theme| theme.mode == mode)
        .map(|theme| theme.name.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::ThemeSet;

    use super::EMBEDDED_THEME_SETS;

    /// Every vendored file parses as a non-empty `ThemeSet`; between them
    /// the catalogue covers both modes, so neither picker can come up empty.
    #[test]
    fn embedded_sets_parse_and_cover_both_modes() {
        let mut light = 0;
        let mut dark = 0;
        for content in EMBEDDED_THEME_SETS {
            let set: ThemeSet = serde_json::from_str(content)
                .unwrap_or_else(|error| panic!("embedded theme set failed to parse: {error}"));
            assert!(!set.themes.is_empty(), "theme set `{}` is empty", set.name);
            for theme in &set.themes {
                assert!(
                    !theme.name.is_empty(),
                    "theme in `{}` has no name",
                    set.name
                );
                if theme.mode.is_dark() {
                    dark += 1;
                } else {
                    light += 1;
                }
            }
        }
        assert!(light > 0, "no light theme is embedded");
        assert!(dark > 0, "no dark theme is embedded");
    }
}

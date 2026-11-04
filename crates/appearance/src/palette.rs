//! gpui-kit → ely palette projection.
//!
//! The two component families each own a theme global and neither knows the
//! other exists; this module is the one-way bridge: gpui-kit is the source of
//! truth (it owns the shell, tables and settings UI), and ely receives the
//! mapped palette so both families change together. The mapping starts from
//! ely's native palette for the same mode, so tokens gpui-kit cannot express
//! (`ansi`, `syntax`, `paper`/`ink`, `chart[4..]`) keep ely's defaults.
//!
//! The semantics follow the field documentation of both sides; the reverse
//! direction is deliberately not implemented (see
//! `docs/research/2026-11-04-ely-gpui-kit-theme-bridge.md` §4–§5).

use ely_core::theme::{Mix as _, Palette};
use gpui_kit::component::ThemeColor;

/// Projects `kit` onto `base` (ely's palette for the same mode). Pure value
/// mapping: no globals, no windows.
pub(crate) fn from_kit(kit: &ThemeColor, mut base: Palette) -> Palette {
    base.bg = kit.background;
    // gpui-kit has no card token; `group_box` is its one raised surface.
    base.surface = kit.group_box;
    base.sunken = kit.muted;
    base.overlay = kit.popover;
    // gpui's `accent` is the hover wash on menu/list items, not a brand hue.
    base.hover = kit.accent;
    base.active = kit.list_active;
    base.border = kit.border;
    // Input outlines read stronger than hairlines.
    base.border_strong = kit.input;
    base.fg = kit.foreground;
    base.fg_muted = kit.muted_foreground;
    base.fg_subtle = kit.muted_foreground.mix(&kit.background, 0.15);
    base.fg_disabled = kit.muted_foreground.mix(&kit.background, 0.35);
    base.accent = kit.primary;
    base.accent_hover = kit.primary_hover;
    base.on_accent = kit.primary_foreground;
    base.on_media = kit.primary_foreground;
    base.focus = kit.ring;
    base.link = kit.link;
    base.selection = kit.selection;
    base.success = kit.success;
    base.warning = kit.warning;
    base.danger = kit.danger;
    base.info = kit.info;
    // gpui-kit has no soft-background tokens; derive them against its ground.
    base.success_subtle = kit.success.mix(&kit.background, 0.88);
    base.warning_subtle = kit.warning.mix(&kit.background, 0.88);
    base.danger_subtle = kit.danger.mix(&kit.background, 0.88);
    base.info_subtle = kit.info.mix(&kit.background, 0.88);
    // gpui's `overlay` is the dialog scrim.
    base.backdrop = kit.overlay;
    base.media_backdrop = kit.overlay;
    base.shimmer = kit.skeleton;
    base.glass = kit.popover;
    base.shadow = kit.foreground;
    base.tooltip_bg = kit.popover;
    base.tooltip_fg = kit.popover_foreground;
    base.chart[0] = kit.chart_1;
    base.chart[1] = kit.chart_2;
    base.chart[2] = kit.chart_3;
    base.chart[3] = kit.chart_4;
    base
}

#[cfg(test)]
mod tests {
    use ely_core::theme::{Mix as _, Palette};
    use gpui_kit::component::ThemeColor;

    use super::from_kit;

    #[test]
    fn maps_the_shared_semantic_colors() {
        let kit = *ThemeColor::light();
        let mapped = from_kit(&kit, Palette::light(false));

        assert_eq!(mapped.bg, kit.background);
        assert_eq!(mapped.surface, kit.group_box);
        assert_eq!(mapped.sunken, kit.muted);
        assert_eq!(mapped.overlay, kit.popover);
        assert_eq!(mapped.hover, kit.accent);
        assert_eq!(mapped.active, kit.list_active);
        assert_eq!(mapped.border, kit.border);
        assert_eq!(mapped.border_strong, kit.input);
        assert_eq!(mapped.fg, kit.foreground);
        assert_eq!(mapped.fg_muted, kit.muted_foreground);
        assert_eq!(mapped.accent, kit.primary);
        assert_eq!(mapped.accent_hover, kit.primary_hover);
        assert_eq!(mapped.on_accent, kit.primary_foreground);
        assert_eq!(mapped.focus, kit.ring);
        assert_eq!(mapped.selection, kit.selection);
        assert_eq!(mapped.success, kit.success);
        assert_eq!(mapped.warning, kit.warning);
        assert_eq!(mapped.danger, kit.danger);
        assert_eq!(mapped.info, kit.info);
        assert_eq!(mapped.backdrop, kit.overlay);
        assert_eq!(mapped.shimmer, kit.skeleton);
        assert_eq!(mapped.tooltip_fg, kit.popover_foreground);
        assert_eq!(
            mapped.chart[..4],
            [kit.chart_1, kit.chart_2, kit.chart_3, kit.chart_4]
        );
    }

    #[test]
    fn derives_the_colors_gpui_kit_lacks() {
        let kit = *ThemeColor::dark();
        let mapped = from_kit(&kit, Palette::dark(false));

        assert_eq!(
            mapped.fg_subtle,
            kit.muted_foreground.mix(&kit.background, 0.15)
        );
        assert_eq!(
            mapped.fg_disabled,
            kit.muted_foreground.mix(&kit.background, 0.35)
        );
        assert_eq!(
            mapped.success_subtle,
            kit.success.mix(&kit.background, 0.88)
        );
        assert_eq!(
            mapped.warning_subtle,
            kit.warning.mix(&kit.background, 0.88)
        );
        assert_eq!(mapped.danger_subtle, kit.danger.mix(&kit.background, 0.88));
        assert_eq!(mapped.info_subtle, kit.info.mix(&kit.background, 0.88));
    }

    #[test]
    fn keeps_the_ely_only_tokens() {
        let kit = *ThemeColor::dark();
        let base = Palette::dark(false);
        let mapped = from_kit(&kit, base.clone());

        assert_eq!(mapped.paper, base.paper);
        assert_eq!(mapped.ink, base.ink);
        assert_eq!(mapped.ansi, base.ansi);
        assert_eq!(mapped.syntax, base.syntax);
        assert_eq!(mapped.chart[4..], base.chart[4..]);
    }
}

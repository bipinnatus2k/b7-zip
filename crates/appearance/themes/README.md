# Embedded theme sets

Vendored verbatim from [gpui-kit](https://github.com/longbridge/gpui-kit)
`themes/` at commit `b90316b4e6abf1504169e4ae2d21a5906fe65107` (2026-11-03).

- Upstream licence: Apache-2.0. Each file keeps its own `name`, `author`,
  `url` and `_ref` metadata; individual palettes may originate from the
  terminal/editor theme project named in those fields.
- Why embed: the upstream gallery watches `./themes` next to the binary; a
  packaged desktop build cannot rely on that directory, so the same catalogue
  is compiled in via `include_str!` in `src/themes.rs`.
- The theme schema is gpui-kit's `ThemeSet`/`ThemeConfig` (`theme.schema.rs`).
  Do not hand-edit the palettes here — re-copy from upstream when upgrading,
  and keep the `EMBEDDED_THEME_SETS` list in `src/themes.rs` in sync with the
  files below.

Files: adventure, alduin, asciinema, aurora, ayu, catppuccin, everforest,
fahrenheit, flexoki, gruvbox, harper, hybrid, jellybeans, kibble,
macos-classic, mellifluous, molokai, solarized, spaceduck, tokyonight,
twilight.

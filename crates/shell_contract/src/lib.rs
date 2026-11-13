//! The single behavior contract shared by both Windows shell menu
//! implementations (ADR-0008): which files count as archives, what folder an
//! extraction lands in, and the menu labels. Pure functions and constants —
//! no COM, no windows API, no gpui — so both menus can only call, never
//! reimplement, and the unit tests here cover both surfaces at once.

use std::path::Path;

/// The Win10/Win11 menu labels (D13 中文 + 入口 `…`). Shared so both menus
/// spell them the same way (ADR-0008 决定 1); COM layers render them verbatim.
pub const MENU_OPEN: &str = "打开压缩包";
pub const MENU_EXTRACT: &str = "解压文件…";
pub const MENU_EXTRACT_HERE: &str = "解压到当前文件夹";
pub const MENU_TEST: &str = "测试压缩包";
pub const MENU_ADD: &str = "添加到压缩包…";

/// Composite archive suffixes whose stem must strip more than one segment
/// (`a.tar.gz` extracts into `a\`, not `a.tar\`).
pub const COMPOSITE_SUFFIXES: &[&str] = &[
    ".tar.gz", ".tar.bz2", ".tar.xz", ".tgz", ".tbz2", ".tbz", ".txz",
];

/// Well-known single-file archive extensions, lowercase, without the dot.
/// The union of the two historical lists (ADR-0008 决定 1): everything either
/// menu used to accept, plus `zst` from the newer list.
pub const ARCHIVE_EXTENSIONS: &[&str] = &[
    "7z", "zip", "rar", "tar", "gz", "tgz", "bz2", "tbz2", "tbz", "xz", "txz", "zst", "wim",
    "iso", "cab", "arj", "lzh", "lha", "dmg", "vhd", "vhdx", "001", "z", "lzma",
];

/// Whether `path` names an archive this app's shell menu acts on.
pub fn is_archive_path(path: &str) -> bool {
    let name = file_name(path);
    if COMPOSITE_SUFFIXES
        .iter()
        .any(|suffix| name.ends_with(suffix))
    {
        return true;
    }
    let ext = name.rsplit('.').next().unwrap_or("");
    ARCHIVE_EXTENSIONS.contains(&ext)
}

/// Whether any entry of the selection is an archive (the menu's trigger).
pub fn selection_has_archive(files: &[String]) -> bool {
    files.iter().any(|f| is_archive_path(f))
}

/// The extraction target directory for one archive path: the archive's
/// parent + its name with the archive suffix stripped (`a.tar.gz` →
/// `...\a`). Without a parent, falls back to the bare stripped name.
pub fn extract_target_dir(archive_path: &str) -> String {
    let dir = parent_of(archive_path);
    let stripped = strip_archive_suffix(&file_name(archive_path));
    if dir.is_empty() {
        stripped
    } else {
        format!("{dir}\\{stripped}")
    }
}

/// The archive-relative name with its suffix (composite or single) gone.
pub fn strip_archive_suffix(name: &str) -> String {
    let lower = name.to_lowercase();
    for suffix in COMPOSITE_SUFFIXES {
        if lower.ends_with(suffix) {
            return name[..name.len() - suffix.len()].to_string();
        }
    }
    // A single extension: strip one dot segment, unless the name *is* the
    // extension (dotfiles like `.7z` have no stem).
    match name.rfind('.') {
        Some(index) if index > 0 => name[..index].to_string(),
        _ => name.to_string(),
    }
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
        .to_string()
}

fn parent_of(path: &str) -> String {
    Path::new(path)
        .parent()
        .and_then(|p| p.to_str())
        .unwrap_or("")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_all_extension_union() {
        for ext in ["7z", "zip", "rar", "zst", "arj", "dmg", "001", "vhd", "lzma", "iso"] {
            assert!(
                is_archive_path(&format!("C:\\a\\pkg.{ext}")),
                "expected {ext} to count as an archive"
            );
        }
        // Composite suffixes are archives regardless of their final segment.
        assert!(is_archive_path("C:\\a\\pkg.tar.gz"));
        assert!(is_archive_path("C:\\a\\pkg.tgz"));
        // Unknown extensions are not.
        assert!(!is_archive_path("C:\\a\\pkg.txt"));
        assert!(!is_archive_path("C:\\a\\pkg.exe"));
    }

    #[test]
    fn tar_gz_strips_the_whole_composite_suffix() {
        assert_eq!(strip_archive_suffix("pkg.tar.gz"), "pkg");
        assert_eq!(strip_archive_suffix("pkg.tar.bz2"), "pkg");
        assert_eq!(strip_archive_suffix("pkg.tgz"), "pkg");
        assert_eq!(strip_archive_suffix("pkg.tbz2"), "pkg");
        assert_eq!(strip_archive_suffix("pkg.txz"), "pkg");
        assert_eq!(strip_archive_suffix("pkg.tbz"), "pkg");
        assert_eq!(strip_archive_suffix("pkg.tar.xz"), "pkg");
        // Case-insensitive match, original-case output.
        assert_eq!(strip_archive_suffix("PKG.TAR.GZ"), "PKG");
    }

    #[test]
    fn target_dir_derivation_is_shared() {
        assert_eq!(extract_target_dir("C:\\a\\pkg.tar.gz"), "C:\\a\\pkg");
        assert_eq!(extract_target_dir("C:\\a\\pkg.7z"), "C:\\a\\pkg");
        assert_eq!(extract_target_dir("pkg.7z"), "pkg");
    }

    #[test]
    fn menu_labels_follow_the_copy_rules() {
        // Entry actions that open a dialog must end in "…" (D13); immediate
        // actions stay bare.
        assert!(MENU_EXTRACT.ends_with('…'));
        assert!(MENU_ADD.ends_with('…'));
        assert!(!MENU_EXTRACT_HERE.ends_with('…'));
        assert!(!MENU_OPEN.ends_with('…'));
    }
}

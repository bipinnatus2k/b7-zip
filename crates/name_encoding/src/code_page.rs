//! The shared Windows code-page catalog and the WHATWG → code-page map.
//!
//! `encoding_rs` names the detector's encodings; 7-Zip's `cp` property wants
//! Windows code-page numbers. This module owns the bridge between the two
//! and the (static) list the manual selector renders.

use serde::{Deserialize, Serialize};

use crate::ChoiceTarget;

/// A Windows code page understood by 7-Zip's `cp` format property.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CodePage(pub u32);

impl CodePage {
    pub const UTF_8: Self = Self(65001);
    pub const GBK: Self = Self(936);
    pub const BIG5: Self = Self(950);
    pub const SHIFT_JIS: Self = Self(932);
    pub const EUC_KR: Self = Self(949);
    pub const WINDOWS_1252: Self = Self(1252);

    /// Any value that fits Windows' code-page range (0 = ACP, 1 = OEM).
    pub fn new(value: u32) -> Option<Self> {
        (value <= u16::MAX as u32).then_some(Self(value))
    }

    pub fn value(self) -> u32 {
        self.0
    }
}

/// A broad family used to group the selector list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodingGroup {
    Unicode,
    Chinese,
    Japanese,
    Korean,
    Western,
    CentralEuropean,
    Cyrillic,
    Greek,
    Turkish,
    Hebrew,
    Arabic,
    Baltic,
    Vietnamese,
    Thai,
    Dos,
    Iso,
    Macintosh,
}

/// One manual choice in the encoding selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodingChoice {
    pub target: ChoiceTarget,
    pub label: &'static str,
    pub group: EncodingGroup,
    /// Static popularity prior for ordering (higher comes first). This is
    /// not detection confidence.
    pub weight: u16,
}

macro_rules! choice {
    ($cp:expr, $label:expr, $group:ident, $weight:expr) => {
        EncodingChoice {
            target: ChoiceTarget::CodePage(CodePage($cp)),
            label: $label,
            group: EncodingGroup::$group,
            weight: $weight,
        }
    };
}

/// The full selector catalog. `encoding_rs` covers the detector's WHATWG
/// set; the DOS/Mac/ISO entries are manual-only (7-Zip/Windows still decode
/// them through `cp`).
pub static CHOICES: &[EncodingChoice] = &[
    choice!(65001, "UTF-8", Unicode, 100),
    choice!(936, "GBK (CP936)", Chinese, 95),
    choice!(950, "Big5", Chinese, 85),
    choice!(932, "Shift-JIS", Japanese, 85),
    choice!(949, "EUC-KR", Korean, 80),
    choice!(1252, "Windows-1252", Western, 70),
    choice!(437, "CP437 (DOS)", Dos, 60),
    choice!(54936, "GB18030", Chinese, 60),
    choice!(850, "CP850 (DOS Latin-1)", Dos, 55),
    choice!(1251, "Windows-1251", Cyrillic, 50),
    choice!(51932, "EUC-JP", Japanese, 40),
    choice!(28591, "ISO-8859-1", Iso, 35),
    choice!(1250, "Windows-1250", CentralEuropean, 30),
    choice!(866, "CP866 (DOS Cyrillic)", Dos, 25),
    choice!(20866, "KOI8-R", Cyrillic, 20),
    choice!(874, "Windows-874", Thai, 20),
    choice!(1253, "Windows-1253", Greek, 20),
    choice!(1254, "Windows-1254", Turkish, 20),
    choice!(50220, "ISO-2022-JP", Japanese, 20),
    choice!(852, "CP852 (DOS Latin-2)", Dos, 20),
    choice!(1255, "Windows-1255", Hebrew, 15),
    choice!(1256, "Windows-1256", Arabic, 15),
    choice!(10000, "Mac Roman", Macintosh, 15),
    choice!(1257, "Windows-1257", Baltic, 10),
    choice!(1258, "Windows-1258", Vietnamese, 10),
    choice!(10007, "Mac Cyrillic", Macintosh, 10),
    choice!(1361, "Johab", Korean, 10),
    choice!(855, "CP855 (DOS Cyrillic)", Dos, 10),
    choice!(857, "CP857 (DOS Turkish)", Dos, 10),
    choice!(858, "CP858 (DOS Latin-1 + €)", Dos, 10),
    choice!(21866, "KOI8-U", Cyrillic, 10),
    choice!(28595, "ISO-8859-5", Iso, 10),
    choice!(28597, "ISO-8859-7", Iso, 10),
    choice!(28599, "ISO-8859-9", Iso, 10),
    choice!(28605, "ISO-8859-15", Iso, 10),
    choice!(1200, "UTF-16 LE", Unicode, 10),
    choice!(860, "CP860 (DOS Portuguese)", Dos, 5),
    choice!(861, "CP861 (DOS Icelandic)", Dos, 5),
    choice!(862, "CP862 (DOS Hebrew)", Dos, 5),
    choice!(863, "CP863 (DOS French Canadian)", Dos, 5),
    choice!(864, "CP864 (DOS Arabic)", Dos, 5),
    choice!(865, "CP865 (DOS Nordic)", Dos, 5),
    choice!(869, "CP869 (DOS Greek)", Dos, 5),
    choice!(775, "CP775 (DOS Baltic)", Dos, 5),
    choice!(1201, "UTF-16 BE", Unicode, 5),
    choice!(28592, "ISO-8859-2", Iso, 5),
    choice!(28593, "ISO-8859-3", Iso, 5),
    choice!(28594, "ISO-8859-4", Iso, 5),
    choice!(28596, "ISO-8859-6", Iso, 5),
    choice!(28598, "ISO-8859-8", Iso, 5),
    choice!(38598, "ISO-8859-8-I", Iso, 5),
    choice!(28600, "ISO-8859-10", Iso, 5),
    choice!(28601, "ISO-8859-11", Iso, 5),
    choice!(28603, "ISO-8859-13", Iso, 5),
    choice!(28604, "ISO-8859-14", Iso, 5),
    choice!(28606, "ISO-8859-16", Iso, 5),
    choice!(10004, "Mac Arabic", Macintosh, 5),
    choice!(10005, "Mac Hebrew", Macintosh, 5),
    choice!(10006, "Mac Greek", Macintosh, 5),
    choice!(10029, "Mac Central European", Macintosh, 5),
    choice!(10079, "Mac Icelandic", Macintosh, 5),
    choice!(10081, "Mac Turkish", Macintosh, 5),
    choice!(10082, "Mac Croatian", Macintosh, 5),
];

/// The shared manual-choice catalog, ordered by the static prior.
pub fn choices() -> &'static [EncodingChoice] {
    CHOICES
}

/// Maps a detector guess to the Windows code page 7-Zip accepts.
pub fn code_page_for_encoding(encoding: &'static encoding_rs::Encoding) -> Option<CodePage> {
    Some(CodePage(match encoding.name() {
        "UTF-8" => 65001,
        "UTF-16LE" => 1200,
        "UTF-16BE" => 1201,
        "GBK" => 936,
        "gb18030" => 54936,
        "Big5" => 950,
        "Shift_JIS" => 932,
        "EUC-JP" => 51932,
        "ISO-2022-JP" => 50220,
        "EUC-KR" => 949,
        "windows-874" => 874,
        "windows-1250" => 1250,
        "windows-1251" => 1251,
        "windows-1252" => 1252,
        "windows-1253" => 1253,
        "windows-1254" => 1254,
        "windows-1255" => 1255,
        "windows-1256" => 1256,
        "windows-1257" => 1257,
        "windows-1258" => 1258,
        "IBM866" => 866,
        "KOI8-R" => 20866,
        "KOI8-U" => 21866,
        "macintosh" => 10000,
        "x-mac-cyrillic" => 10007,
        "ISO-8859-2" => 28592,
        "ISO-8859-3" => 28593,
        "ISO-8859-4" => 28594,
        "ISO-8859-5" => 28595,
        "ISO-8859-6" => 28596,
        "ISO-8859-7" => 28597,
        "ISO-8859-8" => 28598,
        "ISO-8859-8-I" => 38598,
        "ISO-8859-10" => 28600,
        "ISO-8859-13" => 28603,
        "ISO-8859-14" => 28604,
        "ISO-8859-15" => 28605,
        "ISO-8859-16" => 28606,
        // REPLACEMENT and x-user-defined have no Windows code page.
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn catalog_has_unique_code_pages_and_nonzero_weights() {
        let mut seen = HashSet::new();
        for choice in choices() {
            let ChoiceTarget::CodePage(cp) = choice.target;
            assert!(seen.insert(cp.value()), "duplicate code page {cp:?}");
            assert!(choice.weight > 0, "{} has no weight", choice.label);
        }
    }

    #[test]
    fn detector_mappings_are_in_the_manual_catalog() {
        let known: HashSet<u32> = choices()
            .iter()
            .map(|choice| match choice.target {
                ChoiceTarget::CodePage(cp) => cp.value(),
            })
            .collect();
        let encodings = [
            encoding_rs::UTF_8,
            encoding_rs::UTF_16LE,
            encoding_rs::UTF_16BE,
            encoding_rs::GBK,
            encoding_rs::GB18030,
            encoding_rs::BIG5,
            encoding_rs::SHIFT_JIS,
            encoding_rs::EUC_JP,
            encoding_rs::ISO_2022_JP,
            encoding_rs::EUC_KR,
            encoding_rs::WINDOWS_874,
            encoding_rs::WINDOWS_1250,
            encoding_rs::WINDOWS_1251,
            encoding_rs::WINDOWS_1252,
            encoding_rs::WINDOWS_1253,
            encoding_rs::WINDOWS_1254,
            encoding_rs::WINDOWS_1255,
            encoding_rs::WINDOWS_1256,
            encoding_rs::WINDOWS_1257,
            encoding_rs::WINDOWS_1258,
            encoding_rs::IBM866,
            encoding_rs::KOI8_R,
            encoding_rs::KOI8_U,
            encoding_rs::MACINTOSH,
            encoding_rs::X_MAC_CYRILLIC,
        ];
        for encoding in encodings {
            let cp = code_page_for_encoding(encoding)
                .unwrap_or_else(|| panic!("{} has no code page", encoding.name()));
            assert!(known.contains(&cp.value()), "{} missing from catalog", cp.value());
        }
    }
}

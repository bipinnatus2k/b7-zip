//! Filename encoding detection and the shared Windows code-page catalog.
//!
//! This crate is the single place that knows how to read an archive's raw
//! filename directory, run a legacy-encoding detector over it, map the
//! result to a Windows code page accepted by 7-Zip's `cp` property, and
//! fingerprint the directory for persisted user choices.
//!
//! The public surface is deliberately small: [`inspect`] for the engine and
//! [`choices`] for the manual selector. Format-specific readers live behind
//! the [`NameFormat`] adapter trait; adding a format does not change the
//! engine interface or duplicate the detection logic.

mod code_page;
mod detect;
mod tar;
mod zip;

pub use code_page::{
    choices, code_page_for_encoding, CodePage, EncodingChoice, EncodingGroup,
};

use serde::{Deserialize, Serialize};
use std::path::Path;

/// How entry names should be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum NameEncoding {
    /// Detect from the archive's raw names, then resolve to `Default` or
    /// `CodePage`.
    #[default]
    Auto,
    /// Leave decoding to 7-Zip's own rules (ZIP: `CP_OEMCP`; TAR: UTF-8).
    Default,
    /// Force a Windows code page through 7-Zip's `cp` format property.
    CodePage { code_page: CodePage },
}

impl NameEncoding {
    pub fn code_page(code_page: CodePage) -> Self {
        Self::CodePage { code_page }
    }

    pub fn code_page_value(self) -> Option<CodePage> {
        match self {
            Self::CodePage { code_page } => Some(code_page),
            _ => None,
        }
    }
}

/// What a format can do with a detected or selected decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecodingStrategy {
    /// The format accepts 7-Zip's `cp` property (ZIP in v1; TAR later).
    CodePage,
    /// The format defines its own names (7z/RAR); nothing to select.
    FormatDefined,
    /// The host rewrites entry paths from raw names (future formats).
    /// Extraction uses the existing rename callback, so no new FFI is
    /// needed when this lands.
    HostDecoder,
}

/// The target of a manual encoding choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChoiceTarget {
    CodePage(CodePage),
    // Future: Custom(DecoderId)
}

/// A detection result: which choice the detector proposes and whether it
/// was confident.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detection {
    pub target: ChoiceTarget,
    pub confident: bool,
}

/// One stable fingerprint of an archive's filename directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NameFingerprint(pub u32);

/// One raw entry name read from a format directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawName {
    /// Directory order index (the same order 7-Zip lists entries).
    pub index: u32,
    /// Raw bytes exactly as stored in the archive.
    pub bytes: Vec<u8>,
    /// The format itself declares the encoding (UTF-8 flag, Info-ZIP
    /// Unicode Path extra field, ...). Authoritative names are excluded
    /// from detection and are never overridden by a forced code page.
    pub authoritative: bool,
}

/// The raw-name catalog produced by a format adapter.
#[derive(Debug, Clone)]
pub struct NameCatalog {
    pub names: Vec<RawName>,
    /// Total entries in the archive directory (may exceed `names.len()`
    /// when a huge directory was capped).
    pub entry_count: u64,
    pub fingerprint: NameFingerprint,
    pub strategy: DecodingStrategy,
}

/// A format that can contribute raw entry names for detection.
///
/// The registry in this crate is the only place a new format is wired in;
/// the engine only sees [`Inspection`].
pub trait NameFormat: Send + Sync {
    fn id(&self) -> &'static str;
    fn inspect(&self, path: &Path) -> Result<Option<NameCatalog>, InspectError>;
    /// Format-specific decoding choices beyond the shared code-page table.
    fn custom_choices(&self) -> &'static [EncodingChoice] {
        &[]
    }
}

/// The result of inspecting an archive's filename directory.
#[derive(Debug, Clone)]
pub struct Inspection {
    pub detection: Option<Detection>,
    pub fingerprint: NameFingerprint,
    pub strategy: DecodingStrategy,
    /// Indices of names a forced code page can actually change (raw,
    /// non-authoritative, non-ASCII). Capped at 64; empty means the
    /// selector has nothing to do for this archive.
    pub legacy_indices: Vec<u32>,
}

/// Errors produced while reading a format's filename directory.
#[derive(Debug, thiserror::Error)]
pub enum InspectError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("corrupt archive: {0}")]
    Corrupt(String),
}

static ZIP_FORMAT: zip::ZipFormat = zip::ZipFormat;
static TAR_FORMAT: tar::TarFormat = tar::TarFormat;
static FORMATS: &[&dyn NameFormat] = &[&ZIP_FORMAT, &TAR_FORMAT];

/// Inspect `path`; `Ok(None)` when no registered format owns it.
///
/// The detection result is advisory: callers still choose whether to apply
/// it (auto), keep 7-Zip's default, or force a code page.
pub fn inspect(path: &Path) -> Result<Option<Inspection>, InspectError> {
    for format in FORMATS {
        if let Some(catalog) = format.inspect(path)? {
            let legacy_indices = catalog
                .names
                .iter()
                .filter(|name| !name.authoritative && name.bytes.iter().any(|b| !b.is_ascii()))
                .map(|name| name.index)
                .take(64)
                .collect();
            return Ok(Some(Inspection {
                detection: detect::detect(&catalog),
                fingerprint: catalog.fingerprint,
                strategy: catalog.strategy,
                legacy_indices,
            }));
        }
    }
    Ok(None)
}

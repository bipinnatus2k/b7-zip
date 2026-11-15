//! Task specifications: the serializable contract between the shell plugin,
//! the CLI, the manager, and the executor.
//!
//! **Passwords are never part of a job file**: specs carry only a
//! `password_hint` flag; the actual secret is supplied out-of-band via
//! [`crate::run`] — an interactive dialog or an inherited stdin pipe. It
//! must not travel on a process command line: argv is readable by any
//! same-user process (e.g. via `Win32_Process`).

use bit7z_rs::NameEncoding;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Current job file schema version. Bumped to 4 when `Extract` gained the
/// advanced-option fields (flatten/keep_broken/delete_source/background/
/// open_folder); v3 executors reject v4 files cleanly.
pub const JOB_FILE_VERSION: u32 = 4;

/// A job file: schema version + id + the operation to perform.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JobFile {
    pub version: u32,
    pub id: String,
    pub spec: JobSpec,
}

impl JobFile {
    pub fn new(id: impl Into<String>, spec: JobSpec) -> Self {
        Self {
            version: JOB_FILE_VERSION,
            id: id.into(),
            spec,
        }
    }

    /// Serialize to JSON for a job file on disk.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Parse a job file from JSON, checking the schema version before
    /// deserializing the rest (an old/new spec must fail on the version,
    /// not on a missing field).
    pub fn from_json(json: &str) -> Result<Self, JobFileError> {
        #[derive(serde::Deserialize)]
        struct VersionProbe {
            version: u32,
        }
        let probe: VersionProbe = serde_json::from_str(json)?;
        if probe.version != JOB_FILE_VERSION {
            return Err(JobFileError::UnsupportedVersion(probe.version));
        }
        Ok(serde_json::from_str(json)?)
    }
}

/// Errors produced when reading job files.
#[derive(Debug, thiserror::Error)]
pub enum JobFileError {
    #[error("invalid job file: {0}")]
    Invalid(String),
    #[error("unsupported job file version: {0}")]
    UnsupportedVersion(u32),
}

impl From<serde_json::Error> for JobFileError {
    fn from(error: serde_json::Error) -> Self {
        JobFileError::Invalid(error.to_string())
    }
}

/// Overwrite behavior for extraction.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum OverwriteSpec {
    #[default]
    Ask,
    Overwrite,
    Skip,
    AutoRename,
}

/// Archive format for compression jobs.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FormatSpec {
    #[default]
    SevenZip,
    Zip,
    Tar,
    GZip,
    BZip2,
    Xz,
    Wim,
}

impl From<FormatSpec> for bit7z_rs::WriterFormat {
    fn from(value: FormatSpec) -> Self {
        match value {
            FormatSpec::SevenZip => bit7z_rs::WriterFormat::SevenZip,
            FormatSpec::Zip => bit7z_rs::WriterFormat::Zip,
            FormatSpec::Tar => bit7z_rs::WriterFormat::Tar,
            FormatSpec::GZip => bit7z_rs::WriterFormat::GZip,
            FormatSpec::BZip2 => bit7z_rs::WriterFormat::BZip2,
            FormatSpec::Xz => bit7z_rs::WriterFormat::Xz,
            FormatSpec::Wim => bit7z_rs::WriterFormat::Wim,
        }
    }
}

/// Compression level for compression jobs.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LevelSpec {
    None,
    Fastest,
    Fast,
    #[default]
    Normal,
    Max,
    Ultra,
}

impl From<LevelSpec> for bit7z_rs::WriterCompressionLevel {
    fn from(value: LevelSpec) -> Self {
        match value {
            LevelSpec::None => bit7z_rs::WriterCompressionLevel::None,
            LevelSpec::Fastest => bit7z_rs::WriterCompressionLevel::Fastest,
            LevelSpec::Fast => bit7z_rs::WriterCompressionLevel::Fast,
            LevelSpec::Normal => bit7z_rs::WriterCompressionLevel::Normal,
            LevelSpec::Max => bit7z_rs::WriterCompressionLevel::Max,
            LevelSpec::Ultra => bit7z_rs::WriterCompressionLevel::Ultra,
        }
    }
}

/// A file to add to an archive (with an optional archive-side path).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AddItem {
    pub fs_path: PathBuf,
    pub archive_path: String,
}

/// The operation a job performs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum JobSpec {
    Extract {
        archive: PathBuf,
        /// Entry indices; `None`/empty means all entries.
        items: Vec<u32>,
        target: PathBuf,
        overwrite: OverwriteSpec,
        /// How the archive's entry names are decoded (see ADR-0005).
        encoding: NameEncoding,
        /// Drops the archive's directory structure: every entry lands in
        /// the target's root.
        flatten: bool,
        /// Keeps files that fail their CRC check (7-Zip KeepBroken).
        keep_broken: bool,
        /// Removes the archive file after a fully successful extraction.
        delete_source: bool,
        /// Runs the extraction at a background (below-normal) priority.
        background: bool,
        /// Opens the target folder when the job fully succeeded. A
        /// presentation intent: the JobService surfaces it to the shell.
        open_folder: bool,
        password_hint: bool,
    },
    Compress {
        inputs: Vec<PathBuf>,
        target: PathBuf,
        format: FormatSpec,
        level: LevelSpec,
        solid: Option<bool>,
        volume: Option<u64>,
        threads: Option<u32>,
        encrypt_headers: bool,
        password_hint: bool,
    },
    /// Applies a batch of engine operations to an existing archive (the
    /// session commit path: a whole changeset in one rewrite).
    Update {
        archive: PathBuf,
        ops: Vec<bit7z_rs::EngineOp>,
        /// Keeps the rewrite's read side on the session's code page.
        encoding: NameEncoding,
        password_hint: bool,
    },
    /// Creates a new archive from an explicit fs-path → archive-path item
    /// list (the workspace-mode export; each item's name inside the archive
    /// is chosen by the workspace, unlike `Compress`).
    CompressItems {
        items: Vec<AddItem>,
        target: PathBuf,
        format: FormatSpec,
        level: LevelSpec,
        solid: Option<bool>,
        volume: Option<u64>,
        threads: Option<u32>,
        encrypt_headers: bool,
        password_hint: bool,
    },
    Test {
        archive: PathBuf,
        encoding: NameEncoding,
        password_hint: bool,
    },
    Add {
        archive: PathBuf,
        items: Vec<AddItem>,
        encoding: NameEncoding,
        password_hint: bool,
    },
    Delete {
        archive: PathBuf,
        indices: Vec<u32>,
        encoding: NameEncoding,
        password_hint: bool,
    },
    Rename {
        archive: PathBuf,
        index: u32,
        new_path: String,
        encoding: NameEncoding,
        password_hint: bool,
    },
    NewFolder {
        archive: PathBuf,
        folder_path: String,
        encoding: NameEncoding,
        password_hint: bool,
    },
    Checksum {
        path: PathBuf,
        algorithm: checksum::ChecksumAlgorithm,
    },
}

impl JobSpec {
    /// Normalizes the metadata hint from the actual password presence.
    /// Called by [`Jobs::submit`](crate::Jobs::submit), so builders never
    /// have to carry this field truthfully.
    pub fn set_password_hint(&mut self, hint: bool) {
        match self {
            JobSpec::Extract { password_hint, .. }
            | JobSpec::Compress { password_hint, .. }
            | JobSpec::CompressItems { password_hint, .. }
            | JobSpec::Test { password_hint, .. }
            | JobSpec::Add { password_hint, .. }
            | JobSpec::Update { password_hint, .. }
            | JobSpec::Delete { password_hint, .. }
            | JobSpec::Rename { password_hint, .. }
            | JobSpec::NewFolder { password_hint, .. } => *password_hint = hint,
            // Checksum reads a plain file — no password concept.
            JobSpec::Checksum { .. } => {}
        }
    }
}

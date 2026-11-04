//! Safe Rust wrappers around the C-style FFI functions for bit7z.

pub mod bit7z_engine;
pub mod editor;
pub mod engine;
pub mod handle;
pub mod item;
pub mod library;
pub mod locate;
pub mod reader;
pub mod writer;

pub use password;

pub use bit7z_engine::Bit7zEngine;
pub use engine::{
    ArchiveEngine, ArchiveEntry, ArchiveEntryBuilder, ArchiveError, ArchiveListing,
    CompressOptions, DecodingSource, EngineOp, ExtractOptions, NameDecoding, OverwriteMode,
    TestOptions, TestResult,
};
pub use library::Bit7zLibrary;
pub use locate::locate_dll;
pub use name_encoding::{
    ChoiceTarget, CodePage, DecodingStrategy, Detection, EncodingChoice, EncodingGroup,
    InspectError, Inspection, NameEncoding, NameFingerprint, choices,
};
pub use reader::ArchiveReader;
pub use writer::{ArchiveWriter, EncryptionScope, FilterPolicy, UpdateMode, WriterCompressionLevel, WriterCompressionMethod, WriterFormat};


/// The system ANSI/OEM code pages (Windows); 65001 elsewhere.
pub fn system_code_pages() -> (u32, u32) {
    let mut ansi = 0u32;
    let mut oem = 0u32;
    unsafe {
        bit7z_ffi::bit7z_system_code_pages(&mut ansi, &mut oem);
    }
    (ansi, oem)
}

/// Whether Windows accepts `code_page` for filename conversion.
pub fn code_page_is_valid(code_page: CodePage) -> bool {
    unsafe { bit7z_ffi::bit7z_code_page_is_valid(code_page.value()) != 0 }
}

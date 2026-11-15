//! The concrete [`ArchiveEngine`] implementation backed by the bit7z C++
//! library (via the C FFI in `bit7z-ffi`).
//!
//! Locking model: the loaded 7-Zip DLL object is immutable after
//! construction and shared by reference across concurrent operations —
//! every operation builds its own reader/writer objects from it. What is
//! serialized is access *per archive file*: each operation takes the
//! per-path lock of the archive it touches (`path_lock`), so two documents'
//! tasks run in parallel while operations on the same file (e.g. an
//! `update` rewriting it) queue behind each other. An operation parked
//! inside the engine (e.g. an extraction awaiting an overwrite answer)
//! holds only its own archive's lock. Strings are passed as UTF-8 (bit7z's
//! default narrow-string mode converts to UTF-16 internally on Windows).

use crate::editor::ArchiveEditor;
use crate::engine::{
    ArchiveEngine, ArchiveEntry, ArchiveError, ArchiveListing, CompressOptions, DecodingSource,
    EngineOp, ExtractOptions, NameDecoding, OverwriteMode, TestResult,
};
use crate::library::Bit7zLibrary;
use crate::reader::ArchiveReader;
use crate::writer::{ArchiveWriter, WriterFormat};
use name_encoding::{ChoiceTarget, CodePage, DecodingStrategy, NameEncoding, NameFingerprint};
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Engine implementation backed by the bit7z C++ library.
pub struct Bit7zEngine {
    lib: Bit7zLibrary,
    /// Per-archive-path operation locks; see [`Bit7zEngine::path_lock`].
    path_locks: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
}

impl Bit7zEngine {
    /// Create the engine, loading the 7-Zip DLL.
    ///
    /// `dll_path` — optional explicit path to `7z.dll` (or `7zip.dll`);
    /// `None` lets bit7z search its default locations.
    pub fn new(dll_path: Option<&Path>) -> Result<Self, ArchiveError> {
        let path = dll_path.map(|p| p.to_string_lossy());
        let lib = match &path {
            Some(path) => Bit7zLibrary::open(path)?,
            None => Bit7zLibrary::open("")?,
        };
        Ok(Self {
            lib,
            path_locks: Mutex::new(HashMap::new()),
        })
    }

    /// The per-archive-path lock for `path`: operations on the same archive
    /// file serialize on it, while different archives get independent locks
    /// and run concurrently. The key is canonicalized (verbatim `\\?\`
    /// prefix stripped, case-folded) so different spellings of one file
    /// share a lock. Entries without any in-flight user are pruned
    /// opportunistically.
    fn path_lock(&self, path: &Path) -> Arc<Mutex<()>> {
        let key = lock_key(path);
        let mut locks = self.path_locks.lock().unwrap();
        locks.retain(|_, lock| Arc::strong_count(lock) > 1);
        locks.entry(key).or_default().clone()
    }
}

/// Normalized lock-map key for an archive path: canonicalized when the file
/// exists, lexically absolutized otherwise (a compress target that does not
/// exist yet), verbatim prefixes stripped (including `\\?\UNC\`) and the
/// whole path case-folded. The canonicalizer returns a verbatim path on
/// Windows while the absolutize fallback does not, and NTFS compares names
/// case-insensitively beyond ASCII, so both steps are part of the key.
fn lock_key(path: &Path) -> PathBuf {
    let cleaned = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf());
    normalize_lock_key(&cleaned)
}

/// Strips the Windows verbatim prefix (turning `\\?\UNC\server\share` into
/// `\\server\share`) and lowercases the whole path with Unicode simple case
/// mapping (exotic NTFS upcase-only pairs are a known limit).
fn normalize_lock_key(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    let normalized = if let Some(rest) = text.strip_prefix(r"\\?\") {
        if rest
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"UNC\"))
        {
            format!(r"\\{}", &rest[4..])
        } else {
            rest.to_string()
        }
    } else {
        text.into_owned()
    };
    PathBuf::from(normalized.to_lowercase())
}

impl Bit7zEngine {
    fn with_reader<T>(
        &self,
        path: &Path,
        password: Option<&password::Password>,
        f: impl FnOnce(&ArchiveReader) -> Result<T, ArchiveError>,
    ) -> Result<T, ArchiveError> {
        let lock = self.path_lock(path);
        let _guard = lock.lock().unwrap();
        let path_str = path_to_cstring(path)?;
        let reader = ArchiveReader::open(&self.lib, &path_str, password).map_err(|_| match password {
            // A supplied password that still cannot open the archive is
            // the header-decryption failure the manager wants to treat as
            // a retryable wrong password. (7-Zip reports no distinct code
            // here — a null handle is all it gives.)
            Some(_) => ArchiveError::WrongPassword,
            // Without a password the same null handle also covers the
            // header-encrypted archive: the header itself cannot be
            // decrypted, so nothing can open. Probe the header flag and
            // surface the retryable password signal; a genuinely broken
            // file keeps the plain open failure (the probe returns false
            // for unreadable files).
            None if self.lib.is_header_encrypted(&path_str) => ArchiveError::WrongPassword,
            None => ArchiveError::OpenFailed(path.display().to_string()),
        })?;
        let result = f(&reader);
        drop(reader);
        result
    }
}

// ============================================================================
// FFI callback trampolines (progress / per-file / cancel / skip-on-overwrite)
// ============================================================================

/// User-data passed through the FFI to the C callbacks.
struct CallbackContext {
    progress: Option<Arc<dyn Fn(u64, u64) + Send + Sync>>,
    file: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    cancel: Option<Arc<AtomicBool>>,
    /// While set, the progress callback blocks (the pause). Cancellation is
    /// still honored inside the wait so a paused job can be aborted.
    pause: Option<Arc<AtomicBool>>,
    conflict: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
    auto_rename: Option<AutoRenameContext>,
}

/// Context for the auto-rename extraction path.
struct AutoRenameContext {
    dest: PathBuf,
    indices: Vec<u32>,
}

/// Run fallible user code invoked from inside an `extern "C"` callback,
/// converting a Rust panic into `on_panic`. No panic may cross the
/// `extern "C"` boundary: the C++ `catch (...)` in the bridge cannot
/// intercept Rust unwinding, so it aborts the process. Every trampoline
/// funnels user closures (and closure-adjacent logic) through this guard.
fn ffi_callback_guard<T>(f: impl FnOnce() -> T, on_panic: T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(on_panic)
}

/// on_progress: return 0 to cancel, non-zero to continue.
unsafe extern "C" fn progress_trampoline(
    processed: u64,
    total: u64,
    ctx: *mut std::ffi::c_void,
) -> i32 {
    if ctx.is_null() {
        return 1;
    }
    let ctx = unsafe { &*(ctx as *const CallbackContext) };
    if ctx
        .cancel
        .as_ref()
        .is_some_and(|c| c.load(Ordering::Relaxed))
    {
        return 0;
    }
    if let Some(pause) = &ctx.pause {
        while pause.load(Ordering::Relaxed) {
            if ctx
                .cancel
                .as_ref()
                .is_some_and(|c| c.load(Ordering::Relaxed))
            {
                return 0;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    if let Some(progress) = &ctx.progress {
        // A panicking progress callback must not unwind into C++, and must
        // not let the operation silently "succeed" with truncated work:
        // surface it as a cancellation so the caller sees a failed op.
        let ok = ffi_callback_guard(|| {
            progress(processed, total);
            true
        }, false);
        if !ok {
            if let Some(cancel) = &ctx.cancel {
                cancel.store(true, Ordering::Relaxed);
            }
            return 0;
        }
    }
    1
}

/// Reader on_file: (path, file_size, ctx).
unsafe extern "C" fn file_trampoline_reader(
    path: *const std::ffi::c_char,
    _size: u64,
    ctx: *mut std::ffi::c_void,
) {
    if ctx.is_null() || path.is_null() {
        return;
    }
    let ctx = unsafe { &*(ctx as *const CallbackContext) };
    if let Some(file) = &ctx.file {
        let path = unsafe { CStr::from_ptr(path) }.to_string_lossy();
        // Per-file reporting is advisory: a panic here is swallowed rather
        // than allowed to unwind into C++ (or cancelled mid-operation).
        ffi_callback_guard(|| file(&path), ());
    }
}

/// Writer on_file: (path, ctx).
unsafe extern "C" fn file_trampoline_writer(
    path: *const std::ffi::c_char,
    ctx: *mut std::ffi::c_void,
) {
    if ctx.is_null() || path.is_null() {
        return;
    }
    let ctx = unsafe { &*(ctx as *const CallbackContext) };
    if let Some(file) = &ctx.file {
        let path = unsafe { CStr::from_ptr(path) }.to_string_lossy();
        // Per-file reporting is advisory: a panic here is swallowed rather
        // than allowed to unwind into C++ (or cancelled mid-operation).
        ffi_callback_guard(|| file(&path), ());
    }
}

/// on_overwrite: 0 = overwrite, 1 = skip. Used for the Skip policy.
unsafe extern "C" fn overwrite_skip_trampoline(
    _src: *const std::ffi::c_char,
    _dest: *const std::ffi::c_char,
    _existing_size: u64,
    _src_size: u64,
    _src_mtime: i64,
    _dest_mtime: i64,
    _ctx: *mut std::ffi::c_void,
) -> i32 {
    1
}

/// on_overwrite backed by the user-provided `Ask` conflict callback.
unsafe extern "C" fn overwrite_ask_trampoline(
    _src: *const std::ffi::c_char,
    dest: *const std::ffi::c_char,
    _existing_size: u64,
    _src_size: u64,
    _src_mtime: i64,
    _dest_mtime: i64,
    ctx: *mut std::ffi::c_void,
) -> i32 {
    if ctx.is_null() {
        return 1;
    }
    let ctx = unsafe { &*(ctx as *const CallbackContext) };
    let Some(conflict) = &ctx.conflict else {
        return 1;
    };
    if dest.is_null() {
        return 1;
    }
    let dest = unsafe { CStr::from_ptr(dest) }.to_string_lossy();
    // A panicking conflict callback defaults to *skip*: never overwrite a
    // file the UI failed to ask about.
    let overwrite = ffi_callback_guard(|| conflict(&dest), false);
    if overwrite { 0 } else { 1 }
}

/// RenameCallback used for `AutoRename`: skip items outside `indices`, keep
/// the original path for non-existing files, and produce `name (n).ext` for
/// files that already exist.
unsafe extern "C" fn auto_rename_trampoline(
    src: *const std::ffi::c_char,
    index: u32,
    _size: u64,
    _is_dir: i32,
    out: *mut std::ffi::c_char,
    out_size: u32,
    ctx: *mut std::ffi::c_void,
) -> i32 {
    if ctx.is_null() || out.is_null() || out_size == 0 {
        return -1;
    }
    let ctx = unsafe { &*(ctx as *const CallbackContext) };
    let Some(auto) = &ctx.auto_rename else {
        return -1;
    };
    if !auto.indices.contains(&index) {
        unsafe { *out = 0 };
        return 0;
    }
    if src.is_null() {
        unsafe { *out = 0 };
        return 0;
    }
    let src = unsafe { CStr::from_ptr(src) }.to_string_lossy();
    // The rename computation touches the filesystem and formats paths; a
    // panic must fail the item (-1) instead of unwinding into C++.
    let text = match ffi_callback_guard(
        || -> Option<String> {
            let mut candidate = auto
                .dest
                .join(temp::sanitize_relative(Path::new(src.as_ref())));
            let original = candidate.clone();
            let mut counter = 1u32;
            while candidate.exists() && counter < 100_000 {
                let stem = original
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("archive");
                let ext = original.extension().and_then(|s| s.to_str());
                let name = match ext {
                    Some(ext) => format!("{stem} ({counter}).{ext}"),
                    None => format!("{stem} ({counter})"),
                };
                candidate = original.with_file_name(name);
                counter += 1;
            }
            Some(match candidate.strip_prefix(&auto.dest) {
                Ok(relative) => relative.to_string_lossy().replace('\\', "/"),
                Err(_) => candidate.to_string_lossy().replace('\\', "/"),
            })
        },
        None,
    ) {
        Some(text) => text,
        None => return -1,
    };
    let bytes = text.as_bytes();
    if bytes.len() + 1 > out_size as usize {
        return -1;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast::<u8>(), bytes.len());
        *out.add(bytes.len()) = 0;
    }
    0
}

fn path_to_cstring(path: &Path) -> Result<String, ArchiveError> {
    path.to_str()
        .map(str::to_string)
        .ok_or_else(|| ArchiveError::Engine("path is not valid UTF-8".into()))
}

/// Pick a writable bit7z format from the archive file extension.
fn writer_format_for_archive(path: &Path) -> WriterFormat {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "zip" => WriterFormat::Zip,
        "tar" => WriterFormat::Tar,
        "gz" | "gzip" | "tgz" => WriterFormat::GZip,
        "bz2" | "bzip2" | "tbz" | "tbz2" => WriterFormat::BZip2,
        "xz" | "txz" => WriterFormat::Xz,
        "wim" => WriterFormat::Wim,
        _ => WriterFormat::SevenZip,
    }
}

impl ArchiveEngine for Bit7zEngine {
    fn archive_comment(
        &self,
        path: &Path,
        password: Option<&password::Password>,
    ) -> Result<Option<String>, ArchiveError> {
        self.with_reader(path, password, |reader| {
            reader
                .archive_comment()
                .map(|comment| if comment.is_empty() { None } else { Some(comment) })
                .map_err(ArchiveError::Engine)
        })
    }

    fn list(
        &self,
        path: &Path,
        password: Option<&password::Password>,
        encoding: NameEncoding,
    ) -> Result<ArchiveListing, ArchiveError> {
        let inspection = if matches!(encoding, NameEncoding::Auto) {
            name_encoding::inspect(path).ok().flatten()
        } else {
            None
        };
        self.with_reader(path, password, |reader| {
            let supported = reader.name_encoding_supported();
            let (applied, code_page, source, fingerprint) = match encoding {
                NameEncoding::Auto => match &inspection {
                    Some(inspection) => {
                        let fingerprint = Some(inspection.fingerprint);
                        match inspection.strategy {
                            DecodingStrategy::CodePage => match inspection.detection {
                                Some(detection) => match detection.target {
                                    ChoiceTarget::CodePage(cp) if supported => {
                                        if reader.set_code_page(cp) {
                                            (
                                                NameEncoding::code_page(cp),
                                                Some(cp),
                                                DecodingSource::Detected {
                                                    confident: detection.confident,
                                                },
                                                fingerprint,
                                            )
                                        } else {
                                            (
                                                NameEncoding::Default,
                                                None,
                                                DecodingSource::Unavailable,
                                                fingerprint,
                                            )
                                        }
                                    }
                                    _ => (
                                        NameEncoding::Default,
                                        None,
                                        DecodingSource::Unavailable,
                                        fingerprint,
                                    ),
                                },
                                None => (
                                    NameEncoding::Default,
                                    None,
                                    DecodingSource::FormatDefined,
                                    fingerprint,
                                ),
                            },
                            DecodingStrategy::FormatDefined => (
                                NameEncoding::Default,
                                None,
                                DecodingSource::FormatDefined,
                                fingerprint,
                            ),
                            DecodingStrategy::HostDecoder => {
                                return Err(ArchiveError::UnsupportedOperation(
                                    "host-side name decoding is not implemented".into(),
                                ));
                            }
                            _ => (
                                NameEncoding::Default,
                                None,
                                DecodingSource::Unavailable,
                                fingerprint,
                            ),
                        }
                    }
                    None => (
                        NameEncoding::Default,
                        None,
                        if supported {
                            DecodingSource::Unavailable
                        } else {
                            DecodingSource::FormatDefined
                        },
                        None,
                    ),
                },
                NameEncoding::Default => (
                    NameEncoding::Default,
                    None,
                    DecodingSource::Requested,
                    None,
                ),
                NameEncoding::CodePage { code_page: cp } => {
                    // The global setting can carry a code page to a format
                    // without `cp` support (7z/RAR); fall back instead of
                    // failing the open. The per-archive selector is only
                    // shown for formats that support it.
                    if !supported {
                        (
                            NameEncoding::Default,
                            None,
                            DecodingSource::FormatDefined,
                            None,
                        )
                    } else if reader.set_code_page(cp) {
                        (
                            NameEncoding::code_page(cp),
                            Some(cp),
                            DecodingSource::Requested,
                            None,
                        )
                    } else {
                        (
                            NameEncoding::Default,
                            None,
                            DecodingSource::Unavailable,
                            None,
                        )
                    }
                }
                _ => {
                    return Err(ArchiveError::UnsupportedOperation(
                        "unsupported filename encoding policy".into(),
                    ));
                }
            };
            let entries = read_entries(reader)?;
            Ok(ArchiveListing {
                entries,
                decoding: Some(NameDecoding {
                    applied,
                    code_page,
                    source,
                    supported,
                    fingerprint,
                }),
            })
        })
    }

    fn preview_names(
        &self,
        path: &Path,
        password: Option<&password::Password>,
        encoding: NameEncoding,
        limit: usize,
    ) -> Result<Vec<String>, ArchiveError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let inspection = name_encoding::inspect(path).ok().flatten();
        self.with_reader(path, password, |reader| {
            let supported = reader.name_encoding_supported();
            match encoding {
                NameEncoding::Auto => {
                    if supported
                        && let Some(detection) =
                            inspection.as_ref().and_then(|inspection| inspection.detection)
                        && let ChoiceTarget::CodePage(cp) = detection.target
                    {
                        let _ = reader.set_code_page(cp);
                    }
                }
                NameEncoding::CodePage { code_page: cp } => {
                    if supported && !reader.set_code_page(cp) {
                        return Err(ArchiveError::UnsupportedOperation(
                            "this format does not support filename code pages".into(),
                        ));
                    }
                }
                NameEncoding::Default => {}
                _ => {
                    return Err(ArchiveError::UnsupportedOperation(
                        "unsupported filename encoding policy".into(),
                    ));
                }
            }

            let indices: Vec<u32> = inspection
                .as_ref()
                .map(|inspection| inspection.legacy_indices.clone())
                .filter(|indices| !indices.is_empty())
                .unwrap_or_else(|| {
                    let count = reader.item_count().min(200);
                    (0..count).collect()
                });
            let names = reader.paths_at(&indices);
            let mut preview: Vec<String> = names
                .iter()
                .filter(|name| !name.is_ascii())
                .take(limit)
                .cloned()
                .collect();
            if preview.len() < limit {
                for name in names {
                    if preview.len() >= limit {
                        break;
                    }
                    if !preview.contains(&name) {
                        preview.push(name);
                    }
                }
            }
            Ok(preview)
        })
    }

    fn name_fingerprint(
        &self,
        path: &Path,
    ) -> Result<Option<NameFingerprint>, ArchiveError> {
        Ok(name_encoding::inspect(path)
            .ok()
            .flatten()
            .map(|inspection| inspection.fingerprint))
    }

    fn extract(
        &self,
        path: &Path,
        indices: &[u32],
        dest: &Path,
        password: Option<&password::Password>,
        options: &ExtractOptions,
    ) -> Result<(), ArchiveError> {
        if indices.is_empty() {
            return Err(ArchiveError::Engine(
                "extraction index list is empty".into(),
            ));
        }
        let dest_str = path_to_cstring(dest)?;

        // AutoRename goes through the rename-callback path because bit7z has
        // no native "rename new file" overwrite mode.
        if options.overwrite == OverwriteMode::AutoRename {
            let result = self.with_reader(path, password, |reader| {
                reader.set_retain_directories(!options.flatten);
                if options.keep_broken {
                    reader.set_keep_broken(true);
                }
                apply_name_encoding(path, reader, options.name_encoding)?;
                let mut ctx = CallbackContext {
                    progress: options.progress.clone(),
                    file: options.file.clone(),
                    cancel: options.cancel.clone(),
                    pause: options.pause.clone(),
                    conflict: None,
                    auto_rename: Some(AutoRenameContext {
                        dest: dest.to_path_buf(),
                        indices: indices.to_vec(),
                    }),
                };
                reader
                    .extract_with_rename(
                        &dest_str,
                        &mut ctx as *mut CallbackContext as *mut std::ffi::c_void,
                        Some(auto_rename_trampoline),
                        Some(progress_trampoline),
                        Some(file_trampoline_writer),
                    )
            });
            if options
                .cancel
                .as_ref()
                .is_some_and(|c| c.load(Ordering::Relaxed))
            {
                return Err(ArchiveError::Cancelled);
            }
            return result;
        }

        if options.overwrite == OverwriteMode::Ask && options.on_conflict.is_none() {
            return Err(ArchiveError::UnsupportedOperation(
                "Ask overwrite mode requires an on_conflict callback".into(),
            ));
        }

        let with_callbacks = options.progress.is_some()
            || options.file.is_some()
            || options.cancel.is_some()
            || options.pause.is_some()
            || options.on_conflict.is_some()
            || matches!(options.overwrite, OverwriteMode::Skip | OverwriteMode::Ask);

        let result = self.with_reader(path, password, |reader| {
            reader.set_retain_directories(!options.flatten);
            if options.keep_broken {
                reader.set_keep_broken(true);
            }
            apply_name_encoding(path, reader, options.name_encoding)?;
            let c_dest =
                CString::new(dest_str.as_str()).map_err(|e| ArchiveError::Engine(e.to_string()))?;
            if !with_callbacks {
                let ret = unsafe {
                    bit7z_ffi::bit7z_reader_extract_to(
                        reader.raw_handle().as_ptr(),
                        indices.as_ptr(),
                        indices.len() as u32,
                        c_dest.as_ptr(),
                    )
                };
                if ret != 0 {
                    return Err(ArchiveReader::extract_error(ret));
                }
                return Ok(());
            }

            // Callback-driven path: per-file and byte progress flow through
            // the trampolines; the cancel flag aborts the extraction.
            let mut ctx = CallbackContext {
                progress: options.progress.clone(),
                file: options.file.clone(),
                cancel: options.cancel.clone(),
                pause: options.pause.clone(),
                conflict: options.on_conflict.clone(),
                auto_rename: None,
            };
            let on_overwrite: Option<
                unsafe extern "C" fn(
                    *const std::ffi::c_char,
                    *const std::ffi::c_char,
                    u64,
                    u64,
                    i64,
                    i64,
                    *mut std::ffi::c_void,
                ) -> i32,
            > = match options.overwrite {
                // The C++ reader default already overwrites.
                OverwriteMode::Overwrite => None,
                OverwriteMode::Skip => Some(overwrite_skip_trampoline),
                OverwriteMode::Ask => Some(overwrite_ask_trampoline),
                OverwriteMode::AutoRename => unreachable!("handled above"),
            };
            reader
                .extract_to_cb(
                    indices,
                    &dest_str,
                    &mut ctx as *mut CallbackContext as *mut std::ffi::c_void,
                    on_overwrite,
                    Some(progress_trampoline),
                    Some(file_trampoline_reader),
                )
        });
        if options
            .cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Relaxed))
        {
            return Err(ArchiveError::Cancelled);
        }
        result
    }

    fn extract_to_buffer(
        &self,
        path: &Path,
        index: u32,
        password: Option<&password::Password>,
    ) -> Result<Vec<u8>, ArchiveError> {
        self.with_reader(path, password, |reader| {
            reader
                .extract_to_buffer(index)
                .map_err(ArchiveError::Engine)
        })
    }

    fn test_with_options(
        &self,
        path: &Path,
        password: Option<&password::Password>,
        options: &crate::TestOptions,
    ) -> Result<TestResult, ArchiveError> {
        let has_callbacks = options.progress.is_some()
            || options.file.is_some()
            || options.cancel.is_some()
            || options.pause.is_some();
        self.with_reader(path, password, |reader| {
            apply_name_encoding(path, reader, options.name_encoding)?;
            let (all_ok, total, failed_count, _, failed_errors) = if has_callbacks {
                let mut ctx = CallbackContext {
                    progress: options.progress.clone(),
                    file: options.file.clone(),
                    cancel: options.cancel.clone(),
                    pause: options.pause.clone(),
                    conflict: None,
                    auto_rename: None,
                };
                reader
                    .test_to_cb(
                        &mut ctx as *mut CallbackContext as *mut std::ffi::c_void,
                        Some(progress_trampoline),
                        Some(file_trampoline_reader),
                    )
                    .map_err(ArchiveError::Engine)?
            } else {
                reader.test().map_err(ArchiveError::Engine)?
            };
            Ok(TestResult {
                all_ok,
                total,
                failed_count,
                errors: failed_errors,
            })
        })
    }

    fn compress(
        &self,
        inputs: &[PathBuf],
        target: &Path,
        options: &CompressOptions,
    ) -> Result<(), ArchiveError> {
        let lock = self.path_lock(target);
        let _guard = lock.lock().unwrap();
        let writer = ArchiveWriter::create(&self.lib, options.format).map_err(ArchiveError::Engine)?;
        if options.threads > 0 {
            writer.set_threads(options.threads);
        }
        writer.set_compression_level(options.level);
        if let Some(method) = options.method {
            writer.set_compression_method(method);
        }
        if let Some(size) = options.dictionary_size {
            writer.set_dictionary_size(size);
        }
        if let Some(size) = options.word_size {
            writer.set_word_size(size);
        }
        if let Some(solid) = options.solid {
            writer.set_solid_mode(solid);
        }
        if let Some(size) = options.volume_size {
            writer.set_volume_size(size);
        }
        if let Some(password) = &options.password {
            writer
            .set_password_ex(password, options.encrypt_headers)
            .map_err(ArchiveError::Engine)?;
        }
        let c_inputs: Vec<&str> = inputs
            .iter()
            .map(|p| {
                p.to_str()
                    .ok_or_else(|| ArchiveError::Engine("input path not UTF-8".into()))
            })
            .collect::<Result<_, _>>()?;
        writer.add_files(&c_inputs).map_err(ArchiveError::Engine)?;
        let target_str = target
            .to_str()
            .ok_or_else(|| ArchiveError::Engine("target path not UTF-8".into()))?;

        let with_callbacks = options.progress.is_some()
            || options.file.is_some()
            || options.cancel.is_some()
            || options.pause.is_some();
        let result = if with_callbacks {
            let mut ctx = CallbackContext {
                progress: options.progress.clone(),
                file: options.file.clone(),
                cancel: options.cancel.clone(),
                pause: options.pause.clone(),
                conflict: None,
                auto_rename: None,
            };
            // SAFETY: ctx outlives the synchronous compress call.
            unsafe {
                writer.compress_to_cb(
                    target_str,
                    &mut ctx as *mut CallbackContext as *mut std::ffi::c_void,
                    Some(progress_trampoline),
                    Some(file_trampoline_writer),
                )
            }
            .map_err(ArchiveError::Engine)
        } else {
            writer.compress_to(target_str).map_err(ArchiveError::Engine)
        };
        if options
            .cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Relaxed))
        {
            return Err(ArchiveError::Cancelled);
        }
        result
    }

    fn compress_items(
        &self,
        items: &[(PathBuf, String)],
        target: &Path,
        options: &CompressOptions,
    ) -> Result<(), ArchiveError> {
        if items.is_empty() {
            return Err(ArchiveError::Engine(
                "refusing to create an empty archive".into(),
            ));
        }
        let lock = self.path_lock(target);
        let _guard = lock.lock().unwrap();
        let writer = ArchiveWriter::create(&self.lib, options.format).map_err(ArchiveError::Engine)?;
        if options.threads > 0 {
            writer.set_threads(options.threads);
        }
        writer.set_compression_level(options.level);
        if let Some(method) = options.method {
            writer.set_compression_method(method);
        }
        if let Some(size) = options.dictionary_size {
            writer.set_dictionary_size(size);
        }
        if let Some(size) = options.word_size {
            writer.set_word_size(size);
        }
        if let Some(solid) = options.solid {
            writer.set_solid_mode(solid);
        }
        if let Some(volume) = options.volume_size {
            writer.set_volume_size(volume);
        }
        if let Some(password) = &options.password {
            writer
                .set_password_ex(password, options.encrypt_headers)
                .map_err(ArchiveError::Engine)?;
        }
        let pairs: Vec<(&str, &str)> = items
            .iter()
            .map(|(fs_path, archive_path)| {
                let fs = fs_path
                    .to_str()
                    .ok_or_else(|| ArchiveError::Engine("item path not UTF-8".into()))?;
                Ok((fs, archive_path.as_str()))
            })
            .collect::<Result<Vec<_>, ArchiveError>>()?;
        writer.add_items(&pairs).map_err(ArchiveError::Engine)?;

        let target_str = target
            .to_str()
            .ok_or_else(|| ArchiveError::Engine("target path not UTF-8".into()))?;
        let with_callbacks = options.progress.is_some()
            || options.file.is_some()
            || options.cancel.is_some()
            || options.pause.is_some();
        let result = if with_callbacks {
            let mut ctx = CallbackContext {
                progress: options.progress.clone(),
                file: options.file.clone(),
                cancel: options.cancel.clone(),
                pause: options.pause.clone(),
                conflict: None,
                auto_rename: None,
            };
            // SAFETY: ctx outlives the synchronous compress call.
            unsafe {
                writer.compress_to_cb(
                    target_str,
                    &mut ctx as *mut CallbackContext as *mut std::ffi::c_void,
                    Some(progress_trampoline),
                    Some(file_trampoline_writer),
                )
            }
            .map_err(ArchiveError::Engine)
        } else {
            writer.compress_to(target_str).map_err(ArchiveError::Engine)
        };
        if options
            .cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Relaxed))
        {
            return Err(ArchiveError::Cancelled);
        }
        result
    }

    fn update(
        &self,
        path: &Path,
        ops: &[EngineOp],
        password: Option<&password::Password>,
        name_encoding: NameEncoding,
    ) -> Result<(), ArchiveError> {
        let lock = self.path_lock(path);
        let _guard = lock.lock().unwrap();
        let path_str = path_to_cstring(path)?;
        let format = writer_format_for_archive(path);

        // Step 1: structural edits (delete/rename) through the archive
        // editor. Modify is handled as delete (here) + re-add (step 2).
        let has_structural = ops.iter().any(|op| {
            matches!(
                op,
                EngineOp::Delete { .. } | EngineOp::Rename { .. } | EngineOp::Modify { .. }
            )
        });
        if has_structural {
            let editor =
                ArchiveEditor::open(&self.lib, &path_str, format, password.map(|p| p.as_str()))
                    .map_err(ArchiveError::Engine)?;
            apply_editor_name_encoding(path, &editor, name_encoding)?;
            for op in ops {
                match op {
                    EngineOp::Delete { archive_index } => {
                        editor
                            .delete(*archive_index)
                            .map_err(ArchiveError::Engine)?;
                    }
                    EngineOp::Rename {
                        archive_index,
                        new_path,
                    } => {
                        editor
                            .rename(*archive_index, new_path)
                            .map_err(ArchiveError::Engine)?;
                    }
                    EngineOp::Modify { archive_index, .. } => {
                        editor
                            .delete(*archive_index)
                            .map_err(ArchiveError::Engine)?;
                    }
                    _ => {}
                }
            }
            editor.apply().map_err(ArchiveError::Engine)?;
        }

        // Step 2: additions and re-additions through a writer opened in
        // update mode. The editor from step 1 is closed by now, so the
        // archive is not held by two handles at once.
        let has_content = ops
            .iter()
            .any(|op| matches!(op, EngineOp::Add { .. } | EngineOp::Modify { .. }));
        if has_content {
            let writer = ArchiveWriter::open(&self.lib, &path_str, format, password)
                .map_err(ArchiveError::Engine)?;
            writer.set_update_mode(crate::writer::UpdateMode::Update);
            // Only ZIP (v1) accepts `cp`; `inspect` is the format gate.
            if name_encoding::inspect(path).ok().flatten().is_some()
                && let Some(code_page) = resolve_code_page(path, name_encoding)
            {
                writer.set_code_page(code_page);
            }
            for op in ops {
                match op {
                    EngineOp::Add {
                        fs_path,
                        archive_path,
                    } => {
                        let fs = path_to_cstring(fs_path)?;
                        writer
                            .add_item_with_path(&fs, archive_path)
                            .map_err(ArchiveError::Engine)?;
                    }
                    EngineOp::Modify {
                        archive_path,
                        fs_path,
                        ..
                    } => {
                        let fs = path_to_cstring(fs_path)?;
                        writer
                            .add_item_with_path(&fs, archive_path)
                            .map_err(ArchiveError::Engine)?;
                    }
                    _ => {}
                }
            }
            writer
                .compress_to(&path_str)
                .map_err(ArchiveError::Engine)?;
        }
        Ok(())
    }

    fn is_encrypted(&self, path: &Path) -> Result<bool, ArchiveError> {
        let lock = self.path_lock(path);
        let _guard = lock.lock().unwrap();
        let path_str = path_to_cstring(path)?;
        Ok(self.lib.is_encrypted(&path_str))
    }

    fn is_header_encrypted(&self, path: &Path) -> Result<bool, ArchiveError> {
        let lock = self.path_lock(path);
        let _guard = lock.lock().unwrap();
        let path_str = path_to_cstring(path)?;
        Ok(self.lib.is_header_encrypted(&path_str))
    }
}


fn resolve_code_page(path: &Path, encoding: NameEncoding) -> Option<CodePage> {
    match encoding {
        NameEncoding::Default => None,
        NameEncoding::CodePage { code_page } => Some(code_page),
        NameEncoding::Auto => {
            let inspection = name_encoding::inspect(path).ok().flatten()?;
            let detection = inspection.detection?;
            match detection.target {
                ChoiceTarget::CodePage(code_page) => Some(code_page),
                _ => None,
            }
        }
        _ => None,
    }
}

fn apply_name_encoding(
    path: &Path,
    reader: &ArchiveReader,
    encoding: NameEncoding,
) -> Result<(), ArchiveError> {
    let supported = reader.name_encoding_supported();
    match encoding {
        NameEncoding::Default => Ok(()),
        NameEncoding::Auto => {
            if !supported {
                return Ok(());
            }
            let Some(inspection) = name_encoding::inspect(path).ok().flatten() else {
                return Ok(());
            };
            match inspection.strategy {
                DecodingStrategy::HostDecoder => {
                    return Err(ArchiveError::UnsupportedOperation(
                        "host-side name decoding is not implemented".into(),
                    ));
                }
                DecodingStrategy::CodePage => {
                    if let Some(detection) = inspection.detection
                        && let ChoiceTarget::CodePage(cp) = detection.target
                    {
                        let _ = reader.set_code_page(cp);
                    }
                }
                _ => {}
            }
            Ok(())
        }
        NameEncoding::CodePage { code_page: cp } => {
            if !supported {
                return Ok(());
            }
            if !reader.set_code_page(cp) {
                return Err(ArchiveError::UnsupportedOperation(
                    "this format does not support filename code pages".into(),
                ));
            }
            Ok(())
        }
        _ => Err(ArchiveError::UnsupportedOperation(
            "unsupported filename encoding policy".into(),
        )),
    }
}

fn apply_editor_name_encoding(
    path: &Path,
    editor: &ArchiveEditor,
    encoding: NameEncoding,
) -> Result<(), ArchiveError> {
    match encoding {
        NameEncoding::Default => Ok(()),
        NameEncoding::Auto => {
            let Some(inspection) = name_encoding::inspect(path).ok().flatten() else {
                return Ok(());
            };
            if let Some(detection) = inspection.detection
                && let ChoiceTarget::CodePage(cp) = detection.target
            {
                editor.set_code_page(cp);
            }
            Ok(())
        }
        NameEncoding::CodePage { code_page: cp } => {
            // The editor has no format query of its own; `inspect` tells us
            // whether this is a ZIP (the only v1 format with `cp` support).
            if name_encoding::inspect(path).ok().flatten().is_some() {
                editor.set_code_page(cp);
            }
            Ok(())
        }
        _ => Err(ArchiveError::UnsupportedOperation(
            "unsupported filename encoding policy".into(),
        )),
    }
}

fn read_entries(reader: &ArchiveReader) -> Result<Vec<ArchiveEntry>, ArchiveError> {
    let raw = unsafe { bit7z_ffi::bit7z_reader_items(reader.raw_handle().as_ptr()) };
    if raw.is_null() {
        return Err(ArchiveError::OpenFailed(
            "failed to list archive items".into(),
        ));
    }
    let count = unsafe { bit7z_ffi::bit7z_item_list_count(raw) };
    let mut entries = Vec::with_capacity(count as usize);
    for i in 0..count {
        let index = unsafe { bit7z_ffi::bit7z_item_list_index(raw, i) };
        let path_c = unsafe { bit7z_ffi::bit7z_item_list_path(raw, i) };
        let path = if path_c.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(path_c).to_string_lossy().into_owned() }
        };
        let size = unsafe { bit7z_ffi::bit7z_item_list_size(raw, i) };
        let packed = unsafe { bit7z_ffi::bit7z_item_list_packed_size(raw, i) };
        let is_dir = unsafe { bit7z_ffi::bit7z_item_list_is_dir(raw, i) != 0 };
        let is_enc = unsafe { bit7z_ffi::bit7z_item_list_is_encrypted(raw, i) != 0 };
        let crc = unsafe { bit7z_ffi::bit7z_item_list_crc(raw, i) };
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();

        // Per-item deep properties, read straight from the live
        // archive by index (an item pointer handed out of
        // `items()` would dangle — it lives inside a temporary).
        let reader_ptr = reader.raw_handle().as_ptr();
        let modified = epoch_to_datetime(unsafe {
            bit7z_ffi::bit7z_item_mtime(reader_ptr, index)
        });
        let created = epoch_to_datetime(unsafe {
            bit7z_ffi::bit7z_item_ctime(reader_ptr, index)
        });
        let accessed = epoch_to_datetime(unsafe {
            bit7z_ffi::bit7z_item_atime(reader_ptr, index)
        });
        let attributes = {
            let value = unsafe { bit7z_ffi::bit7z_item_attributes(reader_ptr, index) };
            (value != 0).then_some(value)
        };
        let posix_attrib = {
            let value = unsafe { bit7z_ffi::bit7z_item_posix_attrib(reader_ptr, index) };
            (value != 0).then_some(value)
        };
        let host_os = {
            let value = unsafe { bit7z_ffi::bit7z_item_host_os(reader_ptr, index) };
            (value != 0).then_some(value)
        };
        let is_symlink =
            unsafe { bit7z_ffi::bit7z_item_is_symlink(reader_ptr, index) != 0 };
        let compression_method = {
            let mut buf = vec![0u8; 64];
            let n = unsafe {
                bit7z_ffi::bit7z_item_compression_method(
                    reader_ptr,
                    index,
                    buf.as_mut_ptr() as *mut _,
                    64,
                )
            };
            if n < 0 {
                None
            } else {
                let s = unsafe {
                    CStr::from_ptr(buf.as_ptr() as *const _)
                        .to_string_lossy()
                        .into_owned()
                };
                if s.is_empty() { None } else { Some(s) }
            }
        };
        let extension = {
            let mut buf = vec![0u8; 64];
            let n = unsafe {
                bit7z_ffi::bit7z_item_extension(reader_ptr, index, buf.as_mut_ptr() as *mut _, 64)
            };
            if n < 0 {
                None
            } else {
                let s = unsafe {
                    CStr::from_ptr(buf.as_ptr() as *const _)
                        .to_string_lossy()
                        .into_owned()
                };
                if s.is_empty() { None } else { Some(s) }
            }
        };
        let comment = read_item_string(reader_ptr, index, bit7z_ffi::bit7z_item_comment);
        let user = read_item_string(reader_ptr, index, bit7z_ffi::bit7z_item_user);
        let group = read_item_string(reader_ptr, index, bit7z_ffi::bit7z_item_group);
        let hardlink = read_item_string(reader_ptr, index, bit7z_ffi::bit7z_item_hardlink);

        entries.push(ArchiveEntry {
            index,
            name,
            path,
            size,
            packed_size: packed,
            is_directory: is_dir,
            is_encrypted: is_enc,
            is_symlink,
            crc: if unsafe { bit7z_ffi::bit7z_item_crc_defined(reader_ptr, index) != 0 } {
                Some(crc)
            } else {
                None
            },
            modified,
            created,
            accessed,
            attributes,
            posix_attrib,
            host_os,
            compression_method,
            comment,
            user,
            group,
            extension,
            hardlink,
        });
    }
    unsafe { bit7z_ffi::bit7z_item_list_free(raw) };
    Ok(entries)
}

fn epoch_to_datetime(secs: u64) -> Option<jiff::civil::DateTime> {
    let secs = i64::try_from(secs).ok()?;
    if secs <= 0 {
        return None;
    }
    let ts = jiff::Timestamp::from_second(secs).ok()?;
    let zoned = ts.to_zoned(jiff::tz::TimeZone::UTC);
    Some(zoned.datetime())
}

/// Reads one of the per-item string properties (`comment`/`user`/`group`/
/// `hardlink`) by index. A negative return or an empty string means the
/// property is absent for this entry.
fn read_item_string(
    reader_ptr: *mut std::ffi::c_void,
    index: u32,
    get: unsafe extern "C" fn(*mut std::ffi::c_void, u32, *mut std::ffi::c_char, u32) -> i32,
) -> Option<String> {
    let mut buf = vec![0u8; 256];
    let n = unsafe { get(reader_ptr, index, buf.as_mut_ptr() as *mut _, 256) };
    if n < 0 {
        return None;
    }
    let s = unsafe { CStr::from_ptr(buf.as_ptr() as *const _).to_string_lossy().into_owned() };
    (!s.is_empty()).then_some(s)
}

#[cfg(test)]
mod lock_key_tests {
    use super::{lock_key, normalize_lock_key};
    use std::path::Path;

    #[test]
    fn verbatim_drive_prefix_and_case_fold_share_one_key() {
        assert_eq!(
            normalize_lock_key(Path::new(r"\\?\C:\Temp\Ärger.7z")),
            normalize_lock_key(Path::new(r"c:\temp\ärger.7z"))
        );
    }

    #[test]
    fn verbatim_unc_prefix_shares_the_plain_unc_key() {
        assert_eq!(
            normalize_lock_key(Path::new(r"\\?\UNC\Server\Share\Ärger.7z")),
            normalize_lock_key(Path::new(r"\\Server\Share\ärger.7z"))
        );
    }

    #[test]
    fn lock_key_folds_case_for_targets_that_do_not_exist_yet() {
        let stem = format!("bit7z-lock-key-{}", std::process::id());
        let a = std::env::temp_dir().join(stem.clone()).join("Ärger.7z");
        let b = std::env::temp_dir().join(stem).join("ärger.7z");
        assert_eq!(lock_key(&a), lock_key(&b));
    }

    #[test]
    fn existing_file_spellings_share_one_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Ärger.7z");
        std::fs::write(&path, b"x").unwrap();
        let other_case = dir.path().join("ärger.7z");
        assert_eq!(lock_key(&path), lock_key(&other_case));
    }
}

//! Integration tests against the real bit7z C++ engine.
//!
//! These tests require the 7-Zip DLL (7zip.dll from vcpkg) to be
//! discoverable via `VCPKG_ROOT`; they are skipped otherwise.

use bit7z_rs::{ArchiveEngine, Bit7zEngine, CompressOptions, NameEncoding, WriterFormat};
use std::sync::{Arc, Mutex, OnceLock};

/// The engine serializes operations per archive file and runs different
/// archives concurrently (see `engine_concurrency.rs` for the contract);
/// `cargo test --workspace` still runs the integration-test binaries of
/// different crates as separate processes, so hold a cross-process file
/// lock (plus the in-process mutex for same-binary parallelism) for the
/// whole body of every engine-using test — belt-and-braces so the many
/// test binaries never interleave real engine work with each other.
fn engine_lock() -> Arc<Mutex<()>> {
    static LOCK: OnceLock<Arc<Mutex<()>>> = OnceLock::new();
    LOCK.get_or_init(|| Arc::new(Mutex::new(()))).clone()
}

fn engine_process_lock() -> std::fs::File {
    let path = std::env::temp_dir().join("bit7z-engine-tests.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .expect("create engine lock file");
    file.lock().expect("lock engine file");
    file
}

fn engine() -> Option<Bit7zEngine> {
    let dll = bit7z_rs::locate_dll()?;
    Bit7zEngine::new(Some(dll.as_path())).ok()
}

#[test]
fn roundtrip_7z_with_chinese_names() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // Source files (including a Chinese file name and nested content).
    let src_dir = dir.path().join("src");
    std::fs::create_dir_all(&src_dir).unwrap();
    let chinese = src_dir.join("中文 文件.txt");
    std::fs::write(&chinese, "hello 中文 content\nline2").unwrap();
    let plain = src_dir.join("plain.txt");
    std::fs::write(&plain, "plain content").unwrap();

    let archive = dir.path().join("test.7z");
    engine
        .compress(
            &[chinese.clone(), plain.clone()],
            &archive,
            &CompressOptions::default(),
        )
        .expect("compress");

    // List and verify entries.
    let entries = engine.list(&archive, None, NameEncoding::Auto).expect("list").entries;
    assert_eq!(entries.len(), 2);
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert!(names.contains(&"中文 文件.txt"), "names: {names:?}");
    assert!(names.contains(&"plain.txt"), "names: {names:?}");
    let chinese_entry = entries.iter().find(|e| e.name == "中文 文件.txt").unwrap();
    assert_eq!(chinese_entry.size, "hello 中文 content\nline2".len() as u64);
    assert!(!chinese_entry.is_directory);

    // Extract and verify contents.
    let dest = dir.path().join("out");
    std::fs::create_dir_all(&dest).unwrap();
    let indices: Vec<u32> = entries.iter().map(|e| e.index).collect();
    engine
        .extract(
            &archive,
            &indices,
            &dest,
            None,
            &bit7z_rs::ExtractOptions {
                overwrite: bit7z_rs::OverwriteMode::Overwrite,
                ..Default::default()
            },
        )
        .expect("extract");
    let extracted = dest.join("中文 文件.txt");
    assert_eq!(
        std::fs::read_to_string(&extracted).unwrap(),
        "hello 中文 content\nline2"
    );
    assert_eq!(
        std::fs::read_to_string(dest.join("plain.txt")).unwrap(),
        "plain content"
    );
}

#[test]
fn roundtrip_zip() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("data.bin");
    std::fs::write(&src, vec![0u8; 4096]).unwrap();

    let archive = dir.path().join("test.zip");
    let mut options = CompressOptions::default();
    options.format = WriterFormat::Zip;
    engine
        .compress(&[src.clone()], &archive, &options)
        .expect("compress zip");

    let entries = engine.list(&archive, None, NameEncoding::Auto).expect("list zip").entries;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "data.bin");

    let dest = dir.path().join("out");
    std::fs::create_dir_all(&dest).unwrap();
    engine
        .extract(
            &archive,
            &[entries[0].index],
            &dest,
            None,
            &bit7z_rs::ExtractOptions {
                overwrite: bit7z_rs::OverwriteMode::Overwrite,
                ..Default::default()
            },
        )
        .expect("extract zip");
    assert_eq!(
        std::fs::read(dest.join("data.bin")).unwrap(),
        vec![0u8; 4096]
    );
}

#[test]
fn extract_to_buffer() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("mem.txt");
    std::fs::write(&src, b"buffer content").unwrap();
    let archive = dir.path().join("mem.7z");
    engine
        .compress(&[src], &archive, &CompressOptions::default())
        .expect("compress");
    let entries = engine.list(&archive, None, NameEncoding::Auto).unwrap().entries;
    let bytes = engine
        .extract_to_buffer(&archive, entries[0].index, None)
        .expect("buffer");
    assert_eq!(bytes, b"buffer content");
}

#[test]
fn update_add_delete_rename() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.txt");
    std::fs::write(&a, "aaa").unwrap();
    let b = dir.path().join("b.txt");
    std::fs::write(&b, "bbb").unwrap();
    let archive = dir.path().join("edit.7z");
    engine
        .compress(
            &[a.clone(), b.clone()],
            &archive,
            &CompressOptions::default(),
        )
        .expect("compress");

    let entries = engine.list(&archive, None, NameEncoding::Auto).unwrap().entries;
    assert_eq!(entries.len(), 2);
    let a_entry = entries.iter().find(|e| e.name == "a.txt").unwrap();
    let b_entry = entries.iter().find(|e| e.name == "b.txt").unwrap();

    // Delete a.txt, rename b.txt -> c.txt, add new.txt.
    let new = dir.path().join("new.txt");
    std::fs::write(&new, "new content").unwrap();
    let ops = vec![
        bit7z_rs::EngineOp::Delete {
            archive_index: a_entry.index,
        },
        bit7z_rs::EngineOp::Rename {
            archive_index: b_entry.index,
            new_path: "c.txt".into(),
        },
        bit7z_rs::EngineOp::Add {
            fs_path: new.clone(),
            archive_path: "new.txt".into(),
        },
    ];
    engine.update(&archive, &ops, None, NameEncoding::Auto).expect("update");

    let after = engine.list(&archive, None, NameEncoding::Auto).unwrap().entries;
    let names: Vec<&str> = after.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names.len(), 2, "names: {names:?}");
    assert!(names.contains(&"c.txt"), "names: {names:?}");
    assert!(names.contains(&"new.txt"), "names: {names:?}");
}

#[test]
fn password_protected_roundtrip() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("secret.txt");
    std::fs::write(&src, "top secret").unwrap();
    let archive = dir.path().join("secret.7z");
    let mut options = CompressOptions::default();
    options.password = Some("hunter2".into());
    options.encrypt_headers = true;
    engine
        .compress(&[src], &archive, &options)
        .expect("compress");

    // Header encryption should be detectable without a password.
    assert!(engine.is_header_encrypted(&archive).unwrap());
    assert!(engine.is_encrypted(&archive).unwrap());

    // Listing requires the password.
    let pw = bit7z_rs::password::Password::new("hunter2");
    let entries = engine
        .list(&archive, Some(&pw), NameEncoding::Auto)
        .expect("list with password")
        .entries;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "secret.txt");
}

#[test]
fn header_encrypted_open_without_password_classifies_wrong_password() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("secret.txt");
    std::fs::write(&src, "top secret").unwrap();
    let archive = dir.path().join("secret-header.7z");
    let mut options = CompressOptions::default();
    options.password = Some("hunter2".into());
    options.encrypt_headers = true;
    engine
        .compress(&[src], &archive, &options)
        .expect("compress");

    // Opening without a password must surface the password signal, not a
    // generic open failure: the document layer offers the password retry
    // only on WrongPassword (ADR-0004 决定 2, Q5).
    let error = engine
        .list(&archive, None, bit7z_rs::NameEncoding::Auto)
        .err()
        .expect("list without password must fail");
    assert!(
        matches!(error, bit7z_rs::ArchiveError::WrongPassword),
        "got: {error:?}"
    );
}

#[test]
fn content_encrypted_extract_without_password_classifies_wrong_password() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("secret.txt");
    std::fs::write(&src, "top secret").unwrap();
    let archive = dir.path().join("secret-content.7z");
    // Header encryption OFF: the archive opens without a password, only the
    // content is encrypted - the common case the open-time classification
    // cannot see.
    let mut options = CompressOptions::default();
    options.password = Some("hunter2".into());
    options.encrypt_headers = false;
    engine
        .compress(&[src], &archive, &options)
        .expect("compress");

    assert!(!engine.is_header_encrypted(&archive).unwrap());

    // Listing works without a password (headers are plaintext).
    let entries = engine.list(&archive, None, NameEncoding::Auto).expect("list").entries;
    assert_eq!(entries.len(), 1);

    // Extraction must classify the failure as WrongPassword, not Engine, so
    // the UI prompts for a password instead of reporting a generic failure.
    let dest = dir.path().join("out");
    let options = bit7z_rs::ExtractOptions {
        overwrite: bit7z_rs::OverwriteMode::Overwrite,
        ..Default::default()
    };
    let error = engine
        .extract(&archive, &[entries[0].index], &dest, None, &options)
        .expect_err("extract without password must fail");
    assert!(matches!(error, bit7z_rs::ArchiveError::WrongPassword));
}

#[test]
fn extract_empty_file_to_buffer() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("empty.bin");
    std::fs::write(&src, b"").unwrap();
    let archive = dir.path().join("empty.7z");
    engine
        .compress(&[src], &archive, &CompressOptions::default())
        .expect("compress");
    let entries = engine.list(&archive, None, NameEncoding::Auto).unwrap().entries;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].size, 0);
    let bytes = engine
        .extract_to_buffer(&archive, entries[0].index, None)
        .expect("buffer");
    assert!(bytes.is_empty());
}

#[test]
fn auto_rename_keeps_existing_file() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("a.txt");
    std::fs::write(&src, "NEW").unwrap();
    let archive = dir.path().join("rename.7z");
    engine
        .compress(&[src], &archive, &CompressOptions::default())
        .expect("compress");
    let index = engine.list(&archive, None, NameEncoding::Auto).unwrap().entries[0].index;
    let dest = dir.path().join("out");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("a.txt"), "OLD").unwrap();

    let progress =
        std::sync::Arc::new(|_: u64, _: u64| {}) as std::sync::Arc<dyn Fn(u64, u64) + Send + Sync>;
    let file = std::sync::Arc::new(|_: &str| {}) as std::sync::Arc<dyn Fn(&str) + Send + Sync>;
    engine
        .extract(
            &archive,
            &[index],
            &dest,
            None,
            &bit7z_rs::ExtractOptions {
                overwrite: bit7z_rs::OverwriteMode::AutoRename,
                progress: Some(progress),
                file: Some(file),
                ..Default::default()
            },
        )
        .expect("auto rename extract");
    assert_eq!(std::fs::read_to_string(dest.join("a.txt")).unwrap(), "OLD");
    assert_eq!(
        std::fs::read_to_string(dest.join("a (1).txt")).unwrap(),
        "NEW"
    );
}

/// Rewrites a ZIP's end-of-central-directory record to carry `comment`
/// (7-Zip's writer has no comment switch; the EOCD is the last record, so
/// extending its tail is a valid surgery).
fn append_zip_comment(path: &std::path::Path, comment: &str) {
    let bytes = std::fs::read(path).unwrap();
    let sig = b"PK\x05\x06";
    let pos = bytes
        .windows(4)
        .rposition(|window| window == sig)
        .expect("EOCD signature");
    let comment = comment.as_bytes();
    assert!(comment.len() <= u16::MAX as usize);
    let mut out = bytes[..pos + 20].to_vec();
    out.extend_from_slice(&(comment.len() as u16).to_le_bytes());
    out.extend_from_slice(comment);
    std::fs::write(path, out).unwrap();
}

#[test]
fn archive_comment_roundtrip() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("file.txt");
    std::fs::write(&src, b"commented").unwrap();
    let archive = dir.path().join("comment.zip");
    let mut options = CompressOptions::default();
    options.format = WriterFormat::Zip;
    engine
        .compress(&[src], &archive, &options)
        .expect("compress zip");

    // A fresh ZIP carries no comment.
    assert_eq!(engine.archive_comment(&archive, None).unwrap(), None);

    append_zip_comment(&archive, "Created by the Bit7zFM test suite");
    assert_eq!(
        engine.archive_comment(&archive, None).unwrap().as_deref(),
        Some("Created by the Bit7zFM test suite")
    );

    // The surgery left a valid archive behind.
    let entries = engine.list(&archive, None, NameEncoding::Auto).expect("list after comment").entries;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "file.txt");

    // 7z has no archive-comment property: reading yields None, not an error.
    let sevenzip = dir.path().join("plain.7z");
    engine
        .compress(
            &[dir.path().join("file.txt")],
            &sevenzip,
            &CompressOptions::default(),
        )
        .expect("compress 7z");
    assert_eq!(engine.archive_comment(&sevenzip, None).unwrap(), None);
}

// Regression: item properties (mtime/attributes/method) used to read empty
// because the FFI handed Rust a `BitArchiveItem*` into a temporary vector —
// every property read through it was use-after-free.
#[test]
fn listed_entries_carry_mtimes_attributes_and_method() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("doc.txt");
    std::fs::write(&src, "property body").unwrap();
    let archive = dir.path().join("props.7z");
    engine
        .compress(&[src], &archive, &CompressOptions::default())
        .expect("compress");

    let entries = engine.list(&archive, None, NameEncoding::Auto).expect("list").entries;
    let entry = entries
        .iter()
        .find(|e| e.name == "doc.txt")
        .expect("file entry listed");

    let mtime = entry
        .modified
        .expect("mtime must be stored (writer) and read (reader)");
    assert!(
        mtime.year() >= 2024,
        "mtime should be near the current date, got {mtime}"
    );

    let attributes = entry.attributes.expect("windows attributes present");
    assert_ne!(attributes, 0, "a fresh file carries the archive bit");

    let method = entry
        .compression_method
        .as_deref()
        .expect("7z stores a per-item method");
    assert!(!method.is_empty(), "method string must be non-empty");
}


fn gbk(value: &str) -> Vec<u8> {
    encoding_rs::GBK.encode(value).0.into_owned()
}

/// Minimal stored ZIP with raw (non-UTF-8-flagged) names.
fn legacy_zip_bytes(entries: &[(Vec<u8>, bool)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, utf8) in entries {
        let offset = out.len() as u32;
        let flags: u16 = if *utf8 { 0x0800 } else { 0 };
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);

        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&flags.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
fn legacy_gbk_zip_detects_extracts_and_rewrites() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let source_names = [
        "中文文件一.txt",
        "中文文件二.txt",
        "项目计划说明.pdf",
        "第一季度报告.xlsx",
        "目录中的资料.doc",
    ];
    let entries: Vec<(Vec<u8>, bool)> = source_names
        .iter()
        .map(|name| (gbk(name), false))
        .collect();
    let archive = dir.path().join("legacy.zip");
    std::fs::write(&archive, legacy_zip_bytes(&entries)).unwrap();

    let listing = engine
        .list(&archive, None, bit7z_rs::NameEncoding::Auto)
        .expect("list legacy zip");
    let names: Vec<&str> = listing.entries.iter().map(|entry| entry.name.as_str()).collect();
    assert!(names.contains(&"中文文件一.txt"), "names: {names:?}");
    let decoding = listing.decoding.expect("decoding metadata");
    assert_eq!(
        decoding.code_page.map(|cp| cp.value()),
        Some(936),
        "decoding: {decoding:?}"
    );
    assert!(matches!(
        decoding.source,
        bit7z_rs::DecodingSource::Detected { .. }
    ));

    let indices: Vec<u32> = listing.entries.iter().map(|entry| entry.index).collect();
    let dest = dir.path().join("out");
    std::fs::create_dir_all(&dest).unwrap();
    engine
        .extract(
            &archive,
            &indices,
            &dest,
            None,
            &bit7z_rs::ExtractOptions {
                overwrite: bit7z_rs::OverwriteMode::Overwrite,
                name_encoding: bit7z_rs::NameEncoding::code_page(bit7z_rs::CodePage(936)),
                ..Default::default()
            },
        )
        .expect("extract legacy zip");
    assert!(dest.join("中文文件一.txt").is_file());

    let preview = engine
        .preview_names(
            &archive,
            None,
            bit7z_rs::NameEncoding::code_page(bit7z_rs::CodePage(936)),
            5,
        )
        .expect("preview");
    assert!(
        preview.iter().any(|name| name.contains("中文")),
        "preview: {preview:?}"
    );

    let wrong_preview = engine
        .preview_names(
            &archive,
            None,
            bit7z_rs::NameEncoding::code_page(bit7z_rs::CodePage(65001)),
            5,
        )
        .expect("wrong-cp preview");
    assert_ne!(
        preview, wrong_preview,
        "preview must follow the selected code page"
    );

    let first = engine
        .name_fingerprint(&archive)
        .expect("fingerprint")
        .expect("zip fingerprint");
    let second = engine
        .name_fingerprint(&archive)
        .expect("fingerprint")
        .expect("zip fingerprint");
    assert_eq!(first, second);

    engine
        .update(
            &archive,
            &[bit7z_rs::EngineOp::Delete { archive_index: 0 }],
            None,
            bit7z_rs::NameEncoding::code_page(bit7z_rs::CodePage(936)),
        )
        .expect("delete under the selected code page");

    let after = engine
        .list(
            &archive,
            None,
            bit7z_rs::NameEncoding::code_page(bit7z_rs::CodePage(936)),
        )
        .expect("list after update");
    let after_names: Vec<&str> = after.entries.iter().map(|entry| entry.name.as_str()).collect();
    assert!(
        after_names.contains(&"中文文件二.txt"),
        "names after rewrite: {after_names:?}"
    );

    // The update-mode writer copies the unchanged legacy entries through a
    // second handle; it must carry the same code page or those names get
    // re-encoded during the add.
    let added = dir.path().join("added.txt");
    std::fs::write(&added, b"added").unwrap();
    engine
        .update(
            &archive,
            &[bit7z_rs::EngineOp::Add {
                fs_path: added,
                archive_path: "新增文件.txt".into(),
            }],
            None,
            bit7z_rs::NameEncoding::code_page(bit7z_rs::CodePage(936)),
        )
        .expect("add under the selected code page");

    let after_add = engine
        .list(
            &archive,
            None,
            bit7z_rs::NameEncoding::code_page(bit7z_rs::CodePage(936)),
        )
        .expect("list after add");
    let after_add_names: Vec<&str> = after_add
        .entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert!(
        after_add_names.contains(&"中文文件二.txt"),
        "legacy names changed after add: {after_add_names:?}"
    );
    assert!(
        after_add_names.contains(&"新增文件.txt"),
        "new name missing after add: {after_add_names:?}"
    );
}


#[test]
fn preview_samples_legacy_entries_in_a_mixed_zip() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut entries: Vec<(Vec<u8>, bool)> = (0..5)
        .map(|index| (format!("已标记-{index}.txt").into_bytes(), true))
        .collect();
    for name in [
        "中文文件一.txt",
        "中文文件二.txt",
        "项目计划说明.pdf",
        "第一季度报告.xlsx",
        "目录中的资料.doc",
    ] {
        entries.push((gbk(name), false));
    }
    let archive = dir.path().join("mixed.zip");
    std::fs::write(&archive, legacy_zip_bytes(&entries)).unwrap();

    let preview = engine
        .preview_names(
            &archive,
            None,
            bit7z_rs::NameEncoding::code_page(bit7z_rs::CodePage(936)),
            5,
        )
        .expect("preview 936");
    assert!(
        preview.iter().any(|name| name.contains("中文")),
        "preview should sample the legacy entries: {preview:?}"
    );
    assert!(
        !preview.iter().any(|name| name.contains("已标记")),
        "authoritative entries are not useful preview samples: {preview:?}"
    );

    let wrong = engine
        .preview_names(
            &archive,
            None,
            bit7z_rs::NameEncoding::code_page(bit7z_rs::CodePage(65001)),
            5,
        )
        .expect("preview 65001");
    assert_ne!(preview, wrong, "legacy preview must follow the code page");
}

//! Concurrency contract of the engine across *different* archives, at the
//! `Bit7zEngine` public API.
//!
//! The manager can have several documents open, each with tasks of its own;
//! the engine must let independent archives proceed independently while
//! keeping operations on the *same* archive serialized. A task parked
//! inside the engine (an extraction awaiting an overwrite answer,
//! ADR-0003 决定 11) is the sharpest deterministic probe: whatever blocks
//! behind it blocks behind *any* in-flight operation.
//!
//! Defect contracts (red while the engine holds one global lock for the
//! whole of every operation):
//! - parked / in-flight op on archive A must not block any op on archive B;
//! - quick ops (list, preview buffer) on B must stay responsive;
//! - two parked extracts on two archives must coexist and resolve.
//!
//! Safety envelope (green today, must stay green after any locking change):
//! - concurrent updates to the same archive serialize without corruption;
//! - parallel roundtrips on distinct archives produce correct results.
//!
//! Requires the 7-Zip DLL (7zip.dll from vcpkg); skipped otherwise.

use bit7z_rs::{
    ArchiveEngine, ArchiveError, Bit7zEngine, CompressOptions, EngineOp, ExtractOptions,
    NameEncoding, OverwriteMode,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, SyncSender, channel, sync_channel};
use std::sync::{Arc};
use std::thread::JoinHandle;
use std::time::Duration;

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

fn write_file(path: &Path, content: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// Compress a single file into a one-entry 7z archive (entry path is the
/// file name itself, no parent-directory prefix).
fn make_archive(engine: &Bit7zEngine, dir: &Path, name: &str, content: &[u8]) -> (PathBuf, PathBuf) {
    let src = dir.join(format!("{name}.txt"));
    write_file(&src, content);
    let archive = dir.join(format!("{name}.7z"));
    engine
        .compress(
            std::slice::from_ref(&src),
            &archive,
            &CompressOptions {
                format: bit7z_rs::WriterFormat::SevenZip,
                ..Default::default()
            },
        )
        .expect("compress fixture archive");
    (archive, src)
}

/// Spawn an extraction parked on its overwrite question: the destination
/// holds a colliding file, Ask mode fires the conflict callback and blocks
/// until an answer is sent. Returns the join handle, the conflict path
/// channel and the answer sender.
fn spawn_parked_extract(
    engine: &Arc<Bit7zEngine>,
    archive: &Path,
    dest: &Path,
) -> (JoinHandle<Result<(), ArchiveError>>, Receiver<String>, SyncSender<bool>) {
    let (conflict_tx, conflict_rx) = channel::<String>();
    let (answer_tx, answer_rx) = sync_channel::<bool>(1);
    let answer_rx = std::sync::Mutex::new(answer_rx);
    let on_conflict = Arc::new(move |path: &str| -> bool {
        let _ = conflict_tx.send(path.to_string());
        answer_rx.lock().unwrap().recv().unwrap_or(false)
    });
    let indices: Vec<u32> = engine
        .list(archive, None, NameEncoding::Default)
        .expect("list fixture archive")
        .entries
        .iter()
        .map(|e| e.index)
        .collect();
    let engine = engine.clone();
    let archive = archive.to_path_buf();
    let dest = dest.to_path_buf();
    let handle = std::thread::spawn(move || {
        let options = ExtractOptions {
            overwrite: OverwriteMode::Ask,
            cancel: Some(Arc::new(AtomicBool::new(false))),
            on_conflict: Some(on_conflict),
            ..Default::default()
        };
        engine.extract(&archive, &indices, &dest, None, &options)
    });
    (handle, conflict_rx, answer_tx)
}

/// While an extraction of archive A is parked on its overwrite question,
/// an integrity test of archive B must still complete.
#[test]
fn parked_operation_on_one_archive_does_not_block_another_archive() {
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let (archive_a, _) = make_archive(&engine, dir.path(), "a", b"archive a payload");
    let (archive_b, _) = make_archive(&engine, dir.path(), "b", b"archive b payload");

    let dest_a = dir.path().join("dest_a");
    write_file(&dest_a.join("a.txt"), b"existing file");
    let engine = Arc::new(engine);
    let (handle_a, conflict_rx, answer_tx) = spawn_parked_extract(&engine, &archive_a, &dest_a);
    let conflict = conflict_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("extraction A never reached its overwrite conflict");

    let engine_b = engine.clone();
    let archive_b = archive_b.clone();
    let handle_b = std::thread::spawn(move || engine_b.test(&archive_b, None));
    let b_result = recv_join_with_timeout(handle_b, Duration::from_secs(5));
    assert!(
        b_result.is_some(),
        "test of archive B did not complete within 5s while extraction of \
         archive A is parked on its overwrite question (path: {conflict}) — \
         the engine serializes different archives behind one global lock"
    );
    b_result.unwrap().expect("test of archive B succeeded");

    let _ = answer_tx.send(false);
    handle_a.join().unwrap().expect("extraction A (skip)");
}

/// While an extraction of archive A is parked, the *quick* operations of
/// another document — listing and previewing a single entry — must stay
/// responsive; they are on the UI path of every open document.
#[test]
fn quick_operations_on_another_archive_respond_while_one_is_parked() {
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let (archive_a, _) = make_archive(&engine, dir.path(), "a", b"archive a payload");
    let (archive_b, src_b) = make_archive(&engine, dir.path(), "b", b"archive b payload");

    let dest_a = dir.path().join("dest_a");
    write_file(&dest_a.join("a.txt"), b"existing file");
    let engine = Arc::new(engine);
    let (handle_a, conflict_rx, answer_tx) = spawn_parked_extract(&engine, &archive_a, &dest_a);
    let conflict = conflict_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("extraction A never reached its overwrite conflict");

    let engine_b = engine.clone();
    let list_archive = archive_b.clone();
    let handle_list =
        std::thread::spawn(move || engine_b.list(&list_archive, None, NameEncoding::Default));
    let listed = recv_join_with_timeout(handle_list, Duration::from_secs(5));
    assert!(
        listed.is_some(),
        "list of archive B did not complete within 5s while extraction of \
         archive A is parked (path: {conflict}) — quick ops of other \
         documents are stuck behind the parked task"
    );
    let entries = listed.unwrap().expect("list of archive B").entries;
    assert_eq!(entries.len(), 1);

    let engine_b = engine.clone();
    let archive_b = archive_b.clone();
    let index = entries[0].index;
    let handle_preview = std::thread::spawn(move || engine_b.extract_to_buffer(&archive_b, index, None));
    let preview = recv_join_with_timeout(handle_preview, Duration::from_secs(5));
    assert!(
        preview.is_some(),
        "preview (extract_to_buffer) of archive B did not complete within 5s \
         while extraction of archive A is parked (path: {conflict})"
    );
    assert_eq!(preview.unwrap().unwrap(), b"archive b payload");
    assert_eq!(std::fs::read(&src_b).unwrap(), b"archive b payload");

    let _ = answer_tx.send(false);
    handle_a.join().unwrap().expect("extraction A (skip)");
}

/// Two documents can each have an extraction parked on an overwrite
/// question at the same time; answering one must neither wedge nor un-park
/// the other.
#[test]
fn two_parked_extracts_coexist_and_resolve_independently() {
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let (archive_1, _) = make_archive(&engine, dir.path(), "one", b"payload one");
    let (archive_2, _) = make_archive(&engine, dir.path(), "two", b"payload two");

    let dest_1 = dir.path().join("dest_1");
    write_file(&dest_1.join("one.txt"), b"existing");
    let dest_2 = dir.path().join("dest_2");
    write_file(&dest_2.join("two.txt"), b"existing");

    let engine = Arc::new(engine);
    let (handle_1, conflict_1, answer_1) = spawn_parked_extract(&engine, &archive_1, &dest_1);
    let (handle_2, conflict_2, answer_2) = spawn_parked_extract(&engine, &archive_2, &dest_2);
    let conflict_1 = conflict_1
        .recv_timeout(Duration::from_secs(10))
        .expect("extraction 1 never reached its overwrite conflict");
    let conflict_2 = conflict_2
        .recv_timeout(Duration::from_secs(10))
        .expect("extraction 2 never reached its overwrite conflict — a \
         parked extract on one archive prevents another extract from even \
         starting");

    // Resolve the first; it must finish while the second stays parked.
    let _ = answer_1.send(false);
    let result_1 = recv_join_with_timeout(handle_1, Duration::from_secs(5));
    assert!(
        result_1.is_some(),
        "answering the first conflict did not release extraction 1 ({conflict_1})"
    );
    result_1.unwrap().expect("extraction 1 (skip)");

    // The second is still parked: no answer has been sent, and its thread
    // must not have finished.
    assert!(
        !handle_2.is_finished(),
        "extraction 2 finished without its overwrite question being answered \
         ({conflict_2})"
    );
    let _ = answer_2.send(false);
    handle_2.join().unwrap().expect("extraction 2 (skip)");
}

/// Safety envelope: several updates to the *same* archive from different
/// threads must serialize (not corrupt). Green today via the global lock;
/// any locking rework must keep it green.
#[test]
fn concurrent_updates_to_same_archive_serialize_without_corruption() {
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let (archive, _) = make_archive(&engine, dir.path(), "shared", b"original payload");
    let engine = Arc::new(engine);

    let writers: Vec<String> = (0..3).map(|k| format!("added-{k}")).collect();
    let mut handles = Vec::new();
    for name in &writers {
        let engine = engine.clone();
        let archive = archive.clone();
        let fs_file = dir.path().join(format!("{name}.txt"));
        write_file(&fs_file, name.as_bytes());
        let archive_path = format!("{name}.txt");
        handles.push(std::thread::spawn(move || {
            let ops = vec![EngineOp::Add {
                fs_path: fs_file,
                archive_path,
            }];
            engine.update(&archive, &ops, None, NameEncoding::Default)
        }));
    }
    for handle in handles {
        handle.join().unwrap().expect("update op");
    }

    let entries = engine
        .list(&archive, None, NameEncoding::Default)
        .expect("list after updates")
        .entries;
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    for name in &writers {
        assert!(
            names.contains(&format!("{name}.txt").as_str()),
            "added entry {name}.txt missing after concurrent updates: {names:?}"
        );
    }
    let result = engine.test(&archive, None).expect("test after updates");
    assert!(result.all_ok, "archive corrupted by concurrent updates");
}

/// Safety envelope: parallel compress→list→extract roundtrips on distinct
/// archives must each produce correct results. Green today (serialized);
/// this is the empirical proof that the bit7z C++ layer tolerates
/// concurrent independent operations — it must stay green after any
/// locking rework.
#[test]
fn parallel_roundtrips_on_distinct_archives_stay_correct() {
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let engine = Arc::new(engine);

    let mut handles = Vec::new();
    for k in 0..4 {
        let engine = engine.clone();
        let dir = dir.path().to_path_buf();
        handles.push(std::thread::spawn(move || {
            let content = format!("roundtrip payload thread {k}");
            let src = dir.join(format!("src-{k}.txt"));
            write_file(&src, content.as_bytes());
            let archive = dir.join(format!("rt-{k}.7z"));
            engine
                .compress(
                    &[src],
                    &archive,
                    &CompressOptions {
                        format: bit7z_rs::WriterFormat::SevenZip,
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())?;
            let entries = engine
                .list(&archive, None, NameEncoding::Default)
                .map_err(|e| e.to_string())?
                .entries;
            if entries.len() != 1 || entries[0].name != format!("src-{k}.txt") {
                return Err(format!(
                    "thread {k}: unexpected entries {:?}",
                    entries.iter().map(|e| &e.name).collect::<Vec<_>>()
                ));
            }
            let index = entries[0].index;
            let out = dir.join(format!("out-{k}"));
            let options = ExtractOptions {
                overwrite: OverwriteMode::Overwrite,
                ..Default::default()
            };
            engine
                .extract(&archive, &[index], &out, None, &options)
                .map_err(|e| e.to_string())?;
            let got = std::fs::read(out.join(format!("src-{k}.txt"))).map_err(|e| e.to_string())?;
            if got != content.as_bytes() {
                return Err(format!("thread {k}: extracted content mismatch"));
            }
            Ok(())
        }));
    }
    for (k, handle) in handles.into_iter().enumerate() {
        handle
            .join()
            .unwrap()
            .unwrap_or_else(|e| panic!("roundtrip {k} failed: {e}"));
    }
}

fn recv_join_with_timeout<T: Send + 'static>(
    handle: JoinHandle<T>,
    timeout: Duration,
) -> Option<T> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let value = handle.join().ok();
        let _ = tx.send(value);
    });
    rx.recv_timeout(timeout).ok().flatten()
}

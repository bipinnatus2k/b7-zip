//! Full-workflow integration tests: open archive -> extract entry to temp
//! working dir -> edit the file -> watcher picks it up -> overlay marks it
//! dirty -> changeset -> commit back -> reopen and verify.

use bit7z_rs::{ArchiveEngine, Bit7zEngine, CompressOptions, NameEncoding};
use fs_watcher::{FsEvent, FsEventAction};
use session::{ArchiveSession, SessionStore};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

/// The bit7z C++ layer is single-threaded across *all* engine instances,
/// and `cargo test --workspace` runs the integration-test binaries of
/// different crates as separate processes. Hold a cross-process file lock
/// (plus the in-process mutex for same-binary parallelism) for the whole
/// body of every engine-using test.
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

fn engine() -> Option<Arc<dyn ArchiveEngine>> {
    let dll = bit7z_rs::locate_dll()?;
    Some(Arc::new(Bit7zEngine::new(Some(dll.as_path())).ok()?))
}

fn make_archive(dir: &std::path::Path, engine: &Arc<dyn ArchiveEngine>) -> PathBuf {
    let src = dir.join("doc.txt");
    std::fs::write(&src, "original content\n").unwrap();
    let archive = dir.join("work.7z");
    engine
        .compress(&[src], &archive, &CompressOptions::default())
        .expect("compress");
    archive
}

#[test]
fn edit_and_commit_workflow() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    temp::register_temp_root(dir.path().join("temp")).unwrap();
    let archive = make_archive(dir.path(), &engine);

    // 1. Open the archive: overlay contains the entry.
    let mut session = ArchiveSession::open(101, engine.clone(), &archive, None, NameEncoding::Auto).expect("open");
    assert_eq!(session.overlay().base().len(), 2); // root + doc.txt
    assert!(!session.has_changes());

    // 2. Lazily extract the entry into the temp working dir.
    let entry_index = session
        .overlay()
        .base()
        .nodes()
        .values()
        .find(|n| n.name == "doc.txt")
        .unwrap()
        .archive_index()
        .unwrap();
    let extracted = session.extract_to_workdir(entry_index).expect("extract to workdir");
    assert!(extracted.exists());
    assert_eq!(std::fs::read_to_string(&extracted).unwrap(), "original content\n");

    // 3. The user edits the file and saves.
    std::fs::write(&extracted, "EDITED CONTENT\n").unwrap();

    // 4. A watcher/fs event arrives; the overlay marks the node dirty.
    session.apply_event(&FsEvent {
        kind: FsEventAction::Modify,
        path: extracted.clone(),
    });
    assert!(session.has_changes());
    let changeset = session.changeset();
    assert_eq!(changeset.modifications.len(), 1);
    assert_eq!(changeset.modifications[0].archive_index, entry_index);
    assert_eq!(changeset.modifications[0].archive_path, "doc.txt");

    // 5. Commit the change back to the archive.
    session.commit().expect("commit");
    assert!(!session.has_changes());

    // 6. Reopen and verify the new content.
    let fresh = ArchiveSession::open(102, engine.clone(), &archive, None, NameEncoding::Auto).expect("reopen");
    let fresh_index = fresh
        .overlay()
        .base()
        .nodes()
        .values()
        .find(|n| n.name == "doc.txt")
        .unwrap()
        .archive_index()
        .unwrap();
    let bytes = engine.extract_to_buffer(&archive, fresh_index, None).expect("buffer");
    assert_eq!(String::from_utf8_lossy(&bytes), "EDITED CONTENT\n");
}

#[test]
fn add_and_delete_via_session() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    temp::register_temp_root(dir.path().join("temp2")).unwrap();
    let archive = make_archive(dir.path(), &engine);
    let mut session = ArchiveSession::open(201, engine.clone(), &archive, None, NameEncoding::Auto).expect("open");

    // Add a new file into the working dir and sync it into the overlay.
    let new_file = session.work_dir().join("new.txt");
    std::fs::write(&new_file, "brand new").unwrap();
    session.apply_event(&FsEvent {
        kind: FsEventAction::Create,
        path: new_file.clone(),
    });
    let changeset = session.changeset();
    assert_eq!(changeset.additions.len(), 1);
    assert_eq!(changeset.additions[0].archive_path, "new.txt");

    // Delete the existing entry.
    let doc_index = session
        .overlay()
        .base()
        .nodes()
        .values()
        .find(|n| n.name == "doc.txt")
        .unwrap()
        .archive_index()
        .unwrap();
    session.overlay_mut().remove_path("doc.txt");
    let changeset = session.changeset();
    assert_eq!(changeset.deletions.len(), 1);
    assert_eq!(changeset.deletions[0].archive_index, doc_index);

    session.commit().expect("commit");

    let entries = engine.list(&archive, None, NameEncoding::Auto).expect("list").entries;
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["new.txt"], "names: {names:?}");
}

#[test]
fn change_list_commits_all_and_discards_one() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    temp::register_temp_root(dir.path().join("temp3")).unwrap();
    let archive = make_archive(dir.path(), &engine);
    let mut session = ArchiveSession::open(301, engine.clone(), &archive, None, NameEncoding::Auto).expect("open");

    // Two edits: an added file and a modified file. The change list holds
    // both; every dirty entry takes part in the next commit.
    let added = session.work_dir().join("added.txt");
    std::fs::write(&added, "added body").unwrap();
    session.apply_event(&FsEvent {
        kind: FsEventAction::Create,
        path: added.clone(),
    });

    let doc_index = session
        .overlay()
        .base()
        .nodes()
        .values()
        .find(|n| n.name == "doc.txt")
        .unwrap()
        .archive_index()
        .unwrap();
    let extracted = session.extract_to_workdir(doc_index).expect("extract");
    std::fs::write(&extracted, "EDITED CONTENT\n").unwrap();
    session.apply_event(&FsEvent {
        kind: FsEventAction::Modify,
        path: extracted.clone(),
    });

    let rows = session.changes();
    assert_eq!(rows.len(), 2, "rows: {rows:?}");
    let added_row = rows.iter().find(|r| r.path == "added.txt").expect("added row");
    assert_eq!(added_row.state, vfs::DirtyState::Added);

    // Discarding one entry reverts only that entry: the addition leaves the
    // work dir again, the modification stays pending.
    session.discard_change(added_row.id).expect("discard addition");
    assert_eq!(session.changes().len(), 1, "one change left");
    assert!(!added.exists(), "discarded addition removed from the work dir");

    // Commit writes every remaining change.
    session.commit().expect("commit");
    assert!(!session.has_changes());
    let entries = engine.list(&archive, None, NameEncoding::Auto).expect("list").entries;
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert!(!names.contains(&"added.txt"), "names: {names:?}");
    let doc_entry = entries.iter().find(|e| e.name == "doc.txt").unwrap();
    let bytes = engine
        .extract_to_buffer(&archive, doc_entry.index, None)
        .expect("buffer");
    assert_eq!(String::from_utf8_lossy(&bytes), "EDITED CONTENT\n");
}

#[test]
fn deleting_entries_commits_and_renumbers() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    temp::register_temp_root(dir.path().join("temp5")).unwrap();
    let a = dir.path().join("a.txt");
    let b = dir.path().join("b.txt");
    let c = dir.path().join("c.txt");
    std::fs::write(&a, "AAA
").unwrap();
    std::fs::write(&b, "BBB
").unwrap();
    std::fs::write(&c, "CCC
").unwrap();
    let archive = dir.path().join("renum.7z");
    engine
        .compress(&[a, b, c], &archive, &CompressOptions::default())
        .expect("compress");
    let mut session = ArchiveSession::open(601, engine.clone(), &archive, None, NameEncoding::Auto).expect("open");

    // Delete two entries; the full commit rewrites the archive and the
    // re-list must renumber the base indices.
    session.overlay_mut().remove_path("b.txt");
    session.overlay_mut().remove_path("c.txt");
    session.commit().expect("commit");
    assert!(!session.has_changes());

    let entries = engine.list(&archive, None, NameEncoding::Auto).expect("list").entries;
    let names: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(names, vec!["a.txt"], "names: {names:?}");

    // A follow-up deletion still addresses the right entry after the
    // renumber.
    session.overlay_mut().remove_path("a.txt");
    session.commit().expect("second commit");
    let entries = engine.list(&archive, None, NameEncoding::Auto).expect("list").entries;
    assert!(entries.is_empty(), "entries: {entries:?}");
    assert!(!session.has_changes());
}

#[test]
fn workspace_mode_manifest_lists_the_work_dir_files() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    temp::register_temp_root(dir.path().join("temp7")).unwrap();

    let blank = ArchiveSession::open_blank(701, engine.clone()).expect("blank");
    assert!(blank.export_manifest().is_empty(), "nothing ingested yet");

    // Two files, ingested out of order: the manifest sorts by archive path.
    let a = std::env::temp_dir().join("b7zfm-dl4-manifest-a.txt");
    let b = std::env::temp_dir().join("b7zfm-dl4-manifest-b.txt");
    std::fs::write(&a, b"AAA").unwrap();
    std::fs::write(&b, b"BBB").unwrap();
    let mut manifest_session = ArchiveSession::open_blank(702, engine.clone()).expect("blank 2");
    manifest_session.ingest_file(&b, "b.txt").expect("ingest b");
    manifest_session.ingest_file(&a, "a.txt").expect("ingest a");
    let manifest = manifest_session.export_manifest();
    let names: Vec<&str> = manifest
        .iter()
        .map(|item| item.archive_path.as_str())
        .collect();
    assert_eq!(names, vec!["a.txt", "b.txt"], "names: {names:?}");
    for item in &manifest {
        assert!(item.fs_path.exists(), "{}", item.fs_path.display());
        assert!(
            item.fs_path.starts_with(manifest_session.work_dir()),
            "fs path stays inside the session work dir"
        );
    }
    let _ = std::fs::remove_file(&a);
    let _ = std::fs::remove_file(&b);
}

#[test]
fn session_store_roundtrip() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let store = SessionStore::new();
    let dir = tempfile::tempdir().unwrap();
    // A store works without a real archive for lifecycle tests: insert/remove.
    // We can't construct a session without an engine, so test the store's
    // bookkeeping with the real engine path guarded by dll availability.
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let archive = make_archive(dir.path(), &engine);
    let session = ArchiveSession::open(501, engine.clone(), &archive, None, NameEncoding::Auto).expect("open");
    let handle = store.insert(session).expect("insert");
    assert!(store.contains(501));
    assert_eq!(store.all(), vec![501]);
    let got = store.get(501).expect("get");
    assert_eq!(got.lock().unwrap().id(), 501);
    let _ = handle;
    store.remove(501).expect("remove");
    assert!(!store.contains(501));

    // register_shared: the document layer's path — the caller already owns
    // the shared `Arc`. Registering twice on the same id is refused loudly.
    let other = ArchiveSession::open(502, engine.clone(), &archive, None, NameEncoding::Auto).expect("open");
    let shared = Arc::new(Mutex::new(other));
    assert_eq!(
        store.register_shared(&shared).expect("register_shared"),
        502
    );
    assert!(store.contains(502));
    assert!(store.register_shared(&shared).is_err(), "id collision refused");
    store.remove(502);
    assert!(!store.contains(502));
}

#[test]
fn discarding_a_renamed_directory_removes_the_renamed_copy() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    temp::register_temp_root(dir.path().join("temp6")).unwrap();

    // An archive that carries a folder entry: mydir/inner.txt.
    let folder = dir.path().join("mydir");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("inner.txt"), "inside the folder\n").unwrap();
    let archive = dir.path().join("folders.7z");
    engine
        .compress(&[folder], &archive, &CompressOptions::default())
        .expect("compress folder");
    let mut session = ArchiveSession::open(401, engine.clone(), &archive, None, NameEncoding::Auto).expect("open");

    let dir_index = session
        .overlay()
        .base()
        .nodes()
        .values()
        .find(|n| n.is_directory && n.name == "mydir")
        .and_then(|n| n.archive_index())
        .expect("the archive stores the folder entry");

    // Materialize the folder in the work dir (the folder entry itself is
    // an empty directory; the file comes out lazily, per entry), then
    // rename it on disk the way an external file manager would.
    session
        .extract_to_workdir(dir_index)
        .expect("extract folder");
    let inner_index = session
        .overlay()
        .base()
        .nodes()
        .values()
        .find(|n| n.name == "inner.txt")
        .and_then(|n| n.archive_index())
        .expect("inner.txt entry");
    session
        .extract_to_workdir(inner_index)
        .expect("extract inner");
    assert!(session.work_dir().join("mydir/inner.txt").exists());
    std::fs::rename(
        session.work_dir().join("mydir"),
        session.work_dir().join("moved"),
    )
    .unwrap();
    session.apply_event(&FsEvent {
        kind: FsEventAction::Rename {
            from: session.work_dir().join("mydir"),
        },
        path: session.work_dir().join("moved"),
    });

    let rows = session.changes();
    assert_eq!(rows.len(), 1, "rows: {rows:?}");
    assert_eq!(rows[0].path, "moved");
    assert_eq!(rows[0].state, vfs::DirtyState::Renamed);

    // Discarding must remove the renamed copy (a directory — remove_file
    // would fail on it and the next rescan would resurrect it as additions)
    // and restore the base content under the original name.
    session.discard_change(rows[0].id).expect("discard rename");
    assert!(
        !session.work_dir().join("moved").exists(),
        "renamed copy removed from the work dir"
    );
    assert_eq!(
        std::fs::read_to_string(session.work_dir().join("mydir/inner.txt")).unwrap(),
        "inside the folder\n"
    );
    assert!(!session.has_changes());
}

#[test]
fn create_folder_marks_pending_addition() {
    let _engine_guard = engine_lock();
    let _process_guard = engine_process_lock();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    temp::register_temp_root(dir.path().join("temp")).unwrap();
    let archive = make_archive(dir.path(), &engine);

    let mut session = ArchiveSession::open(
        session::next_archive_id(),
        engine.clone(),
        &archive,
        None,
        NameEncoding::Auto,
    )
    .expect("open archive");

    session.create_folder("newdir").expect("create folder");
    assert!(session.has_changes(), "the new folder is a pending change");

    let changeset = session.changeset();
    assert!(
        changeset
            .additions
            .iter()
            .any(|op| op.archive_path == "newdir"),
        "the folder must appear as an addition in the change list"
    );

    // Creating the same folder again fails: it already exists on disk.
    assert!(session.create_folder("newdir").is_err());
}

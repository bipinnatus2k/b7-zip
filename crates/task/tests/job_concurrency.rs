//! Job-level concurrency contract over the real engine, at the TaskRunner
//! public API (`JobSpec` in, `TaskEvent` out).
//!
//! The manager submits jobs from several open documents at once; the job
//! layer must keep each job's event stream independent and must let a job
//! on one archive run while a job on another archive is parked on an
//! overwrite question (ADR-0003 决定 11 — the task panel answers it).
//!
//! Requires the 7-Zip DLL (7zip.dll from vcpkg); skipped otherwise.

use bit7z_rs::{ArchiveEngine, Bit7zEngine, CompressOptions, WriterCompressionMethod};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use task::{JobSpec, NameEncoding, OverwriteSpec, TaskEvent, TaskRunner};

fn engine() -> Option<Arc<dyn ArchiveEngine>> {
    let dll = bit7z_rs::locate_dll()?;
    Some(Arc::new(Bit7zEngine::new(Some(dll.as_path())).ok()?))
}

fn engine_locks() -> (Arc<Mutex<()>>, std::fs::File) {
    use std::sync::OnceLock;
    static LOCK: OnceLock<Arc<Mutex<()>>> = OnceLock::new();
    let lock = LOCK.get_or_init(|| Arc::new(Mutex::new(()))).clone();
    let path = std::env::temp_dir().join("bit7z-engine-tests.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .expect("create engine lock file");
    file.lock().expect("lock engine file");
    (lock, file)
}

fn write_file(path: &Path, content: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// Pseudo-random payload so the stored content is not trivially compressible.
fn random_bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

/// One-entry 7z archive; `Copy` method keeps compression instant while the
/// extraction/test still streams progress ticks.
fn make_archive(engine: &Arc<dyn ArchiveEngine>, dir: &Path, name: &str, content: &[u8]) -> PathBuf {
    let src = dir.join(format!("{name}.txt"));
    write_file(&src, content);
    let archive = dir.join(format!("{name}.7z"));
    let options = CompressOptions {
        format: bit7z_rs::WriterFormat::SevenZip,
        method: Some(WriterCompressionMethod::Copy),
        ..Default::default()
    };
    engine
        .compress(&[src], &archive, &options)
        .expect("compress fixture archive");
    archive
}

/// Submit an extract job that will park on its overwrite question
/// (destination pre-seeded with the colliding file). Returns the job's
/// event receiver (already drained up to the conflict) and the conflict's
/// reply channel.
fn park_extract_job(
    runner: &Arc<TaskRunner>,
    archive: PathBuf,
    dest: PathBuf,
) -> (Receiver<TaskEvent>, std::sync::mpsc::SyncSender<bool>, String) {
    let spec = JobSpec::Extract {
        archive,
        items: vec![],
        target: dest,
        overwrite: OverwriteSpec::Ask,
        password_hint: false,
        encoding: NameEncoding::Auto,
        flatten: false,
        keep_broken: false,
        delete_source: false,
        background: false,
        open_folder: false,
    };
    let rx = runner.run(spec, None);
    loop {
        match rx.recv().expect("parked job event") {
            TaskEvent::OverwriteConflict { path, reply } => return (rx, reply, path),
            TaskEvent::Finished { success, message, .. } => {
                panic!("job finished before its overwrite question: {message} (success: {success})")
            }
            _ => {}
        }
    }
}

/// A job on archive B must run to completion — with progress events
/// flowing — while a job on archive A sits on its overwrite question.
#[test]
fn job_on_another_archive_completes_while_one_awaits_conflict() {
    let (_engine_guard, _process_guard) = engine_locks();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let runner = Arc::new(TaskRunner::new(engine));

    // Build every fixture BEFORE parking a job: while a job is parked the
    // engine mutex is held (that is the defect under test), so the test
    // thread itself must not touch the engine afterwards.
    let archive_a = make_archive(&runner.engine(), dir.path(), "a", b"archive a payload");
    let archive_b = make_archive(
        &runner.engine(),
        dir.path(),
        "b",
        &random_bytes(4 * 1024 * 1024, 0x243F6A8885A308D3),
    );

    // Job A: extraction parked on the overwrite question.
    let dest_a = dir.path().join("dest_a");
    write_file(&dest_a.join("a.txt"), b"existing file");
    let (rx_a, reply_a, conflict_path) =
        park_extract_job(&runner, archive_a.clone(), dest_a);

    // Job B: integrity test of another archive, submitted while A parks.
    // Large enough (Copy-stored) that progress ticks fire before Finished.
    let rx_b = runner.run(
        JobSpec::Test {
            archive: archive_b,
            encoding: NameEncoding::Auto,
            password_hint: false,
        },
        None,
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut progress_seen = 0usize;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx_b
            .recv_timeout(remaining)
            .expect("job B (integrity test) did not finish within 5s while \
                     job A awaits its overwrite question — jobs on different \
                     archives block each other at the job level too")
        {
            TaskEvent::Progress { .. } => progress_seen += 1,
            TaskEvent::FileStarted { .. } => {}
            TaskEvent::OverwriteConflict { .. } => panic!("job B hit an unexpected conflict"),
            TaskEvent::Finished { success, message, .. } => {
                assert!(success, "job B failed while job A parked: {message}");
                break;
            }
        }
    }
    assert!(
        progress_seen > 0,
        "job B completed without any progress event while job A parked \
         ({conflict_path}) — its event stream was stalled behind the parked job"
    );

    // Cleanup: answer job A's conflict (skip) and let it finish.
    let _ = reply_a.send(false);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx_a
            .recv_timeout(remaining)
            .expect("job A did not finish within 5s after its conflict was answered")
        {
            TaskEvent::Finished { success, message, .. } => {
                assert!(success, "job A (skip) failed: {message}");
                break;
            }
            _ => {}
        }
    }
}

/// Two jobs running on distinct archives must keep their event streams
/// independent: each receiver sees only its own job's files, and both jobs
/// finish successfully.
#[test]
fn parallel_jobs_stream_events_without_cross_wiring() {
    let (_engine_guard, _process_guard) = engine_locks();
    let Some(engine) = engine() else {
        eprintln!("skipped: 7zip.dll not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let runner = Arc::new(TaskRunner::new(engine));

    let archive_x = make_archive(&runner.engine(), dir.path(), "x", b"payload x");
    let archive_y = make_archive(&runner.engine(), dir.path(), "y", b"payload y");

    let mut rx_x = runner.run(
        JobSpec::Extract {
            archive: archive_x,
            items: vec![],
            target: dir.path().join("out_x"),
            overwrite: OverwriteSpec::Overwrite,
            password_hint: false,
            encoding: NameEncoding::Auto,
            flatten: false,
            keep_broken: false,
            delete_source: false,
            background: false,
            open_folder: false,
        },
        None,
    );
    let mut rx_y = runner.run(
        JobSpec::Extract {
            archive: archive_y,
            items: vec![],
            target: dir.path().join("out_y"),
            overwrite: OverwriteSpec::Overwrite,
            password_hint: false,
            encoding: NameEncoding::Auto,
            flatten: false,
            keep_broken: false,
            delete_source: false,
            background: false,
            open_folder: false,
        },
        None,
    );

    std::thread::scope(|scope| {
        let x = scope.spawn(|| drain_extract(&mut rx_x, "x.txt", "job X"));
        let y = scope.spawn(|| drain_extract(&mut rx_y, "y.txt", "job Y"));
        let (files_x, files_y) = (x.join().unwrap(), y.join().unwrap());
        for (files, expect, tag) in [
            (&files_x, "x.txt", "job X"),
            (&files_y, "y.txt", "job Y"),
        ] {
            assert!(!files.is_empty(), "{tag} saw no file events at all");
            for path in files {
                assert!(
                    path.ends_with(expect),
                    "{tag} event stream cross-wired: saw {path} (expected only {expect})"
                );
            }
        }
    });
}

/// Drain an extract job to completion, asserting every file event belongs
/// to the expected archive entry.
fn drain_extract(
    rx: &mut Receiver<TaskEvent>,
    expect: &str,
    tag: &str,
) -> Vec<String> {
    let mut files = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(TaskEvent::FileStarted { path }) => {
                assert!(
                    path.ends_with(expect),
                    "{tag} event stream cross-wired: saw {path} (expected only {expect})"
                );
                files.push(path);
            }
            Ok(TaskEvent::Progress { .. }) => {}
            Ok(TaskEvent::OverwriteConflict { .. }) => panic!("{tag} hit an unexpected conflict"),
            Ok(TaskEvent::Finished { success, message, .. }) => {
                assert!(success, "{tag} failed: {message}");
                return files;
            }
            Err(_) => panic!("{tag} did not finish within 10s"),
        }
    }
}

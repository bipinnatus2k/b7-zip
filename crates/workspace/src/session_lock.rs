//! The one place that decides how this crate locks an [`ArchiveSession`]
//! and what a poisoned lock means.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use session::ArchiveSession;

/// Locks a session, recovering a poisoned guard instead of panicking.
///
/// The UI thread and the background jobs share one mutex per session, and
/// a panic on the job side poisons it. The session's archive-facing state
/// is rebuilt by the next reload, so recovering the guard keeps the UI
/// alive instead of cascading the job's panic through every later lock.
pub(crate) fn lock(session: &Mutex<ArchiveSession>) -> MutexGuard<'_, ArchiveSession> {
    session
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A consistent header read of a session — the archive path plus the
/// stored password, taken under one brief lock. Exactly what a JobSpec
/// needs, and what half the commands here used to assemble by hand.
#[derive(Clone)]
pub(crate) struct SessionSnapshot {
    pub(crate) archive_path: PathBuf,
    pub(crate) password: Option<password::Password>,
}

impl SessionSnapshot {
    /// Locks briefly. Call only where a running commit cannot hold the
    /// mutex for long (or where blocking is acceptable, e.g. background
    /// threads).
    pub(crate) fn capture(session: &Mutex<ArchiveSession>) -> Self {
        let session = lock(session);
        Self {
            archive_path: session.archive_path().to_path_buf(),
            password: session.password().cloned(),
        }
    }

    /// `None` while the mutex is busy — a commit holds it for its whole
    /// duration. Callers skip and retry on a later poll tick.
    pub(crate) fn try_capture(session: &Mutex<ArchiveSession>) -> Option<Self> {
        let session = session.try_lock().ok()?;
        Some(Self {
            archive_path: session.archive_path().to_path_buf(),
            password: session.password().cloned(),
        })
    }
}

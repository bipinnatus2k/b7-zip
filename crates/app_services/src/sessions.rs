//! The session registry service (ADR-0004 DL4): a process-level list of the
//! live archive editing sessions, backed by [`SessionStore`]. The document
//! entities register on open and deregister when dropped; the registry is
//! the enumeration surface for future consumers (diagnostics, shutdown
//! sweeps), while the sessions' working directories keep cleaning themselves
//! up at close time.

use session::SessionStore;

/// The process-wide registry of open archive sessions.
pub struct SessionService {
    store: SessionStore,
}

impl SessionService {
    pub fn new() -> Self {
        Self {
            store: SessionStore::new(),
        }
    }

    /// The registry itself. Documents register a clone of this handle, so
    /// registration needs no `cx` — including from their `Drop`.
    pub fn store(&self) -> &SessionStore {
        &self.store
    }
}

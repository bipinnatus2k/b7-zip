//! The archive-facing service (CONTEXT.md 归档服务): the single holder of the
//! bit7z engine and the only place callers learn about engine availability.
//! Job orchestration (compress/extract) belongs to the Jobs layer, not here.

use std::fmt;
use std::sync::Arc;

use bit7z_rs::ArchiveEngine;
use gpui::SharedString;

/// CONTEXT.md 引擎可用性: the engine is either ready to serve, or missing for
/// a stated reason. Unavailability is a product state callers branch on, never
/// an exception — no call site should ever see a null-ish engine reference.
#[derive(Clone)]
pub enum ArchiveAvailability {
    Ready(Arc<dyn ArchiveEngine>),
    Unavailable(SharedString),
}

impl ArchiveAvailability {
    pub fn unavailable(reason: impl Into<SharedString>) -> Self {
        Self::Unavailable(reason.into())
    }
}

impl fmt::Debug for ArchiveAvailability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ready(_) => f.write_str("Ready(<engine>)"),
            Self::Unavailable(reason) => f.debug_tuple("Unavailable").field(reason).finish(),
        }
    }
}

/// Holds the archive engine and reports its availability. Constructed once at
/// startup; becoming an entity keeps the form uniform with the other services
/// and lets a future state change notify observers.
pub struct ArchiveService {
    availability: ArchiveAvailability,
}

impl ArchiveService {
    pub fn new(availability: ArchiveAvailability) -> Self {
        Self { availability }
    }

    pub fn availability(&self) -> &ArchiveAvailability {
        &self.availability
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.availability, ArchiveAvailability::Ready(_))
    }

    /// The engine handle when available; otherwise the reason it is not.
    pub fn engine(&self) -> Result<Arc<dyn ArchiveEngine>, &SharedString> {
        match &self.availability {
            ArchiveAvailability::Ready(engine) => Ok(engine.clone()),
            ArchiveAvailability::Unavailable(reason) => Err(reason),
        }
    }
}

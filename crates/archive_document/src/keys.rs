//! The document's user-facing settings keys (ADR-0001). Live in this crate —
//! not in `settings` — because the archive document owns the values'
//! meaning, the same rule the appearance keys follow.
//!
//! The preview no longer holds a key: it is a workspace dock panel whose
//! visibility the dock toggles (the old `preview.auto_show` strip gate
//! retired with the strip).

//! The composition root — the one place in the crate where global state is
//! initialized and services are installed.
//!
//! "Only bootstrap initializes" is not a convention here, it is the type
//! system: [`Root`] has a private field, so it can only be constructed inside
//! this module, and every install function that touches global state takes
//! `&Root` as a proof. Calling an install anywhere else cannot compile.
//!
//! Initialization order is the order of statements in [`run`], and a
//! dependency a service needs is a plain parameter of its install function —
//! the data flow below is the topological order, visible in one screen.

use gpui::App;

/// Proof that the composition root is running. Zero-sized and privately
/// constructed; pass it around as `&Root`, never store it.
pub struct Root {
    _priv: (),
}

/// Builds every service in dependency order and installs it. The app's only
/// startup entry into this crate.
pub fn run(cx: &mut App) -> Root {
    let root = Root { _priv: () };

    // The engine may fail to load; install keeps the degraded path and
    // reports it. The job service receives the same handle — its `submit`
    // refuses when the engine is absent.
    let engine = crate::globals::install(cx, &root);
    let jobs = std::sync::Arc::new(task::Jobs::new(engine));
    crate::globals::install_jobs(cx, jobs, &root);
    crate::progress_panel::install_notification_hook(cx, &root);
    crate::panels::register(cx, &root);
    crate::keymap::install(cx, &root);

    root
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: the composition root must install every global the app
    /// reads later. A missing entry used to surface as a panic the first
    /// time the user opened an archive — far from the actual mistake.
    #[gpui::test]
    fn run_installs_every_global(cx: &mut App) {
        run(cx);

        assert!(cx.has_global::<crate::globals::EngineGlobal>());
        assert!(cx.has_global::<crate::globals::SessionGlobal>());
        assert!(cx.has_global::<crate::globals::JobsGlobal>());
        assert!(cx.has_global::<crate::globals::WorkspaceRegistry>());
        assert!(cx.has_global::<crate::globals::DockAreaGlobal>());
        assert!(cx.has_global::<crate::globals::HostGlobal>());
        assert!(cx.has_global::<crate::globals::HostWindowGlobal>());
        assert!(cx.has_global::<crate::globals::ActiveArchiveGlobal>());
    }
}

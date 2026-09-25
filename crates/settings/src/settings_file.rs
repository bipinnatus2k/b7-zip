//! Watches the settings file for external edits and streams its contents.
//!
//! Zed's counterpart goes through its `fs::Fs` trait; this project's `fs`
//! crate is an archive-side watcher, so the watch is a plain poll on the
//! background executor — the file is small, and a 250ms tick is far below
//! human edit latency.

use std::path::PathBuf;
use std::time::Duration;

use futures::channel::mpsc;
use gpui::BackgroundExecutor;

/// Emits the file's contents once immediately, then on every observed
/// change, until the receiver is dropped.
pub fn watch_config_file(
    executor: BackgroundExecutor,
    path: PathBuf,
) -> (mpsc::UnboundedReceiver<String>, gpui::Task<()>) {
    let (tx, rx) = mpsc::unbounded();
    let task = executor.clone().spawn(async move {
        let mut last = std::fs::read_to_string(&path).unwrap_or_default();
        if tx.unbounded_send(last.clone()).is_err() {
            return;
        }

        loop {
            executor.timer(Duration::from_millis(250)).await;
            match std::fs::read_to_string(&path) {
                // Tolerate transient read failures (editors rewriting the
                // file in place); the next tick retries.
                Ok(contents) if contents != last => {
                    last = contents;
                    if tx.unbounded_send(last.clone()).is_err() {
                        break;
                    }
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }
    });
    (rx, task)
}

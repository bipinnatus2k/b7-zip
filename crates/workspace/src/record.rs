//! The workspace edit record: the JSON manifest of a workspace-mode
//! document. Pure data plus a plain filesystem walk — no GPUI, so it is
//! unit-testable in isolation.

use std::path::{Path, PathBuf};

/// The JSON workspace edit record: the manifest of a workspace-mode
/// document. Saving it materializes the current work-dir layout; opening
/// one re-ingests every item that still exists.
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct WorkspaceEditRecord {
    pub(crate) version: u32,
    pub(crate) keep_symlinks: bool,
    pub(crate) items: Vec<RecordItem>,
}

/// One recorded entry: where it came from on disk and where it sits inside
/// the workspace (forward slashes).
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct RecordItem {
    pub(crate) fs_path: PathBuf,
    pub(crate) archive_path: String,
}

/// The record format this build writes and accepts.
pub(crate) const WORKSPACE_RECORD_VERSION: u32 = 1;

/// Walks the work directory into `(fs path, archive path)` pairs, skipping
/// reparse points entirely: `symlink_metadata` reports neither dir nor file
/// for a link, so links never enter the manifest regardless of
/// `keep_symlinks` (archiving a link would also risk cycles through
/// directory links). Empty directories cannot be represented by the engine
/// and are left out by construction.
pub(crate) fn collect_manifest(work_dir: &Path, keep_symlinks: bool) -> Vec<(PathBuf, String)> {
    fn walk(dir: &Path, rel: &str, keep: bool, out: &mut Vec<(PathBuf, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let child_rel = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let _ = keep;
            if meta.is_dir() {
                walk(&path, &child_rel, keep, out);
            } else if meta.is_file() {
                out.push((path, child_rel));
            }
        }
    }
    let mut out = Vec::new();
    walk(work_dir, "", keep_symlinks, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A self-removing scratch directory; no tempfile dependency for one
    /// test module.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "b7zfm-record-test-{}-{}-{}",
                tag,
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            ));
            std::fs::create_dir_all(&dir).expect("create scratch dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, rel: &str, contents: &[u8]) {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().expect("rel has a parent"))
                .expect("create parent dirs");
            std::fs::write(path, contents).expect("write scratch file");
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn rel_paths(manifest: &[(PathBuf, String)]) -> Vec<String> {
        let mut paths: Vec<String> = manifest.iter().map(|(_, rel)| rel.clone()).collect();
        paths.sort();
        paths
    }

    #[test]
    fn collect_manifest_walks_nested_files_with_forward_slashes() {
        let dir = TempDir::new("walk");
        dir.write("top.txt", b"t");
        dir.write("sub/nested/deep.bin", b"d");
        dir.write("sub/other.txt", b"o");

        let manifest = collect_manifest(dir.path(), true);
        assert_eq!(
            rel_paths(&manifest),
            vec![
                "sub/nested/deep.bin".to_string(),
                "sub/other.txt".to_string(),
                "top.txt".to_string(),
            ]
        );
        // The fs side of each pair points at a real file under the work dir.
        for (fs_path, _) in &manifest {
            assert!(fs_path.starts_with(dir.path()));
            assert!(fs_path.is_file());
        }
    }

    #[test]
    fn collect_manifest_of_missing_dir_is_empty() {
        let missing = std::env::temp_dir().join("b7zfm-record-test-does-not-exist");
        assert!(collect_manifest(&missing, true).is_empty());
    }

    #[test]
    fn collect_manifest_of_empty_dir_is_empty() {
        let dir = TempDir::new("empty");
        assert!(collect_manifest(dir.path(), true).is_empty());
    }

    #[test]
    fn record_round_trips_through_json() {
        let record = WorkspaceEditRecord {
            version: WORKSPACE_RECORD_VERSION,
            keep_symlinks: false,
            items: vec![RecordItem {
                fs_path: PathBuf::from(r"C:\work\a.txt"),
                archive_path: "docs/a.txt".into(),
            }],
        };
        let json = serde_json::to_string(&record).expect("serialize");
        let back: WorkspaceEditRecord = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, record);
        assert_eq!(back.items[0].archive_path, "docs/a.txt");
    }
}

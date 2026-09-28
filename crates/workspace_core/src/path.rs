use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use util::{paths::PathStyle, rel_path::RelPath};

/// Identifies one root attached to a [`crate::WorkspaceModel`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RootId(pub u64);

/// A path inside a [`crate::WorkspaceModel`'s`] namespace: a root plus a path
/// relative to that root.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkspacePath {
    pub root_id: RootId,
    pub path: Arc<RelPath>,
}

impl WorkspacePath {
    pub fn new(root_id: RootId, path: Arc<RelPath>) -> Self {
        Self { root_id, path }
    }

    /// Parses a root-relative path string, normalizing separators per platform.
    pub fn parse(root_id: u64, relative: &str, path_style: PathStyle) -> anyhow::Result<Self> {
        let parsed = RelPath::new(Path::new(relative), path_style)?;
        Ok(Self {
            root_id: RootId(root_id),
            path: parsed.into_arc(),
        })
    }

    /// Joins the root's absolute path with this root-relative path, for real IO.
    pub fn to_abs_path(&self, root: &Path) -> PathBuf {
        root.join(self.path.as_std_path())
    }
}

/// Trims punctuation that a path-like string picked up from surrounding prose
/// (terminal output, markdown/doc links, git diff hunks) so the remainder is a
/// plausible path. This is the pure, project-free half of the open-target
/// protocol; matching the trimmed string against real files/dirs stays in the
/// assembly layer, which owns the worktree and filesystem.
pub fn sanitize_path_text(text: &str) -> &str {
    let start = first_unbalanced_open_paren(text).unwrap_or(0);
    let mut sanitized = &text[start..];
    let (open_parens, mut close_parens) =
        sanitized
            .chars()
            .fold((0, 0), |(opens, closes), character| match character {
                '(' => (opens + 1, closes),
                ')' => (opens, closes + 1),
                _ => (opens, closes),
            });

    while let Some(last_char) = sanitized.chars().last() {
        let should_remove = match last_char {
            '.' | ',' | ':' | ';' => true,
            '(' => true,
            ')' if close_parens > open_parens => {
                close_parens -= 1;
                true
            }
            _ => false,
        };

        if should_remove {
            sanitized = &sanitized[..sanitized.len() - last_char.len_utf8()];
        } else {
            break;
        }
    }

    sanitized
}

/// Returns the byte offset just past the first unbalanced `(` in `text`, or
/// `None` if all parentheses are balanced.
pub fn first_unbalanced_open_paren(text: &str) -> Option<usize> {
    let mut balance: i32 = 0;
    let mut first_unmatched = None;
    for (index, character) in text.char_indices() {
        match character {
            '(' => {
                if balance == 0 {
                    first_unmatched = Some(index + character.len_utf8());
                }
                balance += 1;
            }
            ')' => {
                balance -= 1;
                if balance <= 0 {
                    balance = 0;
                    first_unmatched = None;
                }
            }
            _ => {}
        }
    }
    first_unmatched.filter(|_| balance > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_unbalanced_open_paren_detects_only_unmatched_open() {
        assert_eq!(first_unbalanced_open_paren("(foo"), Some(1));
        assert_eq!(first_unbalanced_open_paren("(foo)"), None);
        assert_eq!(first_unbalanced_open_paren("foo(bar)"), None);
        assert_eq!(first_unbalanced_open_paren("no parens"), None);
        // The offset is the byte just past the first UNMATCHED open paren.
        assert_eq!(first_unbalanced_open_paren("a(b"), Some(2));
    }

    #[test]
    fn sanitize_path_text_strips_trailing_punctuation() {
        assert_eq!(sanitize_path_text("/tmp/file.rs."), "/tmp/file.rs");
        assert_eq!(sanitize_path_text("/tmp/file.rs:"), "/tmp/file.rs");
        // A trailing close paren that matches an earlier open one is kept.
        assert_eq!(
            sanitize_path_text("see (src/main.rs)."),
            "see (src/main.rs)"
        );
        // An unbalanced open paren drops everything up to and including it.
        assert_eq!(
            sanitize_path_text("(see /home/user/code"),
            "see /home/user/code"
        );
    }
}

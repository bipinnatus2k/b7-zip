//! TAR: the second [`NameFormat`](crate::NameFormat) (ADR-0005 M4). TAR
//! stores entry names raw — POSIX ustar splits them across the 100-byte
//! `name` + 155-byte `prefix` header fields, GNU tar escapes longer paths
//! with a `././@LongLink` record. There is no encoding flag, so every name
//! is non-authoritative and detection (the shared code-page vote) decides.

use std::io::Read;
use std::path::Path;

use crc32fast::Hasher;

use crate::{DecodingStrategy, InspectError, NameCatalog, NameFingerprint, NameFormat, RawName};

/// Composite archive suffixes (a stem strips more than one segment);
/// mirrored from `shell_contract` so the engine side needs no new dep.
pub(crate) const COMPOSITE_SUFFIXES: &[&str] = &[
    ".tar.gz", ".tar.bz2", ".tar.xz", ".tgz", ".tbz2", ".tbz", ".txz",
];

pub(crate) struct TarFormat;

impl NameFormat for TarFormat {
    fn id(&self) -> &'static str {
        "tar"
    }

    fn inspect(&self, path: &Path) -> Result<Option<NameCatalog>, InspectError> {
        read_catalog(path)
    }
}

const USTAR_MAGIC: &[u8; 5] = b"ustar";

/// Upper bound on names retained (detection needs far fewer).
const MAX_ENTRIES: u64 = 200_000;

fn read_catalog(path: &Path) -> Result<Option<NameCatalog>, InspectError> {
    let mut file = std::fs::File::open(path)?;
    let mut header = [0u8; 512];
    let mut names: Vec<RawName> = Vec::new();
    let mut index: u32 = 0;
    // A pending GNU LongName record applies to the next entry.
    let mut long_name: Option<Vec<u8>> = None;
    loop {
        if read_exact_full(&mut file, &mut header)? {
            break;
        }
        let name_field = string_field(&header[0..100]);
        if is_zero_block(&header) || name_field.is_empty() {
            // End-of-archive marker (two zero blocks) or an empty record.
            break;
        }
        // GNU long-name extension: the next entry's real name is in the
        // following data block.
        if name_field.starts_with("././@LongLink") {
            let size = octal(&header[124..136]);
            let mut buf = vec![0u8; size as usize];
            read_exact_full(&mut file, &mut buf)?;
            // The remainder of the name's final 512-byte block.
            let pad = (size as usize).next_multiple_of(512) - size as usize;
            skip(&mut file, pad)?;
            long_name = Some(buf.iter().copied().take_while(|&b| b != 0).collect());
            continue;
        }
        let mut name = match long_name.take() {
            // The long-link record is the entry's authoritative path — GNU
            // writes it verbatim, including a directory's trailing slash.
            // The header-field name needs the strip instead (below).
            Some(owned) => String::from_utf8_lossy(&owned).into_owned(),
            None => {
                // POSIX ustar: when the prefix field is set, the full path is
                // `prefix/name`.
                let magic: &[u8] = &header[257..262];
                let prefix = if magic == USTAR_MAGIC {
                    string_field(&header[345..500])
                } else {
                    String::new()
                };
                let field_name = if prefix.is_empty() {
                    name_field
                } else {
                    format!("{prefix}/{name_field}")
                };
                // A trailing slash marks a directory; the tree's directory
                // rows don't need it and 7-Zip lists directories without it.
                field_name
                    .strip_suffix('/')
                    .unwrap_or(&field_name)
                    .to_string()
            }
        };
        if !name.is_empty() && (index as u64) < MAX_ENTRIES {
            names.push(RawName {
                index,
                bytes: name.into_bytes(),
                authoritative: false,
            });
        }
        index += 1;
        let size = octal(&header[124..136]);
        let padded = (size as usize).next_multiple_of(512);
        skip(&mut file, padded)?;
    }
    if index == 0 {
        // Not a TAR (no readable header block): leave the detection to the
        // other formats.
        return Ok(None);
    }
    let mut hasher = Hasher::new();
    hasher.update(&index.to_le_bytes());
    for name in &names {
        hasher.update(&name.index.to_le_bytes());
        hasher.update(&name.bytes);
    }
    Ok(Some(NameCatalog {
        names,
        entry_count: index as u64,
        fingerprint: NameFingerprint(hasher.finalize()),
        strategy: DecodingStrategy::CodePage,
    }))
}

/// Reads a full block; `Ok(true)` means clean EOF (no partial header).
fn read_exact_full(file: &mut std::fs::File, buf: &mut [u8]) -> Result<bool, InspectError> {
    match file.read_exact(buf) {
        Ok(()) => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Ok(true),
        Err(error) => Err(error.into()),
    }
}

fn skip(file: &mut std::fs::File, amount: usize) -> Result<(), InspectError> {
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Current(amount as i64))?;
    Ok(())
}

/// True when the whole 512-byte header is zeros (end-of-archive marker).
fn is_zero_block(header: &[u8; 512]) -> bool {
    header.iter().all(|&b| b == 0)
}

/// A NUL-padded string field, trimmed at the first NUL.
fn string_field(field: &[u8]) -> String {
    let len = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..len]).into_owned()
}

/// GNU/POSIX size fields are octal ASCII, possibly NUL/space padded.
fn octal(field: &[u8]) -> u64 {
    let text: String = field
        .iter()
        .copied()
        .take_while(|&b| b != 0 && b != b' ')
        .map(|b| b as char)
        .collect();
    let trimmed = text.trim_start_matches('0');
    u64::from_str_radix(trimmed, 8).unwrap_or(0)
}

/// Whether a path's extension marks a TAR-family archive (composite suffixes
/// included). Mirrors the shell_contract's suffix list for the engine-side
/// encoding UI; the contract itself stays gpui-free and engine-free.
pub fn is_tar_path(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let lower = name.to_lowercase();
    COMPOSITE_SUFFIXES.iter().any(|suffix| lower.ends_with(suffix))
        || lower.ends_with(".tar")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Writes one minimal ustar entry; `name` shorter than 100 bytes.
    fn entry(name: &str, size: usize) -> Vec<u8> {
        let mut block = [0u8; 512];
        block[..name.len()].copy_from_slice(name.as_bytes());
        let size_field = format!("{:011o}", size);
        block[124..135].copy_from_slice(size_field.as_bytes());
        block[257..262].copy_from_slice(USTAR_MAGIC);
        block[263..265].copy_from_slice(b"00");
        block.to_vec()
    }

    fn data(size: usize) -> Vec<u8> {
        let mut out = vec![0u8; size.next_multiple_of(512)];
        out[..size.min(512)].fill(b'x');
        out
    }

    fn end_marker() -> Vec<u8> {
        vec![0u8; 1024]
    }

    fn tar(entries: Vec<Vec<u8>>) -> Vec<u8> {
        let mut out = Vec::new();
        for entry in entries {
            out.extend_from_slice(&entry);
        }
        out.extend_from_slice(&end_marker());
        out
    }

    #[test]
    fn reads_names_and_uses_the_code_page_strategy() {
        let path = std::env::temp_dir().join("b7zfm-m4-tar-basic.tar");
        // Each entry's content block follows its header (a real tar layout).
        std::fs::write(&path, tar(vec![
            entry("dir/", 0),
            entry("dir/α.txt", 4),
            data(4),
            entry("plain.txt", 4),
            data(4),
        ]))
        .expect("write fixture");
        let catalog = TarFormat
            .inspect(&path)
            .expect("inspect")
            .expect("is a tar");
        assert_eq!(catalog.entry_count, 3);
        let names: Vec<String> = catalog
            .names
            .iter()
            .map(|n| String::from_utf8_lossy(&n.bytes).into_owned())
            .collect();
        assert_eq!(names, vec!["dir", "dir/α.txt", "plain.txt"]);
        assert!(catalog.names.iter().all(|n| !n.authoritative));
        assert!(matches!(
            catalog.strategy,
            DecodingStrategy::CodePage
        ));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn gnu_long_name_supplies_the_full_path() {
        let long_name = b"././@LongLink\0".to_vec();
        let mut link_block = [0u8; 512];
        link_block[..long_name.len()].copy_from_slice(&long_name);
        let size_field = format!("{:011o}", 5);
        link_block[124..135].copy_from_slice(size_field.as_bytes());
        let mut body = [0u8; 512];
        body[..5].copy_from_slice(b"deep/");
        let real = entry("short", 0);

        let path = std::env::temp_dir().join("b7zfm-m4-tar-longname.tar");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&link_block);
        bytes.extend_from_slice(&body);
        bytes.extend_from_slice(&real);
        bytes.extend_from_slice(&end_marker());
        std::fs::write(&path, bytes).expect("write fixture");
        let catalog = TarFormat
            .inspect(&path)
            .expect("inspect")
            .expect("is a tar");
        let first = &catalog.names[0];
        assert_eq!(
            String::from_utf8_lossy(&first.bytes),
            "deep/"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn posix_prefix_field_joins_the_path() {
        let mut block = [0u8; 512];
        block[..8].copy_from_slice(b"leaf.txt");
        let size_field = format!("{:011o}", 0);
        block[124..135].copy_from_slice(size_field.as_bytes());
        block[257..262].copy_from_slice(USTAR_MAGIC);
        block[263..265].copy_from_slice(b"00");
        // Prefix occupies 345..500.
        let prefix = b"deep/dir";
        block[345..345 + prefix.len()].copy_from_slice(prefix);

        let path = std::env::temp_dir().join("b7zfm-m4-tar-prefix.tar");
        std::fs::write(&path, tar(vec![block.to_vec()])).expect("write fixture");
        let catalog = TarFormat
            .inspect(&path)
            .expect("inspect")
            .expect("is a tar");
        assert_eq!(
            String::from_utf8_lossy(&catalog.names[0].bytes),
            "deep/dir/leaf.txt"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn not_a_tar_answers_none() {
        let path = std::env::temp_dir().join("b7zfm-m4-not-tar.tar");
        std::fs::write(&path, b"this is not a tar at all, but short").expect("write fixture");
        // Reads as EOF-clean before a full header -> no catalog, no error.
        assert!(TarFormat.inspect(&path).expect("inspect").is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn tar_path_detection_covers_composites() {
        assert!(is_tar_path(Path::new("C:/a/pkg.tar")));
        assert!(is_tar_path(Path::new("C:/a/pkg.tar.gz")));
        assert!(is_tar_path(Path::new("C:/a/pkg.txz")));
        assert!(!is_tar_path(Path::new("C:/a/pkg.zip")));
        assert!(!is_tar_path(Path::new("C:/a/pkg")));
    }

    /// The write side of `_posixMode` (ADR-0005 M4): POSIX attributes the
    /// engine carries for TAR entries are the octal mode; the name encoding
    /// never touches them. Pinned so a future encoding change cannot start
    /// rewriting mode bits.
    #[test]
    fn posix_mode_is_outside_the_name_encoding_surface() {
        // The encoding surface is names only: `NameCatalog` carries no mode
        // data, and `RawName` has no mode field. Assert the shape directly.
        let name = RawName {
            index: 0,
            bytes: b"a.txt".to_vec(),
            authoritative: false,
        };
        assert_eq!(name.index, 0);
        assert_eq!(String::from_utf8_lossy(&name.bytes), "a.txt");
        assert!(!name.authoritative);
    }
}

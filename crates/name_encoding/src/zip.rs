//! ZIP central-directory reader: raw entry names, authoritative flags,
//! and the name-directory fingerprint.
//!
//! Only the directory is read — no entry data is touched. The offsets are
//! resolved from the end record so self-extracting archives and prepended
//! data work without a full ZIP parser.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crc32fast::Hasher;

use crate::{
    DecodingStrategy, InspectError, NameCatalog, NameFingerprint, NameFormat, RawName,
};

pub(crate) struct ZipFormat;

impl NameFormat for ZipFormat {
    fn id(&self) -> &'static str {
        "zip"
    }

    fn inspect(&self, path: &Path) -> Result<Option<NameCatalog>, InspectError> {
        read_catalog(path)
    }
}

const EOCD_SIG: &[u8; 4] = b"PK\x05\x06";
const ZIP64_LOCATOR_SIG: &[u8; 4] = b"PK\x06\x07";
const ZIP64_EOCD_SIG: &[u8; 4] = b"PK\x06\x06";
const CD_SIG: &[u8; 4] = b"PK\x01\x02";
const UTF8_FLAG: u16 = 0x0800;
const UNICODE_PATH_EXTRA: u16 = 0x7075;

/// Upper bound on the central-directory bytes read for detection.
const MAX_CD_READ: u64 = 16 * 1024 * 1024;
/// Upper bound on raw names retained (detection needs far fewer).
const MAX_ENTRIES: u64 = 200_000;
/// Upper bound on name bytes hashed into the fingerprint.
const FINGERPRINT_BYTES: usize = 4 * 1024 * 1024;

struct EndRecord {
    entries: u64,
    cd_size: u64,
    cd_offset: u64,
    cd_end: u64,
}

fn read_catalog(path: &Path) -> Result<Option<NameCatalog>, InspectError> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let Some((eocd_pos, eocd)) = find_eocd(&mut file, len)? else {
        return Ok(None);
    };
    let end = read_end_record(&mut file, eocd_pos, &eocd)?;

    // `cd_end - cd_size` is offset-independent, so it also handles ZIPs
    // with a prepended SFX stub. The stored offset is the fallback.
    let mut candidates = Vec::new();
    if let Some(start) = end.cd_end.checked_sub(end.cd_size) {
        candidates.push(start);
    }
    if end.cd_offset != 0 {
        candidates.push(end.cd_offset);
    }

    for start in candidates {
        if let Some(catalog) = try_read_cd(&mut file, start, end.cd_size, end.entries)? {
            return Ok(Some(catalog));
        }
    }
    // A false EOCD signature in a non-ZIP file lands here; treat it as
    // "not this format" rather than an open failure.
    Ok(None)
}

fn find_eocd(file: &mut File, len: u64) -> Result<Option<(u64, [u8; 22])>, InspectError> {
    if len < 22 {
        return Ok(None);
    }
    let tail_len = len.min(65_557) as usize;
    let tail_start = len - tail_len as u64;
    let mut tail = vec![0u8; tail_len];
    read_at(file, tail_start, &mut tail)?;
    for i in (0..=tail_len - 22).rev() {
        if &tail[i..i + 4] != EOCD_SIG {
            continue;
        }
        let mut record = [0u8; 22];
        record.copy_from_slice(&tail[i..i + 22]);
        let comment_len = u16::from_le_bytes([record[20], record[21]]) as u64;
        if tail_start + i as u64 + 22 + comment_len <= len {
            return Ok(Some((tail_start + i as u64, record)));
        }
    }
    Ok(None)
}

fn read_end_record(
    file: &mut File,
    eocd_pos: u64,
    eocd: &[u8; 22],
) -> Result<EndRecord, InspectError> {
    let entries16 = u16::from_le_bytes([eocd[10], eocd[11]]) as u64;
    let cd_size32 = u32::from_le_bytes([eocd[12], eocd[13], eocd[14], eocd[15]]) as u64;
    let cd_offset32 = u32::from_le_bytes([eocd[16], eocd[17], eocd[18], eocd[19]]) as u64;
    let needs_zip64 =
        entries16 == u16::MAX as u64 || cd_size32 == u32::MAX as u64 || cd_offset32 == u32::MAX as u64;

    if needs_zip64 {
        if let Some((pos, record)) = find_zip64(file, eocd_pos)? {
            return Ok(EndRecord {
                entries: u64::from_le_bytes(record[32..40].try_into().unwrap()),
                cd_size: u64::from_le_bytes(record[40..48].try_into().unwrap()),
                cd_offset: u64::from_le_bytes(record[48..56].try_into().unwrap()),
                cd_end: pos,
            });
        }
    }

    Ok(EndRecord {
        entries: entries16,
        cd_size: cd_size32,
        cd_offset: cd_offset32,
        cd_end: eocd_pos,
    })
}

fn find_zip64(
    file: &mut File,
    eocd_pos: u64,
) -> Result<Option<(u64, [u8; 56])>, InspectError> {
    if eocd_pos < 20 {
        return Ok(None);
    }
    let locator_pos = eocd_pos - 20;
    let mut locator = [0u8; 20];
    if read_at(file, locator_pos, &mut locator).is_err() || &locator[0..4] != ZIP64_LOCATOR_SIG {
        return Ok(None);
    }
    let stored_offset = u64::from_le_bytes(locator[8..16].try_into().unwrap());
    let common_pos = locator_pos.saturating_sub(56);
    for candidate in [stored_offset, common_pos] {
        if candidate.checked_add(56).is_none_or(|end| end > eocd_pos) {
            continue;
        }
        let mut record = [0u8; 56];
        if read_at(file, candidate, &mut record).is_ok() && &record[0..4] == ZIP64_EOCD_SIG {
            return Ok(Some((candidate, record)));
        }
    }

    // The locator's offset can be relative to the archive start in an SFX
    // file; scan the short gap before the locator as a fallback.
    let scan_start = locator_pos.saturating_sub(64 * 1024);
    let scan_len = (locator_pos - scan_start) as usize;
    let mut buf = vec![0u8; scan_len];
    read_at(file, scan_start, &mut buf)?;
    if buf.len() >= 56 {
        for i in (0..=buf.len() - 56).rev() {
            if &buf[i..i + 4] == ZIP64_EOCD_SIG {
                let mut record = [0u8; 56];
                record.copy_from_slice(&buf[i..i + 56]);
                return Ok(Some((scan_start + i as u64, record)));
            }
        }
    }
    Ok(None)
}

fn try_read_cd(
    file: &mut File,
    start: u64,
    cd_size: u64,
    entries: u64,
) -> Result<Option<NameCatalog>, InspectError> {
    let mut hasher = Hasher::new();
    hasher.update(&entries.to_le_bytes());
    if entries == 0 {
        return Ok(Some(NameCatalog {
            names: Vec::new(),
            entry_count: 0,
            fingerprint: NameFingerprint(hasher.finalize()),
            strategy: DecodingStrategy::CodePage,
        }));
    }

    let read_len = cd_size.min(MAX_CD_READ) as usize;
    if read_len < 4 {
        return Ok(None);
    }
    let mut buf = vec![0u8; read_len];
    if read_at(file, start, &mut buf).is_err() || &buf[0..4] != CD_SIG {
        return Ok(None);
    }

    let limit = entries.min(MAX_ENTRIES);
    let mut names = Vec::new();
    let mut pos = 0usize;
    let mut parsed = 0u64;
    let mut hashed_bytes = 0usize;

    while parsed < limit && pos + 46 <= buf.len() {
        if &buf[pos..pos + 4] != CD_SIG {
            break;
        }
        let flags = u16::from_le_bytes([buf[pos + 8], buf[pos + 9]]);
        let name_len = u16::from_le_bytes([buf[pos + 28], buf[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([buf[pos + 30], buf[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([buf[pos + 32], buf[pos + 33]]) as usize;
        let record_len = 46usize
            .saturating_add(name_len)
            .saturating_add(extra_len)
            .saturating_add(comment_len);
        if pos + record_len > buf.len() {
            break;
        }

        let name = buf[pos + 46..pos + 46 + name_len].to_vec();
        let extra = &buf[pos + 46 + name_len..pos + 46 + name_len + extra_len];
        let authoritative = flags & UTF8_FLAG != 0 || extra_has_unicode_path(extra);

        if hashed_bytes < FINGERPRINT_BYTES {
            hasher.update(&[authoritative as u8]);
            hasher.update(&(name.len() as u32).to_le_bytes());
            let take = name.len().min(FINGERPRINT_BYTES - hashed_bytes);
            hasher.update(&name[..take]);
            hashed_bytes += take;
        }

        names.push(RawName {
            index: parsed as u32,
            bytes: name,
            authoritative,
        });
        parsed += 1;
        pos += record_len;
    }

    if parsed == 0 {
        return Ok(None);
    }

    Ok(Some(NameCatalog {
        names,
        entry_count: entries,
        fingerprint: NameFingerprint(hasher.finalize()),
        strategy: DecodingStrategy::CodePage,
    }))
}

fn extra_has_unicode_path(extra: &[u8]) -> bool {
    let mut pos = 0usize;
    while pos + 4 <= extra.len() {
        let id = u16::from_le_bytes([extra[pos], extra[pos + 1]]);
        let size = u16::from_le_bytes([extra[pos + 2], extra[pos + 3]]) as usize;
        let body_start = pos + 4;
        let Some(body_end) = body_start.checked_add(size) else {
            return false;
        };
        if body_end > extra.len() {
            return false;
        }
        if id == UNICODE_PATH_EXTRA {
            return true;
        }
        pos = body_end;
    }
    false
}

fn read_at(file: &mut File, pos: u64, buf: &mut [u8]) -> Result<(), InspectError> {
    file.seek(SeekFrom::Start(pos))?;
    file.read_exact(buf)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{inspect, ChoiceTarget};
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn gbk(value: &str) -> Vec<u8> {
        encoding_rs::GBK.encode(value).0.into_owned()
    }

    fn shift_jis(value: &str) -> Vec<u8> {
        encoding_rs::SHIFT_JIS.encode(value).0.into_owned()
    }

    /// Minimal stored ZIP (no compression, zero timestamps).
    fn zip_bytes(entries: &[(Vec<u8>, bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, utf8) in entries {
            let offset = out.len() as u32;
            let flags = if *utf8 { UTF8_FLAG } else { 0 };
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&flags.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name);

            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&flags.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name);
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(EOCD_SIG);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn write_zip(dir: &TempDir, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn detected_code_page(path: &Path) -> Option<u32> {
        let inspection = inspect(path).unwrap().expect("zip inspection");
        match inspection.detection?.target {
            ChoiceTarget::CodePage(cp) => Some(cp.value()),
        }
    }

    #[test]
    fn detects_gbk_names() {
        let dir = tempfile::tempdir().unwrap();
        let names = [
            "中文文件一.txt",
            "中文文件二.txt",
            "中文文件三.txt",
            "目录中的资料.doc",
            "项目计划说明.pdf",
            "第一季度报告.xlsx",
        ];
        let entries: Vec<(Vec<u8>, bool)> = names.iter().map(|n| (gbk(n), false)).collect();
        let path = write_zip(&dir, "gbk.zip", &zip_bytes(&entries));
        assert_eq!(detected_code_page(&path), Some(936));
    }

    #[test]
    fn detects_shift_jis_names() {
        let dir = tempfile::tempdir().unwrap();
        let names = [
            "日本語のファイル.txt",
            "設定資料.doc",
            "写真の一覧.jpg",
            "プロジェクト計画.pdf",
            "第一四半期報告.xlsx",
        ];
        let entries: Vec<(Vec<u8>, bool)> =
            names.iter().map(|n| (shift_jis(n), false)).collect();
        let path = write_zip(&dir, "sjis.zip", &zip_bytes(&entries));
        assert_eq!(detected_code_page(&path), Some(932));
    }

    #[test]
    fn detects_utf8_without_flag() {
        let dir = tempfile::tempdir().unwrap();
        let names = [
            "中文文件一.txt",
            "中文文件二.txt",
            "目录中的资料.doc",
            "项目计划说明.pdf",
            "第一季度报告.xlsx",
        ];
        let entries: Vec<(Vec<u8>, bool)> = names
            .iter()
            .map(|n| (n.as_bytes().to_vec(), false))
            .collect();
        let path = write_zip(&dir, "utf8.zip", &zip_bytes(&entries));
        assert_eq!(detected_code_page(&path), Some(65001));
    }

    #[test]
    fn authoritative_names_are_not_detected() {
        let dir = tempfile::tempdir().unwrap();
        let entries = vec![("中文文件.txt".as_bytes().to_vec(), true)];
        let path = write_zip(&dir, "utf8flagged.zip", &zip_bytes(&entries));
        let inspection = inspect(&path).unwrap().expect("zip inspection");
        assert!(inspection.detection.is_none());
    }

    #[test]
    fn mixed_archive_ignores_authoritative_names() {
        let dir = tempfile::tempdir().unwrap();
        let mut entries: Vec<(Vec<u8>, bool)> = vec![
            (gbk("中文文件一.txt"), false),
            (gbk("中文文件二.txt"), false),
            (gbk("项目计划说明.pdf"), false),
            (gbk("第一季度报告.xlsx"), false),
            (gbk("目录中的资料.doc"), false),
        ];
        for name in ["already-utf8-一.txt", "already-utf8-二.txt"] {
            entries.push((name.as_bytes().to_vec(), true));
        }
        let path = write_zip(&dir, "mixed.zip", &zip_bytes(&entries));
        assert_eq!(detected_code_page(&path), Some(936));
    }

    #[test]
    fn fingerprint_is_stable_and_name_sensitive() {
        let dir = tempfile::tempdir().unwrap();
        let first = zip_bytes(&[(gbk("中文文件.txt"), false), (gbk("资料.doc"), false)]);
        let same = zip_bytes(&[(gbk("中文文件.txt"), false), (gbk("资料.doc"), false)]);
        let changed = zip_bytes(&[(gbk("中文文件.txt"), false), (gbk("其它.doc"), false)]);

        let a = write_zip(&dir, "a.zip", &first);
        let b = write_zip(&dir, "b.zip", &same);
        let c = write_zip(&dir, "c.zip", &changed);

        let fp = |path: &std::path::Path| inspect(path).unwrap().unwrap().fingerprint;
        assert_eq!(fp(&a), fp(&b));
        assert_ne!(fp(&a), fp(&c));
    }

    #[test]
    fn sfx_prefix_is_tolerated() {
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = vec![0x90u8; 128];
        bytes.extend_from_slice(&zip_bytes(&[
            (gbk("中文文件一.txt"), false),
            (gbk("中文文件二.txt"), false),
            (gbk("项目计划说明.pdf"), false),
            (gbk("第一季度报告.xlsx"), false),
            (gbk("目录中的资料.doc"), false),
        ]));
        let path = write_zip(&dir, "sfx.exe", &bytes);
        assert_eq!(detected_code_page(&path), Some(936));
    }

    #[test]
    fn non_zip_is_not_claimed() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_zip(&dir, "not.zip", b"this is not an archive at all");
        assert!(inspect(&path).unwrap().is_none());
    }

    #[test]
    fn empty_zip_has_no_detection() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_zip(&dir, "empty.zip", &zip_bytes(&[]));
        let inspection = inspect(&path).unwrap().expect("zip inspection");
        assert!(inspection.detection.is_none());
    }

    #[test]
    fn catalog_indices_follow_directory_order() {
        let dir = tempfile::tempdir().unwrap();
        let entries = vec![
            (gbk("一.txt"), false),
            (gbk("二.txt"), false),
            (gbk("三.txt"), false),
        ];
        let path = write_zip(&dir, "order.zip", &zip_bytes(&entries));
        let catalog = read_catalog(&path).unwrap().unwrap();
        let indices: Vec<u32> = catalog.names.iter().map(|name| name.index).collect();
        assert_eq!(indices, vec![0, 1, 2]);
        assert_eq!(catalog.entry_count, 3);
    }
    #[test]
    fn legacy_indices_skip_authoritative_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed.zip");
        std::fs::write(
            &path,
            zip_bytes(&[
                (b"first.txt".to_vec(), true),
                (gbk("中文文件.txt"), false),
                (b"second.txt".to_vec(), true),
                (gbk("资料目录"), false),
            ]),
        )
        .unwrap();
        let inspection = inspect(&path).unwrap().expect("zip");
        assert_eq!(inspection.legacy_indices, vec![1, 3]);
    }

}

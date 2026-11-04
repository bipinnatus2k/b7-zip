//! The properties dialog (hosted): the focused or first selected entry's
//! every attribute, with an archive-level page when nothing is selected.
//! Rows are plain label/value pairs — everything shown is a read-side fact,
//! so no editor sits behind them.

use explorer::model::EntryRow;
use gpui::{
    AnyElement, App, AppContext as _, Context, IntoElement, ParentElement, Render, SharedString,
    Styled, Window, div, px,
};
use gpui_kit::component::{h_flex, v_flex};
use gpui_util::ResultExt;
use password::Password;
use std::path::PathBuf;
use std::sync::Arc;

/// `n` bytes in the 1024 ladder, one decimal below GB.
pub(crate) fn byte_string(n: u64) -> String {
    const UNIT: u64 = 1024;
    if n < UNIT {
        format!("{n} B")
    } else if n < UNIT * UNIT {
        format!("{:.1} KB", n as f64 / UNIT as f64)
    } else if n < UNIT * UNIT * UNIT {
        format!("{:.1} MB", n as f64 / (UNIT * UNIT) as f64)
    } else {
        format!("{:.1} GB", n as f64 / (UNIT * UNIT * UNIT) as f64)
    }
}

/// A "-" for absent values; row fields already materialize them so.
fn seen(value: &str) -> SharedString {
    if value.is_empty() || value == "-" {
        "-".into()
    } else {
        value.into()
    }
}

/// The archive-level page: what the session knows about the container file
/// itself, plus the engine's one-shot encryption reads.
pub(crate) fn archive_rows(
    archive: &PathBuf,
    entry_count: usize,
    engine: &Arc<dyn bit7z_rs::ArchiveEngine>,
    password: Option<&Password>,
    decoding: Option<&bit7z_rs::NameDecoding>,
) -> Vec<(SharedString, SharedString)> {
    let flag = |value: Result<bool, _>| match value {
        Ok(true) => "是".to_string(),
        _ => "-".to_string(),
    };
    vec![
        (
            "归档文件".into(),
            SharedString::from(archive.display().to_string()),
        ),
        ("条目数".into(), entry_count.to_string().into()),
        ("内容加密".into(), flag(engine.is_encrypted(archive)).into()),
        (
            "文件名加密".into(),
            flag(engine.is_header_encrypted(archive)).into(),
        ),
        // The password is never echoed, only whether one is being used.
        (
            "打开密码".into(),
            match password {
                Some(_) => "已保存（不显示）".into(),
                None => "-".into(),
            },
        ),
        (
            "文件名编码".into(),
            decoding
                .map(crate::decoding_label)
                .unwrap_or_else(|| "-".into())
                .into(),
        ),
    ]
}

/// The entry page: every attribute the archive lists, in reading order.
pub(crate) fn entry_rows(row: &EntryRow) -> Vec<(SharedString, SharedString)> {
    let kind = if row.is_directory {
        "文件夹"
    } else {
        "文件"
    };
    let crc = row
        .crc
        .map(|crc| format!("{crc:08X}"))
        .unwrap_or_else(|| "-".to_string());
    let flags = [(row.is_encrypted, "加密"), (row.is_symlink, "符号链接")]
        .into_iter()
        .filter_map(|(set, word)| set.then_some(word))
        .collect::<Vec<_>>()
        .join("、");
    vec![
        ("路径".into(), SharedString::from(row.path.clone())),
        ("类型".into(), kind.into()),
        ("大小".into(), byte_string(row.size).into()),
        ("压缩后".into(), byte_string(row.packed).into()),
        ("修改时间".into(), seen(&row.modified)),
        ("创建时间".into(), seen(&row.created)),
        ("访问时间".into(), seen(&row.accessed)),
        ("CRC".into(), crc.into()),
        ("压缩方法".into(), seen(&row.method)),
        ("宿主系统".into(), seen(&row.host_os)),
        ("用户".into(), seen(&row.user)),
        ("组".into(), seen(&row.group)),
        ("POSIX".into(), seen(&row.posix_mode)),
        ("硬链接".into(), seen(&row.hardlink)),
        ("条目注释".into(), seen(&row.comment)),
        (
            "状态".into(),
            (if flags.is_empty() {
                "-"
            } else {
                flags.as_str()
            })
            .into(),
        ),
    ]
}

/// One label/value line of the dialog.
fn kv_row(label: SharedString, value: SharedString) -> AnyElement {
    h_flex()
        .justify_between()
        .py_0p5()
        .child(div().text_sm().child(label))
        .child(div().text_sm().child(value))
        .into_any_element()
}

/// The hosted properties dialog body over prebuilt rows.
pub struct PropertiesPage {
    title: SharedString,
    rows: Vec<(SharedString, SharedString)>,
}

impl PropertiesPage {
    pub(crate) fn new(title: SharedString, rows: Vec<(SharedString, SharedString)>) -> Self {
        Self { title, rows }
    }
}

impl Render for PropertiesPage {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self
            .rows
            .clone()
            .into_iter()
            .map(|(label, value)| kv_row(label, value));
        v_flex()
            .size_full()
            .p_4()
            .gap_2()
            .child(ely_core::typography::Caption::new(self.title.clone()))
            .children(rows)
    }
}

/// Opens the properties dialog (the ShowProperties action): the first
/// selected entry when one exists, the archive-level page otherwise.
pub(crate) fn open(document: &mut crate::ArchiveDocument, cx: &mut App) {
    let view = match document.selection_rows(cx).into_iter().next() {
        Some(entry) => {
            let title: SharedString = entry.path.clone().into();
            let rows = entry_rows(&entry);
            cx.new(|_| PropertiesPage::new(title, rows))
        }
        None => {
            let archive = document.archive_path().to_path_buf();
            let engine = document.engine.clone();
            let (entry_count, password) = document
                .session()
                .map(|session| {
                    let session = session
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    (
                        session.overlay().working().nodes().len(),
                        session.password().cloned(),
                    )
                })
                .unwrap_or((0, None));
            let decoding = document.name_decoding().cloned();
            let rows = archive_rows(
                &archive,
                entry_count,
                &engine,
                password.as_ref(),
                decoding.as_ref(),
            );
            let name = crate::display_name(&archive);
            cx.new(move |_| PropertiesPage::new(name, rows))
        }
    };
    ely_core::shell::open_hosted("属性", gpui::size(px(520.0), px(560.0)), view, cx).log_err();
}

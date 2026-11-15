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
use std::path::PathBuf;
use ui::components::HostedDialog;
use ui::traits::windows::{HostedOptions, HostedWindowExt};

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
/// itself, plus the engine's one-shot encryption reads (resolved by the
/// caller, off the UI thread).
pub(crate) fn archive_rows(
    archive: &PathBuf,
    brief: (usize, bool),
    encrypted: bool,
    header_encrypted: bool,
    decoding: Option<&bit7z_rs::NameDecoding>,
) -> Vec<(SharedString, SharedString)> {
    let (entry_count, has_password) = brief;
    let flag = |value: bool| if value { "是" } else { "-" };
    vec![
        (
            "归档文件".into(),
            SharedString::from(archive.display().to_string()),
        ),
        ("条目数".into(), entry_count.to_string().into()),
        ("内容加密".into(), flag(encrypted).into()),
        ("文件名加密".into(), flag(header_encrypted).into()),
        // The password never crosses this seam, only whether one exists.
        (
            "打开密码".into(),
            if has_password {
                "已保存（不显示）".into()
            } else {
                "-".into()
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
    loading: bool,
}

impl PropertiesPage {
    pub(crate) fn new(title: SharedString, rows: Vec<(SharedString, SharedString)>) -> Self {
        Self {
            title,
            rows,
            loading: false,
        }
    }

    fn loading(title: SharedString) -> Self {
        Self {
            title,
            rows: Vec::new(),
            loading: true,
        }
    }
}

impl Render for PropertiesPage {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let body: AnyElement = if self.loading {
            div()
                .text_sm()
                .child("正在读取归档属性…")
                .into_any_element()
        } else {
            v_flex()
                .gap_2()
                .children(
                    self.rows
                        .iter()
                        .map(|(label, value)| kv_row(label.clone(), value.clone())),
                )
                .into_any_element()
        };
        HostedDialog::new().description(self.title.clone()).child(body)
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
            // Nothing selected: the archive-level page. Every fact comes
            // through the document's readers — the session never leaves. The
            // engine's encryption probes run in the background; the page
            // starts on a loading row.
            let archive = document.archive_path().to_path_buf();
            let engine = document.engine_handle();
            let brief = document.archive_brief(cx).unwrap_or((0, false));
            let decoding = document.name_decoding().cloned();
            let name = crate::display_name(&archive);
            let page = cx.new(|_| PropertiesPage::loading(name));
            let page_for_task = page.downgrade();
            cx.spawn(async move |cx| {
                let rows = cx
                    .background_spawn(async move {
                        let encrypted = engine.is_encrypted(&archive).unwrap_or(false);
                        let header_encrypted =
                            engine.is_header_encrypted(&archive).unwrap_or(false);
                        archive_rows(
                            &archive,
                            brief,
                            encrypted,
                            header_encrypted,
                            decoding.as_ref(),
                        )
                    })
                    .await;
                page_for_task
                    .update(cx, |page, cx| {
                        page.rows = rows;
                        page.loading = false;
                        cx.notify();
                    })
                    .ok();
            })
            // One-shot query: the page is updated through its entity handle;
            // closing the dialog makes the update a no-op.
            .detach();
            page
        }
    };
    cx.open_hosted_with(
        HostedOptions::new("属性", gpui::size(px(520.0), px(560.0))).non_modal(),
        view,
    )
    .log_err();
}

use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "bit7z_archiver",
    version,
    about = "Cross-platform compressed file viewer and editor"
)]
pub struct Cli {
    /// Enable debug output in processes launched by this CLI.
    #[arg(long, global = true)]
    pub debug: bool,

    /// Optional config file handed to launched GUI processes.
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,

    /// Run long tasks in a detached bit7z-executor window instead of the
    /// current process.
    #[arg(long, global = true)]
    pub gui: bool,

    /// Read the archive password from stdin (to EOF) instead of taking it
    /// from `--password`. Prefer this in scripts: a command line is readable
    /// by any process running as the same user, stdin is not.
    #[arg(long, global = true)]
    pub password_stdin: bool,

    /// Filename encoding for legacy archives: auto, system, utf8, gbk,
    /// big5, shift_jis, euc_kr, windows1252, cp437, or cpNNN.
    #[arg(long, global = true, value_name = "ENCODING")]
    pub encoding: Option<String>,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Subcommand)]
pub enum Commands {
    /// Open a path in the file manager.
    Open { path: String },
    Extract {
        path: String,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        indices: Option<String>,
        /// Discouraged: the value is visible to any same-user process on
        /// the command line; prefer the global --password-stdin flag.
        #[arg(long)]
        password: Option<String>,
    },
    Test {
        path: String,
        /// Discouraged: the value is visible to any same-user process on
        /// the command line; prefer the global --password-stdin flag.
        #[arg(long)]
        password: Option<String>,
    },
    Compress {
        #[arg(num_args = 1..)]
        files: Vec<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long, default_value = "7z")]
        format: String,
        /// Discouraged: the value is visible to any same-user process on
        /// the command line; prefer the global --password-stdin flag.
        #[arg(long)]
        password: Option<String>,
        /// Encrypt also the file names (7z only, like 7-Zip's -mhe).
        #[arg(long)]
        encrypt_headers: bool,
    },
    Preview {
        path: String,
        index: u32,
        /// Discouraged: the value is visible to any same-user process on
        /// the command line; prefer the global --password-stdin flag.
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "4096")]
        max_bytes: usize,
    },
    Add {
        path: String,
        #[arg(num_args = 1..)]
        files: Vec<String>,
        /// Discouraged: the value is visible to any same-user process on
        /// the command line; prefer the global --password-stdin flag.
        #[arg(long)]
        password: Option<String>,
    },
    Delete {
        path: String,
        #[arg(num_args = 1..)]
        indices: Vec<u32>,
        /// Discouraged: the value is visible to any same-user process on
        /// the command line; prefer the global --password-stdin flag.
        #[arg(long)]
        password: Option<String>,
    },
    Rename {
        path: String,
        index: u32,
        name: String,
        /// Discouraged: the value is visible to any same-user process on
        /// the command line; prefer the global --password-stdin flag.
        #[arg(long)]
        password: Option<String>,
    },
    /// List contents of an archive
    List {
        path: PathBuf,
        /// Discouraged: the value is visible to any same-user process on
        /// the command line; prefer the global --password-stdin flag.
        #[arg(long)]
        password: Option<String>,
    },
    /// Compute checksum of an entry
    Checksum {
        path: PathBuf,
        index: usize,
        #[arg(long)]
        algorithm: Option<String>,
        /// Discouraged: the value is visible to any same-user process on
        /// the command line; prefer the global --password-stdin flag.
        #[arg(long)]
        password: Option<String>,
    },
    /// Create a new folder in an archive
    NewFolder {
        path: PathBuf,
        folder_path: String,
        /// Discouraged: the value is visible to any same-user process on
        /// the command line; prefer the global --password-stdin flag.
        #[arg(long)]
        password: Option<String>,
    },
    /// Register shell context menu entries (legacy COM, Windows 10+)
    ShellInstall,
    /// Unregister shell context menu entries (legacy COM)
    ShellUninstall,
    /// Register the Windows 11 Explorer context menu (sparse MSIX)
    ShellMenuInstall,
    /// Unregister the Windows 11 Explorer context menu (sparse MSIX)
    ShellMenuUninstall,
}


/// Parses the `--encoding` value into the engine policy.
pub fn parse_encoding(value: Option<&str>) -> Result<bit7z_rs::NameEncoding, String> {
    use bit7z_rs::{CodePage, NameEncoding};
    let Some(raw) = value else {
        return Ok(NameEncoding::Auto);
    };
    let lowered = raw.trim().to_ascii_lowercase();
    let code_page = match lowered.as_str() {
        "auto" => return Ok(NameEncoding::Auto),
        "system" | "default" => return Ok(NameEncoding::Default),
        "utf8" | "utf-8" => CodePage::UTF_8,
        "gbk" | "gb2312" => CodePage::GBK,
        "gb18030" => CodePage(54936),
        "big5" => CodePage::BIG5,
        "shift_jis" | "shift-jis" | "sjis" => CodePage::SHIFT_JIS,
        "euc_kr" | "euc-kr" | "euckr" => CodePage::EUC_KR,
        "windows1252" | "windows-1252" | "1252" => CodePage::WINDOWS_1252,
        "cp437" | "437" => CodePage(437),
        other => {
            let number = other
                .strip_prefix("cp")
                .unwrap_or(other)
                .parse::<u32>()
                .map_err(|_| format!("unknown encoding: {raw}"))?;
            CodePage::new(number).ok_or_else(|| format!("invalid code page: {raw}"))?
        }
    };
    Ok(NameEncoding::code_page(code_page))
}

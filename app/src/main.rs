// Disable command line from opening on release mode.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub mod init;
pub mod keys;
pub(crate) mod opener;
mod windows_only_instance;

// Ensure the binary name stays in sync with APP_NAME so that the paths used
// at runtime (data dir, config dir, etc.) match what the binary is called.
const _: () = assert!(
    app_constants::APP_NAME_LOWERCASE
        .as_bytes()
        .eq_ignore_ascii_case(env!("CARGO_BIN_NAME").as_bytes()),
    "app_constants::APP_NAME_LOWERCASE must match the binary name.",
);

use crate::init::crash::CrashHandler;
use crate::init::dirs::init_paths;
use crate::init::environment::{check_for_conpty_dll, stdout_is_a_pty};
use crate::init::resource::load_embedded_fonts;
use crate::init::ui::dump_all_gpui_actions;
use crate::init::workspace::restore_or_create_workspace;
use crate::opener::{OpenBehavior, OpenListener, RawOpenRequest};
use app_action::{NewWindow, OpenArchive, OpenArchiveDialog, Quit};
use app_constants::APP_NAME;
use clap::Parser;
use collections::HashMap;
use crashes::InitCrashHandler;
use futures::StreamExt;
use gpui::{
    App, AppContext, Application, AsyncApp, Bounds, PromptButton, QuitMode, SharedString, TaskExt,
    TitlebarOptions, UpdateGlobal, WindowBounds, WindowKind, WindowOptions, block_on, px, size,
};
use gpui_kit::component::TitleBar;
use gpui_platform;
use release_channel::{AppCommitSha, AppVersion, ReleaseChannel};
use smol::future::poll_once;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use std::{io, process};
use util::ResultExt;
use workspace;

// #[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn build_application() -> Application {
    let platform = gpui_platform::current_platform(false);
    if std::env::var("BIT7Z_EXPERIMENTAL_A11Y").as_deref() == Ok("1") {
        gpui_kit::application()
    } else {
        Application::new_inaccessible(platform)
    }
}

fn files_not_created_on_launch(errors: HashMap<io::ErrorKind, Vec<&Path>>) {
    let message = format!("{} failed to launch", APP_NAME);
    let error_details = errors
        .into_iter()
        .flat_map(|(kind, paths)| {
            #[allow(unused_mut)] // for non-unix platforms
            let mut error_kind_details = match paths.len() {
                0 => return None,
                1 => format!(
                    "{kind} when creating directory {:?}",
                    paths.first().expect("match arm checks for a single entry")
                ),
                _many => format!("{kind} when creating directories {paths:?}"),
            };

            #[cfg(unix)]
            {
                if kind == io::ErrorKind::PermissionDenied {
                    error_kind_details.push_str("\n\nConsider using chown and chmod tools for altering the directories permissions if your user has corresponding rights.\
                        \nFor example, `sudo chown $(whoami):staff ~/.config` and `chmod +uwrx ~/.config`");
                }
            }

            Some(error_kind_details)
        })
        .collect::<Vec<_>>().join("\n\n");

    eprintln!("{message}: {error_details}");
    build_application()
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            if let Ok(window) = cx.open_window(gpui::WindowOptions::default(), |_, cx| {
                cx.new(|_| gpui::Empty)
            }) {
                window
                    .update(cx, |_, window, cx| {
                        let response = window.prompt(
                            gpui::PromptLevel::Critical,
                            &*message,
                            Some(&error_details),
                            &[PromptButton::Ok("OK".into())],
                            cx,
                        );

                        cx.spawn_in(window, async move |_, cx| {
                            response.await?;
                            cx.update(|_, cx| cx.quit())
                        })
                        .detach_and_log_err(cx);
                    })
                    .log_err();
            } else {
                fail_to_open_window(anyhow::anyhow!("{message}: {error_details}"), cx)
            }
        })
}

fn fail_to_open_window_async(e: anyhow::Error, cx: &mut AsyncApp) {
    cx.update(|cx| fail_to_open_window(e, cx));
}

fn fail_to_open_window(e: anyhow::Error, _cx: &mut App) {
    eprintln!(
        "{APP_NAME:?} failed to open a window: {e:?}. See https://zed.dev/docs/linux for troubleshooting steps."
    );
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        process::exit(1);
    }

    // Maybe unify this with gpui::platform::linux::platform::ResultExt::notify_err(..)?
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        use ashpd::desktop::notification::{Notification, NotificationProxy, Priority};
        _cx.spawn(async move |_cx| {
            let Ok(proxy) = NotificationProxy::new().await else {
                process::exit(1);
            };

            let notification_id = "dev.zed.Oops";
            proxy
                .add_notification(
                    notification_id,
                    Notification::new("Zed failed to launch")
                        .body(Some(
                            format!(
                                "{e:?}. See https://zed.dev/docs/linux for troubleshooting steps."
                            )
                            .as_str(),
                        ))
                        .priority(Priority::High)
                        .icon(ashpd::desktop::Icon::with_names(&[
                            "dialog-question-symbolic",
                        ])),
                )
                .await
                .ok();

            process::exit(1);
        })
        .detach();
    }
}
static STARTUP_TIME: OnceLock<Instant> = OnceLock::new();

fn main() {
    STARTUP_TIME.get_or_init(|| Instant::now());

    // Do this before anything can print: a stderr write to a closed pipe
    // panics and kills the app (see the function docs).
    #[cfg(target_os = "windows")]
    init::environment::redirect_pipe_std_streams_to_nul();

    // If this process was re-executed as a Linux sandbox helper, run that mode
    // without returning. Must run before argument parsing: the wrapped command's
    // args are appended verbatim and would otherwise be misinterpreted as Zed's
    // own arguments.
    // sandbox::run_sandbox_launcher_if_invoked();
    //
    // #[cfg(unix)]
    // util::prevent_root_execution();

    let args = Args::parse();

    // `zed --crash-handler` Makes zed operate in minidump crash handler mode
    if let Some(socket) = &args.crash_handler {
        crashes::crash_server(socket.as_path(), paths::logs_dir().clone());
        return;
    }

    #[cfg(target_os = "windows")]
    if args.record_etw_trace {
        let zed_pid = args
            .etw_zed_pid
            .and_then(|pid| if pid >= 0 { Some(pid as u32) } else { None });
        let Some(output_path) = args.etw_output else {
            eprintln!("--etw-output is required for --record-etw-trace");
            process::exit(1);
        };

        let Some(etw_socket) = args.etw_socket else {
            eprintln!("--etw-socket is required for --record-etw-trace");
            process::exit(1);
        };

        if let Err(error) =
            etw_tracing_ui::record_etw_trace(zed_pid, &output_path, etw_socket.as_str())
        {
            eprintln!("ETW trace recording failed: {error:#}");
            process::exit(1);
        }
        return;
    }

    // `zed --printenv` Outputs environment variables as JSON to stdout
    if args.printenv {
        util::shell_env::print_env();
        return;
    }

    if args.dump_all_actions {
        dump_all_gpui_actions();
        return;
    }

    // Set custom data directory.
    if let Some(dir) = &args.user_data_dir {
        paths::set_custom_data_dir(dir);
    }

    let file_errors = init_paths();
    if !file_errors.is_empty() {
        files_not_created_on_launch(file_errors);
        return;
    }

    zlog::init();

    if stdout_is_a_pty() {
        zlog::init_output_stdout();
    } else {
        let result = zlog::init_output_file(paths::log_file(), Some(paths::old_log_file()));
        if let Err(err) = result {
            eprintln!("Could not open log file: {}... Defaulting to stdout", err);
            zlog::init_output_stdout();
        };
    }
    ztracing::init();

    let version = option_env!("ZED_BUILD_ID");
    let app_commit_sha =
        option_env!("ZED_COMMIT_SHA").map(|commit_sha| AppCommitSha::new(commit_sha.to_string()));
    let app_version = AppVersion::load(env!("CARGO_PKG_VERSION"), version, app_commit_sha.clone());

    rayon::ThreadPoolBuilder::new()
        .num_threads(std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2)))
        .stack_size(10 * 1024 * 1024)
        .thread_name(|ix| format!("RayonWorker{}", ix))
        .build_global()
        .unwrap();

    #[cfg(windows)]
    check_for_conpty_dll();

    let app = build_application().with_assets(ely_core::Assets::before(assets::Chained::new(
        // AllAssets, not Assets: `Assets` embeds only the curated default
        // icon list, while `assets::IconName` enumerates the whole catalog —
        // any non-default icon (e.g. X, Pin) would type-check but fail to
        // load at draw time and paint nothing.
        gpui_kit::assets::AllAssets,
        assets::Assets,
    )));

    let background_executor = app.background_executor();

    let (open_listener, mut open_rx) = OpenListener::new();

    let failed_single_instance_check = if *release_channel::RELEASE_CHANNEL == ReleaseChannel::Dev {
        false
    } else {
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            crate::zed::listen_for_cli_connections(open_listener.clone()).is_err()
        }

        #[cfg(target_os = "windows")]
        {
            !windows_only_instance::handle_single_instance(open_listener.clone(), &args)
        }

        #[cfg(target_os = "macos")]
        {
            use zed::mac_only_instance::*;
            ensure_only_instance() != IsOnlyInstance::Yes
        }
    };
    if failed_single_instance_check {
        println!("zed is already running");
        return;
    }

    // let should_install_crash_handler =
    //     client::telemetry::should_install_crash_handler(*release_channel::RELEASE_CHANNEL);

    let should_install_crash_handler = true;

    // Unique per run so concurrent/quick-restart sessions never overwrite
    // each other's dumps.
    let session_id = format!(
        "{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    );

    // Clear dirs left by previous runs before this process creates its own.
    crashes::cleanup_stale_handler_dirs(paths::temp_dir());

    let crash_handler = if should_install_crash_handler {
        Some(
            app.background_executor().spawn(crashes::init(
                InitCrashHandler {
                    session_id,
                    // strip the build and channel information from the version string, we send them separately
                    zed_version: semver::Version::new(
                        app_version.major,
                        app_version.minor,
                        app_version.patch,
                    )
                    .to_string(),
                    binary: app_constants::APP_NAME_LOWERCASE.to_string(),
                    release_channel: release_channel::RELEASE_CHANNEL_NAME.clone(),
                    commit_sha: app_commit_sha
                        .as_ref()
                        .map(|sha| sha.full())
                        .unwrap_or_else(|| "no sha".to_owned()),
                },
                {
                    let background_executor1 = app.background_executor();
                    move |task| {
                        background_executor1.spawn(task).detach();
                    }
                },
                |pid| paths::temp_dir().join(format!("zed-crash-handler-{pid}")),
                move |duration| background_executor.timer(duration),
            )),
        )
    } else {
        crashes::force_backtrace();
        None
    };

    app.on_open_urls({
        let open_listener = open_listener.clone();
        move |urls| {
            open_listener.open(RawOpenRequest {
                urls,
                ..Default::default()
            })
        }
    });
    app.on_reopen(move |cx| {
        cx.spawn(async move |cx| {
            if let Err(e) = restore_or_create_workspace(cx).await {
                fail_to_open_window_async(e, cx)
            }
        })
        .detach();
    });

    app.run(move |cx| {
        gpui_kit::init(cx);
        ely_core::init(cx).expect("ely: assets or fonts failed to initialize");

        OpenListener::set_global(cx, open_listener.clone());

        #[cfg(target_os = "windows")]
        tray::init(
            cx,
            Arc::new(|cx: &mut App| {
                if !workspace::activate_any_window(cx) {
                    let _ = workspace::open_startup_window(cx);
                }
            }),
        );

        load_embedded_fonts(cx);

        // Settings before anything that reads a preference (telemetry, shell
        // menu behavior). Crash reporting runs after: it is opt-in via
        // settings and uploads leftover reports from previous runs.
        settings::init(cx);
        // Appearance reads the theme keys, so it must follow the store; it
        // owns the ely mode now (both libraries converge on one preference).
        appearance::init(cx);
        cx.on_app_quit(|cx| {
            settings::flush(cx);
            async {}
        })
        .detach();

        // Application services (CONTEXT.md 应用服务) live for the whole
        // process; construct them before any window can open. init probes
        // the bit7z runtime once — the archive service reports the outcome
        // and the job service refuses submissions when it failed.
        app_services::init(cx);

        // Test entry: `--windowing-mode` overrides and persists the mode
        // before the startup snapshot is taken below.
        if let Some(mode) = args.windowing_mode {
            let mode = match mode {
                WindowingModeArg::SingleWindow => workspace::WindowingMode::SingleWindow,
                WindowingModeArg::MultiWindow => workspace::WindowingMode::MultiWindow,
            };
            workspace::keys::general::settings()
                .windowing_mode
                .set(mode, cx);
        }

        #[cfg(target_os = "windows")]
        etw_tracing_ui::init(cx);

        {
            let telemetry_on = keys::settings().enabled.get(cx);
            let dsn = keys::settings().dsn.get(cx);
            if telemetry_on && let Some(dsn) = dsn.filter(|dsn| !dsn.trim().is_empty()) {
                let logs_dir = paths::logs_dir().clone();
                let version = env!("CARGO_PKG_VERSION").to_string();
                let channel = release_channel::RELEASE_CHANNEL_NAME.to_string();
                cx.background_executor()
                    .spawn(async move {
                        let sent = crashes::report_pending(&logs_dir, &dsn, &version, &channel);
                        if sent > 0 {
                            log::info!("uploaded {sent} crash report(s)");
                        }
                    })
                    .detach();
            }
        }

        if let Some(mut crash_handler) = crash_handler {
            let crash_handler2 = block_on(poll_once(&mut crash_handler));
            match crash_handler2 {
                Some(crash_handler) => {
                    cx.set_global(CrashHandler(crash_handler));
                }
                None => {
                    cx.spawn(async move |cx| {
                        let client1 = crash_handler.await;
                        cx.update(|cx| {
                            cx.set_global(CrashHandler(client1));
                        });
                    })
                    .detach();
                }
            }
        }

        gpui_router::init(cx);

        // The windowing policy must exist before any window: the open flow
        // reads the mode snapshot. It is read once here — the session never
        // re-reads the setting (CONTEXT.md 窗口模式).
        workspace::WindowingPolicy::set_global(
            workspace::WindowingPolicy {
                windowing_mode: workspace::keys::general::settings().windowing_mode.get(cx),
                build_window_options,
            },
            cx,
        );
        workspace::install(cx);

        // App-level action handlers: menus and toolbar buttons dispatch,
        // these bridge into the open flow (document-level actions keep
        // waiting for the archive-document layer).
        cx.on_action(|_: &OpenArchiveDialog, cx| {
            cx.spawn(async move |cx| {
                let Some(file) = rfd::AsyncFileDialog::new().pick_file().await else {
                    return;
                };
                let path: PathBuf = file.path().into();
                cx.update(|cx| workspace::open_archives(&[path], cx));
            })
            .detach();
        });
        cx.on_action(|action: &OpenArchive, cx| {
            let path = action.clone().0;
            cx.spawn(async move |cx| {
                cx.update(|cx| {
                    workspace::open_archives(&[path], cx);
                });
            })
            .detach();
        });
        cx.on_action(|_: &NewWindow, cx| {
            if let Err(error) = workspace::open_main_window(cx) {
                log::error!("new window failed: {error:#}");
            }
        });
        cx.on_action(|_: &Quit, cx| cx.quit());

        // Startup: open the startup shell for the snapshotted windowing mode
        // (persistence is deferred), then open any archive paths from the
        // command line on top of it.
        let cli_paths = args.paths.clone();
        cx.spawn(async move |cx| {
            if let Err(e) = restore_or_create_workspace(cx).await {
                fail_to_open_window_async(e, cx);
            }
            if !cli_paths.is_empty() {
                cx.update(|cx| workspace::open_archives(&cli_paths, cx));
            }
        })
        .detach();

        // Everything that arrives while running — the single-instance pipe,
        // `on_open_urls` — lands on the same open flow through the listener.
        cx.spawn(async move |cx| {
            while let Some(request) = open_rx.next().await {
                cx.update(|cx| pump_open_request(request, cx));
            }
        })
        .detach();
    });
}

/// Builds the platform window options for every window the workspace layer
/// opens. The built-in TitleBar owns the whole chrome: the system caption is
/// hidden (`appears_transparent`) and the bar itself handles dragging
/// (`app_owns_titlebar_drag`), per TitleBar's compatibility options.
fn build_window_options(_cx: &mut App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(800.0), px(600.0)), _cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(SharedString::new_static("Bit7zFM")),
            ..TitleBar::title_bar_options()
        }),
        focus: false,
        kind: WindowKind::Normal,
        ..WindowOptions::default()
    }
}

/// Runs `run` against the main window's host. Verbs carry no window of
/// their own; the main shell owns their dialogs until the document layer
/// lands (jobs themselves are process-global, so the choice of window is
/// presentation only).
fn with_main_host(
    cx: &mut App,
    what: &str,
    run: impl FnOnce(&mut workspace::AppHost, &mut gpui::Window, &mut gpui::Context<workspace::AppHost>),
) {
    if let Err(error) = workspace::open_main_window(cx) {
        log::error!("{what}: main window unavailable: {error:#}");
        return;
    }
    let Some(registered) = cx.global::<workspace::WindowRegistry>().main_window() else {
        return;
    };
    let Ok(host) = registered.host.downcast::<workspace::AppHost>() else {
        log::error!("{what}: main window host is not an AppHost");
        return;
    };
    let _ = registered.window.update(cx, |_, window, cx| {
        host.update(cx, |host, cx| run(host, window, cx));
    });
}

/// Routes one open request onto the open flow. The archive-document layer
/// will take over the remaining behaviors (compress/properties verbs from
/// the shell menus); decompress and test already run through the jobs seam.
fn pump_open_request(request: RawOpenRequest, cx: &mut App) {
    let paths: Vec<PathBuf> = request.urls.iter().map(PathBuf::from).collect();
    match request.open_behavior.unwrap_or(OpenBehavior::Open) {
        OpenBehavior::Open => {
            if paths.is_empty() {
                return;
            }
            workspace::open_archives(&paths, cx);
        }
        OpenBehavior::Decompress => {
            let Some(archive) = paths.first() else {
                return;
            };
            for extra in &paths[1..] {
                log::info!("decompress verb: extra archive {extra:?} waits for the document layer");
            }
            let archive = archive.clone();
            with_main_host(cx, "decompress verb", |host, window, cx| {
                host.open_extract_dialog(archive, window, cx);
            });
        }
        OpenBehavior::Test => {
            for path in paths {
                let password = request.password.clone();
                with_main_host(cx, "test verb", |host, window, cx| {
                    host.test_archive(path, password, window, cx);
                });
            }
        }
        behavior => {
            log::info!("open behavior {behavior:?} is not handled yet (paths: {paths:?})");
        }
    }
}

/// CLI spelling of `workspace::WindowingMode`.
#[derive(clap::ValueEnum, Clone, Copy, Debug)]
enum WindowingModeArg {
    SingleWindow,
    MultiWindow,
}

/// Command-line arguments. Only positional file paths are accepted.
#[derive(Parser, Debug)]
#[command(name = "bit7zfm", max_term_width = 100)]
struct Args {
    /// Archive paths to open.
    paths: Vec<PathBuf>,

    /// Overrides the persisted windowing mode for this launch (test entry for
    /// the mode switch; the value is also written back to settings).
    #[arg(long, value_enum)]
    windowing_mode: Option<WindowingModeArg>,

    /// Sets a custom directory for all user data (e.g., database, extensions, logs).
    /// This overrides the default platform-specific data directory location:
    #[cfg_attr(target_os = "macos", doc = "`~/Library/Application Support/bit7zfm`.")]
    #[cfg_attr(target_os = "windows", doc = "`%LOCALAPPDATA%\\bit7zfm`.")]
    #[cfg_attr(
        not(any(target_os = "windows", target_os = "macos")),
        doc = "`$XDG_DATA_HOME/bit7zfm`."
    )]
    #[arg(long, value_name = "DIR", value_hint = clap::ValueHint::DirPath)]
    user_data_dir: Option<String>,

    /// Prints system specs.
    ///
    /// Useful for submitting issues on GitHub when encountering a bug that
    /// prevents Zed from starting, so you can't run `zed: copy system specs to
    /// clipboard`
    #[arg(long)]
    system_specs: bool,

    /// Used for recording minidumps on crashes by having Zed run a separate
    /// process communicating over a socket.
    #[arg(long, hide = true)]
    crash_handler: Option<PathBuf>,

    #[arg(long, hide = true)]
    dump_all_actions: bool,

    /// Output current environment variables as JSON to stdout
    #[arg(long, hide = true)]
    printenv: bool,

    /// Record an ETW trace. Must be run as administrator.
    #[cfg(target_os = "windows")]
    #[arg(long, hide = true)]
    record_etw_trace: bool,

    /// The PID of the Zed process to trace for heap analysis.
    #[cfg(target_os = "windows")]
    #[arg(long, hide = true, allow_hyphen_values = true)]
    etw_zed_pid: Option<i64>,

    /// Output path for the ETW trace file.
    #[cfg(target_os = "windows")]
    #[arg(long, hide = true)]
    etw_output: Option<PathBuf>,

    /// Unix socket path for IPC with the parent Zed process.
    #[cfg(target_os = "windows")]
    #[arg(long, hide = true)]
    etw_socket: Option<String>,
}

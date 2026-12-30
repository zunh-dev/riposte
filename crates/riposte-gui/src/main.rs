#![forbid(unsafe_code)]
mod board;
mod decisions;
mod env;
mod icons;
mod intents;
mod keys;
mod launcher;
mod notifications;
mod repo_folder;
mod settings;
mod sidebar;
mod style;
mod terminal;
#[cfg(test)]
mod tests;
mod week;

use decisions::Dialog;
use gpui_cn::{Input, InputEvent, InputState, Skeleton, Spinner, Theme, ThemeMode};
use gpui_kit::{prelude::*, *};
use icons::Glyph;
use riposte_app::config::KeyAction as Binding;
use riposte_app::{
    agent::{SessionHost, SessionTarget},
    backend::{
        ActionOutcome, DashboardSnapshot, DirectMergeRequest, LiveBackend, LiveBackendConfig,
        PrDetailSnapshot, SessionSnapshot, UiBackend, UserAction,
    },
    config::{ConfigReloader, resolve_config_path},
    demo::DemoBackend,
    github::GhCliReader,
    host::SystemTerminalHost,
    program::{ProgramRunner, ProgramSpec, SystemClock},
    store::{SqliteStore, resolve_db_path},
    updates::{UpdateCheckOutcome, check_for_updates, resolve_update_cache_path},
};
use riposte_core::{
    agent::{AgentProvider, FinishMode, WorkflowKind},
    alert::DesktopNotification,
    board::{AttentionGroup, BoardItem},
    clean::clean_single_line as clean,
    pull::PrKey,
    version::{ReleaseNotes, ReleaseVersion},
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use style::*;
use terminal::Pane;
use tokio::runtime::{Handle, Runtime};

gpui_kit::actions!(
    riposte_gui,
    [
        MenuSettings,
        MenuCheckUpdates,
        MenuCommands,
        MenuRefresh,
        MenuHide,
        MenuHideOthers,
        MenuShowAll,
        MenuQuit,
    ]
);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StartupFailure {
    MissingConfig(String),
    Error(String),
}

impl StartupFailure {
    fn is_missing_config(&self) -> bool {
        matches!(self, Self::MissingConfig(_))
    }

    fn message(&self) -> &str {
        match self {
            Self::MissingConfig(msg) | Self::Error(msg) => msg,
        }
    }
}

fn classify_config_startup_error(
    config_path: &std::path::Path,
    err: &riposte_app::config::ConfigError,
) -> StartupFailure {
    let message = clean(&err.to_string());
    // A dangling symlink also fails `read_to_string` with NotFound; require that no link exists at
    // `config_path` before treating startup as a normal first run.
    if matches!(
        err,
        riposte_app::config::ConfigError::Io { source, .. }
            if source.kind() == std::io::ErrorKind::NotFound
    ) && std::fs::symlink_metadata(config_path).is_err()
    {
        StartupFailure::MissingConfig(message)
    } else {
        StartupFailure::Error(message)
    }
}

async fn live(
    notify_tx: Option<tokio::sync::mpsc::Sender<DesktopNotification>>,
    window_active: Arc<AtomicBool>,
) -> Result<LiveBackend, StartupFailure> {
    let config_path =
        resolve_config_path(None).map_err(|e| StartupFailure::Error(clean(&e.to_string())))?;
    let config = ConfigReloader::load(&config_path)
        .map_err(|err| classify_config_startup_error(&config_path, &err))?;
    let db_path =
        resolve_db_path(None).map_err(|e| StartupFailure::Error(clean(&e.to_string())))?;
    let store = SqliteStore::open(db_path)
        .await
        .map_err(|e| StartupFailure::Error(clean(&e.to_string())))?;
    let desktop_path = Arc::new(env::desktop_path());
    let runner: Arc<dyn ProgramRunner> =
        Arc::new(env::DesktopProgramRunner::new(desktop_path.clone()));
    let clock = Arc::new(SystemClock);
    let inner_host = SystemTerminalHost::stdout(Default::default(), runner.clone(), clock.clone());
    let host = notifications::DesktopTerminalHost::new(inner_host, notify_tx, window_active);
    let mut options = LiveBackendConfig::new(
        store,
        config,
        Arc::new(GhCliReader::new(runner.clone())),
        runner,
        Arc::new(env::DesktopAgentEnvProbe::new(desktop_path)),
        Arc::new(host),
        clock,
        jiff::tz::TimeZone::system(),
    );
    options.emit_terminal_escapes = false;
    options.session_host = SessionHost::Embedded;
    LiveBackend::start(options)
        .await
        .map_err(|e| StartupFailure::Error(clean(&e.to_string())))
}

const USAGE: &str =
    "Usage: riposte-gui [--demo] [--light | --dark] [--compact | --wide] [--version] [--help]";

#[derive(Debug, PartialEq)]
enum CliOutcome {
    Run {
        demo: bool,
        mode: ThemeMode,
        dimensions: Size<Pixels>,
    },
    Print(String),
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<CliOutcome, String> {
    let mut demo = false;
    let mut mode = ThemeMode::System;
    let mut dimensions = size(px(1280.), px(800.));
    for arg in args {
        match arg.as_str() {
            "--demo" => demo = true,
            "--compact" => dimensions = size(px(960.), px(680.)),
            "--wide" => dimensions = size(px(1728.), px(1080.)),
            "--dark" => mode = ThemeMode::Dark,
            "--light" => mode = ThemeMode::Light,
            "--version" | "-V" => {
                return Ok(CliOutcome::Print(format!(
                    "riposte-gui {}\n",
                    env!("CARGO_PKG_VERSION")
                )));
            }
            "--help" | "-h" => {
                return Ok(CliOutcome::Print(format!(
                    "{USAGE}\n\n\
                     Options:\n  \
                     --demo       Run with in-memory fixtures (no GitHub or config I/O)\n  \
                     --light      Force light appearance\n  \
                     --dark       Force dark appearance\n  \
                     --compact    Start in a compact 960x680 window\n  \
                     --wide       Start in a wide 1728x1080 window\n  \
                     -V, --version  Print version\n  \
                     -h, --help     Print help\n"
                )));
            }
            _ => return Err(USAGE.into()),
        }
    }
    Ok(CliOutcome::Run {
        demo,
        mode,
        dimensions,
    })
}

fn main() -> Result<(), String> {
    let (demo, mode, dimensions) = match parse_args(std::env::args().skip(1))? {
        CliOutcome::Print(text) => {
            use std::io::Write;
            let _ = std::io::stdout().write_all(text.as_bytes());
            return Ok(());
        }
        CliOutcome::Run {
            demo,
            mode,
            dimensions,
        } => (demo, mode, dimensions),
    };
    let runtime = Runtime::new().map_err(|e| clean(&e.to_string()))?;
    let window_active = Arc::new(AtomicBool::new(true));
    let (notify_tx, notify_rx) = if !demo && notifications::native_notifications_available() {
        let (tx, rx) = tokio::sync::mpsc::channel::<DesktopNotification>(
            notifications::NOTIFICATION_CHANNEL_CAPACITY,
        );
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };
    let handle = runtime.handle().clone();
    gpui_kit::application().run(move |cx| {
        initialize(cx);
        register_menus(cx);
        Theme::change(mode, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None, dimensions, cx,
            ))),
            window_min_size: Some(size(px(900.), px(620.))),
            titlebar: Some(TitlebarOptions {
                title: Some("Riposte".into()),
                ..Default::default()
            }),
            app_id: Some("riposte".into()),
            ..Default::default()
        };
        let rt = handle.clone();
        match gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| {
                if demo {
                    AppShell::new(
                        Ok(Arc::new(DemoBackend::new())),
                        notify_tx,
                        window_active,
                        handle,
                        window,
                        cx,
                    )
                } else {
                    AppShell::loading(notify_tx, window_active, handle, window, cx)
                }
            })
        }) {
            Ok((win, shell)) => {
                bind_menu_actions(win, shell.clone(), cx);
                if let Some(mut rx) = notify_rx {
                    let shell_resp = shell.clone();
                    cx.on_system_notification_response(move |response, cx| {
                        let _ = win.update(cx, |_, window, cx| {
                            shell_resp.update(cx, |s, cx| {
                                s.handle_notification_response(response, window, cx);
                            });
                        });
                    });
                    let shell_deliver = shell.clone();
                    cx.spawn(async move |cx| {
                        while let Some(notif) = rx.recv().await {
                            let closed = cx.update(|cx| {
                                win.update(cx, |_, window, cx| {
                                    shell_deliver.update(cx, |s, cx| {
                                        s.deliver_notification(notif, window, cx);
                                    });
                                })
                                .is_err()
                            });
                            if closed {
                                break;
                            }
                        }
                    })
                    .detach();
                }
                // Native OS termination can bypass both the shortcut and the
                // window close callback. Drain any panes that remain.
                cx.on_app_quit(move |cx| {
                    let closing = shell.update(cx, |s, cx| s.close_panes(cx));
                    let task = closing.map(|(client, targets)| {
                        rt.spawn(async move {
                            Inbox::close_sessions(client.clone(), targets).await;
                            client.shutdown().await;
                        })
                    });
                    async move {
                        if let Some(task) = task {
                            let _ = task.await;
                        }
                    }
                })
                .detach();
                cx.activate(true);
            }
            Err(err) => {
                use std::io::Write;
                let _ = writeln!(
                    std::io::stderr(),
                    "Could not open Riposte. {}",
                    clean(&err.to_string())
                );
                cx.quit();
            }
        }
    });
    Ok(())
}

fn initialize(cx: &mut App) {
    gpui_kit::init(cx);
    gpui_cn::init(cx);
    cx.set_app_identity(
        notifications::APP_BUNDLE_ID,
        notifications::APP_DISPLAY_NAME,
    );
    cx.bind_keys(gpui_cn::terminal::default_key_bindings());
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-,", MenuSettings, None),
        KeyBinding::new("cmd-k", MenuCommands, None),
        KeyBinding::new("cmd-h", MenuHide, None),
        KeyBinding::new("cmd-alt-h", MenuHideOthers, None),
        KeyBinding::new("cmd-q", MenuQuit, None),
    ]);
}

fn register_menus(cx: &mut App) {
    cx.on_action(|_: &MenuHide, cx| cx.hide());
    cx.on_action(|_: &MenuHideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &MenuShowAll, cx| cx.unhide_other_apps());
    cx.set_menus(vec![
        Menu {
            name: "Riposte".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Settings…", MenuSettings),
                MenuItem::action("Check for Updates…", MenuCheckUpdates),
                MenuItem::separator(),
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Hide Riposte", MenuHide),
                MenuItem::action("Hide Others", MenuHideOthers),
                MenuItem::action("Show All", MenuShowAll),
                MenuItem::separator(),
                MenuItem::action("Quit Riposte", MenuQuit),
            ],
        },
        Menu {
            name: "Inbox".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Commands…", MenuCommands),
                MenuItem::action("Refresh", MenuRefresh),
            ],
        },
    ]);
}

fn bind_menu_actions(win: AnyWindowHandle, shell: Entity<AppShell>, cx: &mut App) {
    let route = move |intent: Intent, cx: &mut App| {
        let quit_fallback = matches!(intent, Intent::Quit);
        let handled = win
            .update(cx, |_, window, cx| {
                shell.update(cx, |s, cx| s.menu_intent(intent, window, cx));
            })
            .is_ok();
        if !handled && quit_fallback {
            cx.quit();
        }
    };
    let r = route.clone();
    cx.on_action(move |_: &MenuSettings, cx| r(Intent::Show(Dialog::Settings), cx));
    let r = route.clone();
    cx.on_action(move |_: &MenuCheckUpdates, cx| r(Intent::OpenUpdatesAndCheck, cx));
    let r = route.clone();
    cx.on_action(move |_: &MenuCommands, cx| r(Intent::Show(Dialog::Commands), cx));
    let r = route.clone();
    cx.on_action(move |_: &MenuRefresh, cx| {
        r(Intent::Send(UserAction::Refresh { force_pr: None }), cx)
    });
    cx.on_action(move |_: &MenuQuit, cx| route(Intent::Quit, cx));
}

struct SetupTerminal {
    state: Entity<gpui_cn::terminal::TerminalState>,
    has_output: bool,
    ended: bool,
    exit_code: Option<i32>,
    failed: Option<String>,
}

fn frame_has_visible_text(state: &gpui_cn::terminal::TerminalState) -> bool {
    state
        .frame()
        .rows
        .iter()
        .any(|row| !row.text.trim().is_empty())
}

enum ShellState {
    Loading,
    Ready {
        inbox: Entity<Inbox>,
        backend: Arc<dyn UiBackend>,
    },
    Startup {
        failure: StartupFailure,
        copied: bool,
        retrying: bool,
        setup: Option<SetupTerminal>,
    },
}

#[cfg(test)]
type RetryLoader = Arc<dyn Fn() -> Result<Arc<dyn UiBackend>, StartupFailure> + Send + Sync>;

struct AppShell {
    state: ShellState,
    notify_tx: Option<tokio::sync::mpsc::Sender<DesktopNotification>>,
    window_active: Arc<AtomicBool>,
    runtime: Handle,
    colors: Palette,
    #[cfg(test)]
    retry_override: Option<RetryLoader>,
}

impl AppShell {
    fn register_window_observers(
        window_active: &Arc<AtomicBool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window_active.store(window.is_window_active(), Ordering::Release);
        cx.observe_window_activation(window, |this, window, _| {
            this.window_active
                .store(window.is_window_active(), Ordering::Release);
        })
        .detach();
        Theme::sync_system_appearance(Some(window), cx);
        cx.observe_window_appearance(window, |this, window, cx| {
            Theme::sync_system_appearance(Some(window), cx);
            this.colors = Palette::get(cx);
            if let ShellState::Startup {
                setup: Some(term), ..
            } = &this.state
            {
                term.state
                    .update(cx, |s, cx| s.set_colors(this.colors.terminal(), cx));
            }
            cx.notify();
        })
        .detach();
    }

    fn loading(
        notify_tx: Option<tokio::sync::mpsc::Sender<DesktopNotification>>,
        window_active: Arc<AtomicBool>,
        runtime: Handle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let live_notify_tx = notify_tx.clone();
        let live_window_active = window_active.clone();
        runtime.spawn(async move {
            let result = live(live_notify_tx, live_window_active)
                .await
                .map(|backend| Arc::new(backend) as Arc<dyn UiBackend>);
            if let Err(Ok(backend)) = tx.send(result) {
                backend.shutdown().await;
            }
        });
        Self::loading_from_receiver(rx, notify_tx, window_active, runtime, window, cx)
    }

    fn loading_from_receiver(
        rx: tokio::sync::oneshot::Receiver<Result<Arc<dyn UiBackend>, StartupFailure>>,
        notify_tx: Option<tokio::sync::mpsc::Sender<DesktopNotification>>,
        window_active: Arc<AtomicBool>,
        runtime: Handle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::register_window_observers(&window_active, window, cx);
        window.set_window_title("Riposte");
        window.on_window_should_close(cx, |_, cx| {
            cx.quit();
            true
        });
        let runtime_for_drop = runtime.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = match rx.await {
                Ok(res) => res,
                Err(_) => Err(StartupFailure::Error(
                    "Startup task ended unexpectedly.".into(),
                )),
            };
            let mut pending = Some(result);
            let _ = this.update_in(cx, |this, window, cx| {
                if !matches!(this.state, ShellState::Loading) {
                    return;
                }
                if let Some(res) = pending.take() {
                    match res {
                        Ok(backend) => this.enter_inbox(backend, window, cx),
                        Err(failure) => this.enter_startup(failure, window, cx),
                    }
                }
            });
            if let Some(Ok(backend)) = pending {
                runtime_for_drop.spawn(async move {
                    backend.shutdown().await;
                });
            }
        })
        .detach();
        Self {
            state: ShellState::Loading,
            notify_tx,
            window_active,
            runtime,
            colors: Palette::get(cx),
            #[cfg(test)]
            retry_override: None,
        }
    }

    fn new(
        initial: Result<Arc<dyn UiBackend>, StartupFailure>,
        notify_tx: Option<tokio::sync::mpsc::Sender<DesktopNotification>>,
        window_active: Arc<AtomicBool>,
        runtime: Handle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::register_window_observers(&window_active, window, cx);
        let (state, notify_tx) = match initial {
            Ok(backend) => {
                let inbox = cx.new(|cx| {
                    Inbox::new(
                        backend.clone(),
                        runtime.clone(),
                        window_active.clone(),
                        window,
                        cx,
                    )
                });
                // LiveBackend already owns its clone of `notify_tx`; drop the shell copy so
                // shutting down closes the notification receiver cleanly.
                (ShellState::Ready { inbox, backend }, None)
            }
            Err(failure) => {
                window.set_window_title("Riposte · Setup");
                window.on_window_should_close(cx, |_, cx| {
                    cx.quit();
                    true
                });
                (
                    ShellState::Startup {
                        failure,
                        copied: false,
                        retrying: false,
                        setup: None,
                    },
                    notify_tx,
                )
            }
        };
        Self {
            state,
            notify_tx,
            window_active,
            runtime,
            colors: Palette::get(cx),
            #[cfg(test)]
            retry_override: None,
        }
    }

    fn enter_startup(
        &mut self,
        failure: StartupFailure,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.set_window_title("Riposte · Setup");
        window.on_window_should_close(cx, |_, cx| {
            cx.quit();
            true
        });
        self.state = ShellState::Startup {
            failure,
            copied: false,
            retrying: false,
            setup: None,
        };
        cx.notify();
    }

    fn deliver_notification(
        &mut self,
        notif: DesktopNotification,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let ShellState::Ready { inbox, .. } = &self.state {
            inbox.update(cx, |v, cx| v.deliver_notification(notif, window, cx));
        }
    }

    fn handle_notification_response(
        &mut self,
        response: SystemNotificationResponse,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &self.state {
            ShellState::Ready { inbox, .. } => {
                inbox.update(cx, |v, cx| {
                    v.handle_notification_response(response, window, cx);
                });
            }
            ShellState::Loading | ShellState::Startup { .. } => {
                if response.action_id.is_none() || response.action_id.as_deref() == Some("open") {
                    cx.activate(true);
                    window.activate_window();
                }
            }
        }
    }

    fn enter_inbox(
        &mut self,
        backend: Arc<dyn UiBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let ShellState::Startup {
            setup: Some(term), ..
        } = &mut self.state
        {
            term.state.update(cx, |s, cx| s.close(cx));
        }
        // Release any startup notification sender so switching to Demo or shutting down Live
        // closes the notification bridge task cleanly.
        self.notify_tx = None;
        let inbox = cx.new(|cx| {
            Inbox::new(
                backend.clone(),
                self.runtime.clone(),
                self.window_active.clone(),
                window,
                cx,
            )
        });
        self.state = ShellState::Ready { inbox, backend };
        cx.notify();
    }

    fn start_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(riposte_bin) = env::resolve_riposte_cli(&env::desktop_path()) else {
            if let ShellState::Startup { failure, .. } = &mut self.state {
                *failure = StartupFailure::Error(
                    "Could not locate the bundled riposte CLI binary. Rebuild Riposte or install riposte on PATH.".into(),
                );
                cx.notify();
            }
            return;
        };
        let spec = ProgramSpec::new(riposte_bin).arg("setup");
        self.start_setup_with_spec(spec, window, cx);
    }

    fn start_setup_with_spec(
        &mut self,
        spec: ProgramSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_cn::terminal::{TerminalAppearance, TerminalConfig, TerminalState};
        let appearance = TerminalAppearance::default()
            .with_font_family("JetBrains Mono")
            .with_font_size(px(13.))
            .with_padding(px(14.))
            .with_cursor_blink(Some(false));
        let config = TerminalConfig::default()
            .with_colors(self.colors.terminal())
            .with_appearance(appearance);
        let state = cx.new(|cx| TerminalState::local(terminal::options(spec), config, window, cx));
        self.mount_setup_terminal(state, window, cx);
    }

    #[cfg(test)]
    pub(crate) fn start_setup_fixture(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_cn::terminal::{FixtureSource, TerminalAppearance, TerminalConfig, TerminalState};
        let appearance = TerminalAppearance::default()
            .with_font_family("JetBrains Mono")
            .with_font_size(px(13.))
            .with_padding(px(14.))
            .with_cursor_blink(Some(false));
        let config = TerminalConfig::default()
            .with_colors(self.colors.terminal())
            .with_appearance(appearance);
        let source = FixtureSource::new(text.to_owned());
        let state = cx.new(|cx| TerminalState::new(source, config, window, cx));
        self.mount_setup_terminal(state, window, cx);
    }

    fn mount_setup_terminal(
        &mut self,
        state: Entity<gpui_cn::terminal::TerminalState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_cn::terminal::{TerminalEvent, TerminalStatus};
        if let ShellState::Startup {
            setup: Some(prev), ..
        } = &mut self.state
        {
            prev.state.update(cx, |s, cx| s.close(cx));
        }
        cx.observe(&state, |this, state, cx| {
            if let ShellState::Startup {
                setup: Some(term), ..
            } = &mut this.state
                && !term.has_output
                && frame_has_visible_text(state.read(cx))
            {
                term.has_output = true;
            }
            cx.notify();
        })
        .detach();
        cx.subscribe_in(
            &state,
            window,
            |this, _, event: &TerminalEvent, w, cx| match event {
                TerminalEvent::Exited(exit) => this.handle_setup_exit(exit.code(), None, w, cx),
                TerminalEvent::Failed(err) => this.handle_setup_exit(None, Some(clean(err)), w, cx),
                _ => {}
            },
        )
        .detach();
        let initial_fail = match state.read(cx).status() {
            TerminalStatus::Failed(err) => Some(clean(err)),
            _ => None,
        };
        let has_output = frame_has_visible_text(state.read(cx));
        state.read(cx).focus_handle().clone().focus(window, cx);
        if let ShellState::Startup { setup, .. } = &mut self.state {
            *setup = Some(SetupTerminal {
                state,
                has_output,
                ended: false,
                exit_code: None,
                failed: None,
            });
        }
        if let Some(err) = initial_fail {
            self.handle_setup_exit(None, Some(err), window, cx);
        }
        cx.notify();
    }

    pub(crate) fn handle_setup_exit(
        &mut self,
        code: Option<i32>,
        failed: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let ShellState::Startup {
            setup: Some(term), ..
        } = &mut self.state
        {
            if term.ended {
                return;
            }
            term.ended = true;
            term.exit_code = code;
            term.failed = failed;
            cx.notify();
            if code == Some(0) {
                self.retry_live(window, cx);
            }
        }
    }

    fn leave_setup(&mut self, cx: &mut Context<Self>) {
        if let ShellState::Startup { setup, .. } = &mut self.state
            && let Some(term) = setup.take()
        {
            term.state.update(cx, |s, cx| s.close(cx));
            cx.notify();
        }
    }

    fn retry_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let ShellState::Startup { retrying, .. } = &mut self.state {
            if *retrying {
                return;
            }
            *retrying = true;
            cx.notify();
        } else {
            return;
        }
        #[cfg(test)]
        if let Some(loader) = self.retry_override.clone() {
            match loader() {
                Ok(backend) => self.enter_inbox(backend, window, cx),
                Err(err) => {
                    if let ShellState::Startup {
                        failure, retrying, ..
                    } = &mut self.state
                    {
                        *failure = err;
                        *retrying = false;
                        cx.notify();
                    }
                }
            }
            return;
        }
        let runtime_for_drop = self.runtime.clone();
        let task = self
            .runtime
            .spawn(live(self.notify_tx.clone(), self.window_active.clone()));
        cx.spawn_in(window, async move |this, cx| {
            let result = match task.await {
                Ok(Ok(backend)) => Ok(Arc::new(backend) as Arc<dyn UiBackend>),
                Ok(Err(err)) => Err(err),
                Err(err) => Err(StartupFailure::Error(clean(&err.to_string()))),
            };
            let mut pending = Some(result);
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(res) = pending.take() {
                    match res {
                        Ok(backend) => this.enter_inbox(backend, window, cx),
                        Err(err) => {
                            if let ShellState::Startup {
                                failure, retrying, ..
                            } = &mut this.state
                            {
                                *failure = err;
                                *retrying = false;
                                cx.notify();
                            }
                        }
                    }
                }
            });
            if let Some(Ok(backend)) = pending {
                runtime_for_drop.spawn(async move {
                    backend.shutdown().await;
                });
            }
        })
        .detach();
    }

    fn menu_intent(&mut self, intent: Intent, window: &mut Window, cx: &mut Context<Self>) {
        match &self.state {
            ShellState::Ready { inbox, .. } => {
                inbox.update(cx, |v, cx| v.act(intent, window, cx));
            }
            ShellState::Loading | ShellState::Startup { .. } if matches!(intent, Intent::Quit) => {
                let _ = self.close_panes(cx);
                cx.quit();
            }
            ShellState::Loading | ShellState::Startup { .. } => {}
        }
    }

    fn close_panes(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(Arc<dyn UiBackend>, Vec<SessionTarget>)> {
        match &mut self.state {
            ShellState::Loading => None,
            ShellState::Ready { inbox, backend } => {
                let targets = inbox.update(cx, |v, cx| v.close_panes(cx));
                Some((backend.clone(), targets))
            }
            ShellState::Startup { setup, .. } => {
                if let Some(term) = setup.take() {
                    term.state.update(cx, |s, cx| s.close(cx));
                }
                None
            }
        }
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.state {
            ShellState::Loading => {
                let c = self.colors;
                div()
                    .size_full()
                    .bg(rgb(c.paper))
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(28.))
                    .child(
                        col()
                            .id("startup-loader")
                            .test_support()
                            .items_center()
                            .gap(px(14.))
                            .child(icons::toolbar_logo(window, cx))
                            .child(
                                row()
                                    .gap(px(10.))
                                    .child(
                                        Spinner::new("startup-loader-spinner")
                                            .size(px(18.))
                                            .text_color(rgb(c.accent))
                                            .accessibility_label("Starting Riposte"),
                                    )
                                    .child(bold("Starting Riposte…", 18., c.ink)),
                            )
                            .child(label(
                                "Opening your workspace and local cache.",
                                13.5,
                                c.sub,
                            )),
                    )
            }
            ShellState::Ready { inbox, .. } => div().size_full().child(inbox.clone()),
            ShellState::Startup {
                setup: Some(term),
                retrying,
                ..
            } => {
                let c = self.colors;
                let show_setup_loader =
                    !term.has_output && !term.ended && term.failed.is_none() && !*retrying;
                let status = if *retrying {
                    if term.exit_code == Some(0) {
                        "Setup complete — loading Inbox…".to_owned()
                    } else {
                        "Checking configuration…".to_owned()
                    }
                } else if let Some(err) = &term.failed {
                    format!("Could not start setup · {err}")
                } else if term.ended {
                    match term.exit_code {
                        Some(0) => "Setup completed. Click Retry if Inbox did not open.".to_owned(),
                        Some(code) => format!("Setup exited with status {code}."),
                        None => "Setup ended.".to_owned(),
                    }
                } else if show_setup_loader {
                    "Starting Riposte setup — checking your environment…".to_owned()
                } else {
                    "Follow the prompts below. Riposte will open automatically when setup finishes."
                        .to_owned()
                };
                let retry_label = if *retrying { "Checking…" } else { "Retry" };
                col()
                    .size_full()
                    .bg(rgb(c.term))
                    .child(
                        row()
                            .px(px(18.))
                            .py(px(10.))
                            .gap(px(10.))
                            .bg(rgb(c.chrome))
                            .border_b_1()
                            .border_color(rgb(c.cut))
                            .flex_shrink_0()
                            .child(icons::toolbar_logo(window, cx))
                            .child(
                                col()
                                    .flex_1()
                                    .gap(px(2.))
                                    .child(bold("Riposte setup", 15., c.ink))
                                    .child(label(status, 12.5, c.sub).truncate()),
                            )
                            .when(term.ended, |e| {
                                e.child(
                                    primary_body(c)
                                        .id("Run setup again")
                                        .test_support()
                                        .cursor_pointer()
                                        .child(bold("Run setup again", 13., c.on_fill))
                                        .on_click(cx.listener(|this, _, w, cx| {
                                            this.start_setup(w, cx);
                                        })),
                                )
                            })
                            .child(
                                action_body(c)
                                    .id("Retry")
                                    .test_support()
                                    .cursor_pointer()
                                    .gap(px(6.))
                                    .when(*retrying, |e| {
                                        e.child(
                                            Spinner::new("setup-retry-spinner")
                                                .size(px(13.))
                                                .text_color(rgb(c.accent))
                                                .accessibility_label("Checking configuration"),
                                        )
                                    })
                                    .child(bold(retry_label, 13., c.second))
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        this.retry_live(w, cx);
                                    })),
                            )
                            .child(
                                action_body(c)
                                    .id("Try demo mode")
                                    .test_support()
                                    .cursor_pointer()
                                    .child(bold("Try demo mode", 13., c.second))
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        this.enter_inbox(Arc::new(DemoBackend::new()), w, cx);
                                    })),
                            )
                            .child(
                                action_body(c)
                                    .id("Back")
                                    .test_support()
                                    .cursor_pointer()
                                    .child(bold("Back", 13., c.second))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.leave_setup(cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .child(
                                gpui_cn::terminal::Terminal::new("setup-pty", &term.state)
                                    .size_full(),
                            )
                            .when(show_setup_loader, |e| {
                                e.child(
                                    div()
                                        .id("setup-pty-loader")
                                        .test_support()
                                        .absolute()
                                        .inset_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .bg(rgb(c.term))
                                        .child(
                                            col()
                                                .items_center()
                                                .gap(px(12.))
                                                .px(px(24.))
                                                .py(px(20.))
                                                .bg(rgb(c.side))
                                                .border_1()
                                                .border_color(rgb(c.cut))
                                                .rounded(px(12.))
                                                .child(
                                                    Spinner::new("setup-pty-spinner")
                                                        .size(px(22.))
                                                        .text_color(rgb(c.accent))
                                                        .accessibility_label(
                                                            "Starting Riposte setup",
                                                        ),
                                                )
                                                .child(bold("Starting Riposte setup…", 15., c.ink))
                                                .child(label(
                                                    "Checking GitHub, local repositories, and coding agents.",
                                                    13.,
                                                    c.sub,
                                                )),
                                        ),
                                )
                            }),
                    )
            }
            ShellState::Startup {
                failure,
                copied,
                retrying,
                setup: None,
            } => {
                let c = self.colors;
                let missing = failure.is_missing_config();
                let error = failure.message();
                let heading = if missing {
                    "Welcome to Riposte"
                } else {
                    "Riposte couldn't start"
                };
                let intro = if missing {
                    "Run interactive setup right here to discover your GitHub repositories, local clones, and coding agents — or explore Riposte with offline demo data."
                } else {
                    "Fix the issue below or run interactive setup to inspect your configuration — or explore Riposte with offline demo data."
                };
                let copy_label = if *copied { "Copied" } else { "Copy command" };
                let retry_label = if *retrying { "Checking…" } else { "Retry" };
                div()
                    .size_full()
                    .bg(rgb(c.paper))
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(28.))
                    .child(
                        col()
                            .w(px(580.))
                            .bg(rgb(c.side))
                            .border_1()
                            .border_color(rgb(c.cut))
                            .rounded(px(14.))
                            .p(px(24.))
                            .gap(px(16.))
                            .child(
                                row()
                                    .gap(px(12.))
                                    .child(icons::toolbar_logo(window, cx))
                                    .child(bold(heading, 20., c.ink)),
                            )
                            .child(label(intro, 14., c.second))
                            .when(missing, |e| {
                                e.child(
                                    col()
                                        .id("startup-welcome-note")
                                        .test_support()
                                        .gap(px(4.))
                                        .p(px(12.))
                                        .bg(rgb(c.paper))
                                        .border_1()
                                        .border_color(rgb(c.cut))
                                        .rounded(px(8.))
                                        .child(bold("First-time setup", 12., c.sub))
                                        .child(label(
                                            "No config.toml exists yet. Setup is strictly read-only on GitHub and saves your configuration only after you confirm.",
                                            13.,
                                            c.second,
                                        )),
                                )
                            })
                            .when(!missing, |e| {
                                e.child(
                                    col()
                                        .id("startup-error-details")
                                        .test_support()
                                        .gap(px(4.))
                                        .p(px(12.))
                                        .bg(rgb(c.paper))
                                        .border_1()
                                        .border_color(rgb(c.cut))
                                        .rounded(px(8.))
                                        .child(bold("Details", 12., c.sub))
                                        .child(label(error, 13., c.bad)),
                                )
                            })
                            .child(
                                row()
                                    .p(px(10.))
                                    .pl(px(14.))
                                    .bg(rgb(c.paper))
                                    .border_1()
                                    .border_color(rgb(c.cut))
                                    .rounded(px(8.))
                                    .gap(px(12.))
                                    .child(mono("riposte setup", 13.5, c.ink).flex_1())
                                    .child(
                                        action_body(c)
                                            .id("Copy command")
                                            .test_support()
                                            .cursor_pointer()
                                            .child(bold(copy_label, 13., c.second))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    "riposte setup".into(),
                                                ));
                                                if let ShellState::Startup { copied, .. } =
                                                    &mut this.state
                                                {
                                                    *copied = true;
                                                    cx.notify();
                                                }
                                            })),
                                    ),
                            )
                            .child(
                                row()
                                    .gap(px(10.))
                                    .child(
                                        primary_body(c)
                                            .id("Run setup")
                                            .test_support()
                                            .cursor_pointer()
                                            .child(bold("Run setup", 13., c.on_fill))
                                            .on_click(cx.listener(|this, _, w, cx| {
                                                this.start_setup(w, cx);
                                            })),
                                    )
                                    .child(
                                        action_body(c)
                                            .id("Retry")
                                            .test_support()
                                            .cursor_pointer()
                                            .gap(px(6.))
                                            .when(*retrying, |e| {
                                                e.child(
                                                    Spinner::new("startup-retry-spinner")
                                                        .size(px(13.))
                                                        .text_color(rgb(c.accent))
                                                        .accessibility_label(
                                                            "Checking configuration",
                                                        ),
                                                )
                                            })
                                            .child(bold(retry_label, 13., c.second))
                                            .on_click(cx.listener(|this, _, w, cx| {
                                                this.retry_live(w, cx);
                                            })),
                                    )
                                    .child(
                                        action_body(c)
                                            .id("Try demo mode")
                                            .test_support()
                                            .cursor_pointer()
                                            .child(bold("Try demo mode", 13., c.second))
                                            .on_click(cx.listener(|this, _, w, cx| {
                                                this.enter_inbox(
                                                    Arc::new(DemoBackend::new()),
                                                    w,
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(space())
                                    .child(
                                        action_body(c)
                                            .id("Quit")
                                            .test_support()
                                            .cursor_pointer()
                                            .child(bold("Quit", 13., c.second))
                                            .on_click(|_, _, cx| cx.quit()),
                                    ),
                            ),
                    )
            }
        }
    }
}

#[derive(Clone)]
enum Intent {
    Preferences(settings::Action),
    Category(Option<AttentionGroup>),
    Fold(AttentionGroup, bool),
    ClearSearch,
    Team(Option<String>),
    Select(PrKey),
    Next,
    Highlight(usize),
    Details,
    Edit,
    EndEdit,
    RestoreSearch,
    Preview(PrKey),
    Scroll(bool, bool),
    Explain(&'static str),
    Done,
    History,
    Search,
    Board,
    ToolbarBack,
    Week,
    SetWeek(bool),
    Theme(ThemeMode),
    Show(Dialog),
    OpenSettingsPage(settings::Page),
    OpenUpdatesAndCheck,
    Cancel,
    Dismiss,
    DismissToast(u64),
    RemoveNotification(u64),
    ClearNotifications,
    SetNotificationFilter(notifications::NotificationFilter),
    OpenNotificationPr(u64, PrKey),
    DismissUpdate,
    CheckUpdates,
    FindRepoFolder(String),
    ChooseRepoFolder(String),
    LinkRepoFolder(String, String),
    Send(UserAction),
    Pick(PrKey, Option<AgentProvider>),
    ConfigureLaunch(launcher::Choice),
    SelectMergeMethod(riposte_core::agent::MergeMethod),
    FallbackDefendFromMerge(PrKey),
    Focus,
    Expand,
    Collapse,
    DismissTerminal,
    Quit,
    ConfirmQuit,
}

struct Inbox {
    client: Arc<dyn UiBackend>,
    runtime: Handle,
    snapshot: Arc<DashboardSnapshot>,
    _updates: Task<()>,
    focus: FocusHandle,
    search: Entity<InputState>,
    draft: Entity<InputState>,
    query: String,
    saved_search: Option<(String, Option<PrKey>)>,
    details_focus: bool,
    dialog_scroll: ScrollHandle,
    auto_notice_scroll: ScrollHandle,
    week_scroll: ScrollHandle,
    command_scroll: ScrollHandle,
    highlight: usize,
    team: Option<String>,
    category: Option<AttentionGroup>,
    awaiting_initial_board: bool,
    folded: std::collections::BTreeSet<AttentionGroup>,
    fold_generations: BTreeMap<AttentionGroup, u64>,
    last_fold: Option<AttentionGroup>,
    before_search: Option<PrKey>,
    selected: Option<PrKey>,
    show_done: bool,
    all_history: bool,
    history_expand_gen: u64,
    week: bool,
    dialog: Option<Dialog>,
    dialog_generation: u64,
    settings: Option<settings::Editor>,
    notifications: notifications::NotificationCenter,
    dialog_feedback: Option<String>,
    available_update: Option<ReleaseVersion>,
    available_update_notes: Option<ReleaseNotes>,
    update_dismissed: bool,
    update_status: Option<String>,
    update_checking: bool,
    pending: Vec<UserAction>,
    overrides: BTreeMap<PrKey, AgentProvider>,
    launch_choice: Option<launcher::Choice>,
    workflow_menu: Entity<gpui_cn::MenuState>,
    repo_discovery: BTreeMap<String, repo_folder::RepoFolderState>,
    repo_scan_generation: u64,
    choosing_repo_folder: bool,
    allow_system_notifications: bool,
    window_active: Arc<AtomicBool>,
    delivered_notifications: BTreeMap<String, notifications::DeliveredNotification>,
    #[cfg(test)]
    repo_finder_override: Option<repo_folder::RepoFinderHook>,
    #[cfg(test)]
    repo_inspector_override: Option<repo_folder::RepoInspectorHook>,
    panes: BTreeMap<PrKey, Pane>,
    expanded: bool,
    collapsed: bool,
    height: Option<Pixels>,
    resize_start: Option<(Pixels, Pixels)>,
    detail_scroll: ScrollHandle,
    list_scroll: ScrollHandle,
    colors: Palette,
    snapshot_received_at: std::time::Instant,
    refresh_spin_started: Option<std::time::Instant>,
    refresh_spin_task: Option<Task<()>>,
    quitting: bool,
}

impl Inbox {
    fn new(
        client: Arc<dyn UiBackend>,
        runtime: Handle,
        window_active: Arc<AtomicBool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut rx = client.subscribe();
        let snapshot = rx.borrow_and_update().clone();
        window.set_window_title(&clean(&snapshot.alerts.tab_title));
        let updates = cx.spawn_in(window, async move |this, cx| {
            while rx.changed().await.is_ok() {
                let fresh = rx.borrow_and_update().clone();
                if this
                    .update_in(cx, |this, window, cx| this.receive(fresh, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search pull requests"));
        let draft = cx.new(|cx| InputState::new(window, cx).placeholder("Type a reply…"));
        cx.subscribe_in(
            &search,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Focus) {
                    this.remember_search();
                }
                if matches!(event, InputEvent::Change) {
                    let query = input.read(cx).value().trim().to_lowercase();
                    if this.query.is_empty() != query.is_empty() {
                        this.fold_generations.clear();
                    }
                    if this.query.is_empty() && !query.is_empty() {
                        this.awaiting_initial_board = false;
                        this.before_search = this
                            .saved_search
                            .as_ref()
                            .and_then(|(_, key)| key.clone())
                            .or_else(|| this.selected.clone());
                    } else if !this.query.is_empty() && query.is_empty() {
                        this.selected = this.before_search.take();
                    }
                    let before_selected = this.selected.clone();
                    this.query = query;
                    this.reselect(window, cx);
                    if this.selected != before_selected {
                        this.all_history = false;
                    }
                    this.list_scroll.set_offset(Point::default());
                    cx.notify();
                }
            },
        )
        .detach();
        cx.subscribe(&draft, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.highlight = 0;
                this.command_scroll.set_offset(Point::default());
            }
            cx.notify()
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            this.window_active.store(active, Ordering::Release);
            if active {
                this.dismiss_notifications_on_focus(cx);
                cx.notify();
            }
            this.dispatch(UserAction::SetFocused { focused: active }, window, cx);
        })
        .detach();
        cx.observe_window_appearance(window, |this, window, cx| {
            Theme::sync_system_appearance(Some(window), cx);
            this.sync_palette(cx);
        })
        .detach();
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |w, cx| {
            let _ = weak.update(cx, |this, cx| this.act(Intent::Quit, w, cx));
            false
        });
        let weak = cx.weak_entity();
        cx.intercept_keystrokes(move |ev, window, cx| {
            let _ = weak.update(cx, |this, cx| {
                if let Some(intent) = this.accelerator(&ev.keystroke, window, cx) {
                    cx.stop_propagation();
                    window.prevent_default();
                    this.act(intent, window, cx);
                }
            });
        })
        .detach();
        Theme::sync_system_appearance(Some(window), cx);
        Self::motion(&snapshot, cx);
        let awaiting_initial_board = snapshot.board.items.is_empty() && !snapshot.refresh.has_cache;
        let category = Some(
            snapshot
                .board
                .items
                .first()
                .map_or(AttentionGroup::NeedsYou, |i| i.group),
        );
        let allow_system_notifications =
            !snapshot.is_demo && notifications::native_notifications_available();
        let initial_alert_feed_seq = snapshot.alerts.alert_feed.last().map_or(0, |item| item.seq);
        let initial_overflow_batch_id = snapshot
            .alerts
            .alert_feed_overflow
            .as_ref()
            .map_or(0, |o| o.batch_id);
        let mut notifications = notifications::NotificationCenter::default();
        notifications.last_alert_feed_seq = initial_alert_feed_seq;
        notifications.last_overflow_batch_id = initial_overflow_batch_id;
        let mut inbox = Self {
            client,
            runtime,
            snapshot,
            _updates: updates,
            focus,
            search,
            draft,
            query: String::new(),
            saved_search: None,
            details_focus: false,
            dialog_scroll: ScrollHandle::new(),
            auto_notice_scroll: ScrollHandle::new(),
            week_scroll: ScrollHandle::new(),
            command_scroll: ScrollHandle::new(),
            highlight: 0,
            team: None,
            category,
            awaiting_initial_board,
            folded: Default::default(),
            fold_generations: BTreeMap::new(),
            last_fold: None,
            before_search: None,
            selected: None,
            show_done: false,
            all_history: false,
            history_expand_gen: 0,
            week: false,
            dialog: None,
            dialog_generation: 0,
            settings: None,
            notifications,
            dialog_feedback: None,
            available_update: None,
            available_update_notes: None,
            update_dismissed: false,
            update_status: None,
            update_checking: false,
            pending: vec![],
            overrides: BTreeMap::new(),
            launch_choice: None,
            workflow_menu: cx.new(gpui_cn::MenuState::new),
            repo_discovery: BTreeMap::new(),
            repo_scan_generation: 0,
            choosing_repo_folder: false,
            allow_system_notifications,
            window_active,
            delivered_notifications: BTreeMap::new(),
            #[cfg(test)]
            repo_finder_override: None,
            #[cfg(test)]
            repo_inspector_override: None,
            panes: BTreeMap::new(),
            expanded: false,
            collapsed: false,
            height: None,
            resize_start: None,
            detail_scroll: ScrollHandle::new(),
            list_scroll: ScrollHandle::new(),
            colors: Palette::get(cx),
            snapshot_received_at: cx.background_executor().now(),
            refresh_spin_started: None,
            refresh_spin_task: None,
            quitting: false,
        };
        inbox.sync_refresh_spin(cx);
        inbox.reselect(window, cx);
        if !inbox.snapshot.is_demo && inbox.snapshot.config.updates_check {
            inbox.check_updates(false, window, cx);
        }

        inbox
    }

    pub fn check_updates(&mut self, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.snapshot.is_demo {
            if force {
                let msg = "Demo mode does not check the network.".to_owned();
                self.update_status = Some(msg.clone());
                self.push_feedback(msg, notifications::NotificationTone::Info, cx);
                cx.notify();
            }
            return;
        }
        if self.update_checking {
            return;
        }
        let Some(current) = ReleaseVersion::parse(env!("CARGO_PKG_VERSION")) else {
            return;
        };
        self.update_checking = true;
        let enabled = self.snapshot.config.updates_check;
        let desktop_path = Arc::new(env::desktop_path());
        let runner = env::DesktopProgramRunner::new(desktop_path);
        let cache_path = resolve_update_cache_path();
        let task = self.runtime.spawn(async move {
            check_for_updates(
                current,
                enabled,
                force,
                cache_path.as_deref(),
                &runner,
                &SystemClock,
            )
            .await
        });
        cx.spawn_in(window, async move |this, cx| {
            let outcome = task.await.ok();
            let _ = this.update_in(cx, |this, _, cx| {
                this.update_checking = false;
                if let Some(outcome) = outcome {
                    this.apply_update_outcome(outcome, force, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn apply_update_outcome(
        &mut self,
        outcome: UpdateCheckOutcome,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            UpdateCheckOutcome::UpdateAvailable { latest, notes, .. } => {
                if self.available_update != Some(latest) || force {
                    self.update_dismissed = false;
                }
                self.available_update = Some(latest);
                self.available_update_notes = notes;
                if matches!(self.dialog, Some(Dialog::ReleaseNotes(_))) {
                    self.dialog = Some(Dialog::ReleaseNotes(latest));
                }
                self.update_status = Some(format!("Riposte {latest} is available."));
                self.push_update_notification(latest, cx);
            }
            UpdateCheckOutcome::UpToDate { current, .. } => {
                self.available_update = None;
                self.available_update_notes = None;
                if matches!(self.dialog, Some(Dialog::ReleaseNotes(_))) {
                    self.dialog = None;
                }
                let _ = self
                    .notifications
                    .remove_by_tag(notifications::UPDATE_NOTIFICATION_TAG);
                let msg = format!("Riposte {current} is up to date.");
                self.update_status = Some(msg.clone());
                if force {
                    self.push_feedback(msg, notifications::NotificationTone::Success, cx);
                }
            }
            UpdateCheckOutcome::Disabled => {
                self.update_status = Some("Automatic update checks are off.".into());
            }
            UpdateCheckOutcome::Unavailable { reason } => {
                let msg = clean(&reason);
                self.update_status = Some(msg.clone());
                if force {
                    self.push_app_notification(
                        "Update check failed",
                        msg,
                        notifications::NotificationTone::Error,
                        None,
                        cx,
                    );
                }
            }
        }
    }

    fn motion(s: &DashboardSnapshot, cx: &mut App) {
        Theme::update(cx, |theme| {
            theme.reduce_motion = if s.config.motion {
                gpui_cn::ReduceMotion::System
            } else {
                gpui_cn::ReduceMotion::On
            }
        });
    }

    pub(crate) fn is_manual_refreshing(&self) -> bool {
        self.pending
            .iter()
            .any(|a| matches!(a, UserAction::Refresh { force_pr: None }))
    }

    pub(crate) fn is_refreshing(&self) -> bool {
        self.snapshot.refresh.refreshing
            || self
                .pending
                .iter()
                .any(|a| matches!(a, UserAction::Refresh { .. }))
    }

    pub(crate) fn is_background_refreshing(&self) -> bool {
        self.snapshot.refresh.refreshing
            && !self.is_manual_refreshing()
            && !self.snapshot.refresh.signed_out
            && self.snapshot.refresh.offline_since.is_none()
            && !self.snapshot.refresh.rate_limited
    }

    pub(crate) fn is_initial_loading(&self) -> bool {
        self.snapshot.board.items.is_empty()
            && !self.snapshot.refresh.has_cache
            && !self.snapshot.refresh.signed_out
            && self.snapshot.refresh.offline_since.is_none()
            && self.is_refreshing()
    }

    pub(crate) fn shows_refresh_spinner(&self) -> bool {
        self.is_refreshing()
            && !self.snapshot.refresh.signed_out
            && self.snapshot.refresh.offline_since.is_none()
    }

    pub(crate) fn shows_manual_refresh_spinner(&self) -> bool {
        self.is_manual_refreshing()
    }

    pub(crate) fn refresh_status_label(&self, cx: &App) -> String {
        let s = &self.snapshot;
        let r = &s.refresh;
        if self.is_manual_refreshing() {
            if r.signed_out || r.offline_since.is_some() || r.rate_limited {
                "Retrying…".into()
            } else {
                "Refreshing…".into()
            }
        } else if r.signed_out {
            "Signed out — click to retry".into()
        } else if r.offline_since.is_some() {
            "Offline — click to retry".into()
        } else if r.rate_limited {
            "Rate limited — click to retry".into()
        } else if self.is_background_refreshing() {
            "Syncing in background…".into()
        } else if s.is_demo {
            "Demo mode · Refresh".into()
        } else if let Some(last) = r.last_complete_refresh_at {
            let base_age = (s.captured_at.as_second() - last.as_second()).max(0) as u64;
            let elapsed = cx
                .background_executor()
                .now()
                .saturating_duration_since(self.snapshot_received_at)
                .as_secs();
            let age_secs = base_age.saturating_add(elapsed);
            if age_secs < 60 {
                "Up to date · just now".into()
            } else {
                format!(
                    "Up to date · {} ago",
                    riposte_core::week::format_compact_age(age_secs)
                )
            }
        } else {
            "Refresh".into()
        }
    }

    pub(crate) fn refresh_aria_label(&self, cx: &App) -> String {
        let status = self.refresh_status_label(cx);
        if status == "Refresh" {
            status
        } else if status == "Demo mode · Refresh" {
            "Refresh · Demo mode".into()
        } else {
            format!("Refresh · {status}")
        }
    }

    pub(crate) fn refresh_tooltip(&self, cx: &App) -> String {
        let label = self.refresh_status_label(cx);
        let hint = self.hint(Binding::Refresh);
        if hint.is_empty() {
            label
        } else {
            format!("{label}   {hint}")
        }
    }

    pub(crate) fn refresh_icon_angle(&self, cx: &App) -> Option<Radians> {
        if !self.shows_manual_refresh_spinner() || Theme::holds_still(cx) {
            return None;
        }
        let started = self.refresh_spin_started?;
        let elapsed = cx
            .background_executor()
            .now()
            .saturating_duration_since(started);
        let phase = (elapsed.as_secs_f64() / 0.9).fract() as f32;
        Some(radians(phase * std::f32::consts::TAU))
    }

    pub(crate) fn sync_refresh_spin(&mut self, cx: &mut Context<Self>) {
        if self.shows_manual_refresh_spinner() && !Theme::holds_still(cx) {
            if self.refresh_spin_started.is_none() {
                self.refresh_spin_started = Some(cx.background_executor().now());
            }
            if self.refresh_spin_task.is_none() {
                self.refresh_spin_task = Some(cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(33))
                            .await;
                        let keep_going = this
                            .update(cx, |this, cx| {
                                let active =
                                    this.shows_manual_refresh_spinner() && !Theme::holds_still(cx);
                                if !active {
                                    this.refresh_spin_started = None;
                                    this.refresh_spin_task = None;
                                }
                                cx.notify();
                                active
                            })
                            .unwrap_or(false);
                        if !keep_going {
                            break;
                        }
                    }
                }));
            }
        } else {
            self.refresh_spin_started = None;
            self.refresh_spin_task = None;
        }
    }

    fn receive(
        &mut self,
        fresh: Arc<DashboardSnapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.snapshot == fresh {
            return;
        }
        if self.snapshot.config.motion != fresh.config.motion {
            Self::motion(&fresh, cx);
        }
        if self.snapshot.alerts.tab_title != fresh.alerts.tab_title {
            window.set_window_title(&clean(&fresh.alerts.tab_title));
        }
        if self.dialog == Some(Dialog::Notices)
            && self.snapshot.config.auto_exposure != fresh.config.auto_exposure
        {
            self.auto_notice_scroll = ScrollHandle::new();
            self.dialog_feedback = None;
            if fresh.config.auto_exposure.is_none() {
                self.dialog = None;
                self.focus.focus(window, cx);
            }
        }
        let previous_group = self.item().map(|item| item.group);
        let prev_repos = self.snapshot.config.repo_mappings.clone();
        if self.snapshot.captured_at != fresh.captured_at
            || self.snapshot.refresh.last_complete_refresh_at
                != fresh.refresh.last_complete_refresh_at
        {
            self.snapshot_received_at = cx.background_executor().now();
        }
        self.snapshot = fresh;
        self.sync_repo_discovery(&prev_repos);
        self.prune_resolved_notifications(cx);
        if self
            .team
            .as_ref()
            .is_some_and(|team| !self.snapshot.config.team_keys.contains(team))
        {
            self.team = None;
        }
        if self.awaiting_initial_board {
            if let Some(first) = self.snapshot.board.items.first() {
                if self.query.is_empty() && self.team.is_none() {
                    self.category = Some(first.group);
                    self.folded.remove(&first.group);
                }
                self.awaiting_initial_board = false;
            } else if self.snapshot.refresh.has_cache && !self.snapshot.refresh.refreshing {
                self.awaiting_initial_board = false;
            }
        }
        if let Some(previous) = previous_group {
            self.follow_selection(previous);
        }
        // Alerts for the PR we just followed are already in view.
        self.ingest_alert_feed(window, cx);
        self.sync_refresh_spin(cx);
        self.check_dialog();
        self.reselect(window, cx);
        cx.notify();
    }

    fn current(&self) -> Option<&PrDetailSnapshot> {
        self.snapshot.pr_details.get(self.selected.as_ref()?)
    }

    fn matches(&self, item: &BoardItem) -> bool {
        if self
            .team
            .as_ref()
            .is_some_and(|t| Some(t) != item.team.as_ref())
        {
            return false;
        }
        if self.query.is_empty() {
            return true;
        }
        let role = match item.role {
            riposte_core::agent::Role::Author => "mine you",
            riposte_core::agent::Role::Reviewer => "review",
            riposte_core::agent::Role::Lander => "bot",
        };
        let workflow = item
            .eligible_workflows
            .first()
            .copied()
            .map(decisions::workflow_name)
            .unwrap_or_default();
        let text = format!(
            "{} {} {} {} {} {} {} {role} {workflow}",
            item.group.label(),
            item.row_status
                .activity
                .as_ref()
                .map_or_default(riposte_core::board::RowActivity::dashboard_text),
            item.title,
            item.author,
            item.key.slug(),
            item.status_sentence,
            item.team.as_deref().unwrap_or_default()
        )
        .to_lowercase()
        .replace('è', "e");
        self.query
            .split_whitespace()
            .all(|word| text.contains(&word.replace('è', "e")))
    }

    fn visible(&self) -> Vec<&BoardItem> {
        let mut done = 0;
        self.snapshot
            .board
            .items
            .iter()
            .filter(|item| {
                if !self.shown(item.group) || !self.matches(item) {
                    return false;
                }
                if item.group == AttentionGroup::DoneToday {
                    done += 1;
                }
                self.show_done || !self.query.is_empty() || done <= 5
            })
            .collect()
    }

    fn reselect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.visible();
        if !items.iter().any(|i| Some(&i.key) == self.selected.as_ref()) {
            self.selected = items.first().map(|i| i.key.clone());
            self.all_history = false;
            self.detail_scroll.set_offset(Point::default());
        }
        self.sync_launcher(window, cx);
        self.sync_panes(window, cx);
        self.ensure_repo_folder_discovery(window, cx);
        self.dismiss_selected_pr_notification(window, cx);
    }
}

fn target(s: &SessionSnapshot) -> SessionTarget {
    SessionTarget {
        session_id: s.session.session_id.clone(),
        pr_key: s.session.pr_key.clone(),
    }
}

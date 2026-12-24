#![forbid(unsafe_code)]
mod board;
mod decisions;
mod env;
mod icons;
mod intents;
mod keys;
mod launcher;
mod settings;
mod sidebar;
mod style;
mod terminal;
#[cfg(test)]
mod tests;
mod week;

use decisions::Dialog;
use gpui_cn::{Input, InputEvent, InputState, Theme, ThemeMode};
use gpui_kit::{prelude::*, *};
use icons::Glyph;
use riposte_app::config::KeyAction as Binding;
use riposte_app::{
    agent::{SessionHost, SessionTarget},
    backend::{
        ActionOutcome, DashboardSnapshot, LiveBackend, LiveBackendConfig, PrDetailSnapshot,
        SessionSnapshot, UiBackend, UserAction,
    },
    config::{ConfigReloader, resolve_config_path},
    demo::DemoBackend,
    github::GhCliReader,
    host::SystemTerminalHost,
    program::{ProgramRunner, SystemClock},
    store::{SqliteStore, resolve_db_path},
};
use riposte_core::{
    agent::{AgentProvider, FinishMode, WorkflowKind},
    board::{AttentionGroup, BoardItem},
    clean::clean_single_line as clean,
    pull::PrKey,
};
use std::{collections::BTreeMap, sync::Arc};
use style::*;
use terminal::Pane;
use tokio::runtime::{Handle, Runtime};

gpui_kit::actions!(
    riposte_gui,
    [
        MenuSettings,
        MenuCommands,
        MenuRefresh,
        MenuHide,
        MenuHideOthers,
        MenuShowAll,
        MenuQuit,
    ]
);

async fn live() -> Result<LiveBackend, String> {
    let config_path = resolve_config_path(None).map_err(|e| clean(&e.to_string()))?;
    let config = ConfigReloader::load(&config_path).map_err(|e| clean(&e.to_string()))?;
    let db_path = resolve_db_path(None).map_err(|e| clean(&e.to_string()))?;
    let store = SqliteStore::open(db_path)
        .await
        .map_err(|e| clean(&e.to_string()))?;
    let desktop_path = Arc::new(env::desktop_path());
    let runner: Arc<dyn ProgramRunner> =
        Arc::new(env::DesktopProgramRunner::new(desktop_path.clone()));
    let clock = Arc::new(SystemClock);
    let host = SystemTerminalHost::stdout(Default::default(), runner.clone(), clock.clone());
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
        .map_err(|e| clean(&e.to_string()))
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
    let initial: Result<Arc<dyn UiBackend>, String> = if demo {
        Ok(Arc::new(DemoBackend::new()))
    } else {
        runtime
            .block_on(live())
            .map(|backend| Arc::new(backend) as Arc<dyn UiBackend>)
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
            ..Default::default()
        };
        let rt = handle.clone();
        match gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| AppShell::new(initial, handle, window, cx))
        }) {
            Ok((win, shell)) => {
                bind_menu_actions(win, shell.clone(), cx);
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
    cx.on_action(move |_: &MenuCommands, cx| r(Intent::Show(Dialog::Commands), cx));
    let r = route.clone();
    cx.on_action(move |_: &MenuRefresh, cx| {
        r(Intent::Send(UserAction::Refresh { force_pr: None }), cx)
    });
    cx.on_action(move |_: &MenuQuit, cx| route(Intent::Quit, cx));
}

enum ShellState {
    Ready {
        inbox: Entity<Inbox>,
        backend: Arc<dyn UiBackend>,
    },
    Startup {
        error: String,
        copied: bool,
        retrying: bool,
    },
}

struct AppShell {
    state: ShellState,
    runtime: Handle,
    colors: Palette,
}

impl AppShell {
    fn new(
        initial: Result<Arc<dyn UiBackend>, String>,
        runtime: Handle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Theme::sync_system_appearance(Some(window), cx);
        cx.observe_window_appearance(window, |this, window, cx| {
            Theme::sync_system_appearance(Some(window), cx);
            this.colors = Palette::get(cx);
            cx.notify();
        })
        .detach();
        let state = match initial {
            Ok(backend) => {
                let inbox = cx.new(|cx| Inbox::new(backend.clone(), runtime.clone(), window, cx));
                ShellState::Ready { inbox, backend }
            }
            Err(error) => {
                window.set_window_title("Riposte · Setup");
                window.on_window_should_close(cx, |_, cx| {
                    cx.quit();
                    true
                });
                ShellState::Startup {
                    error: clean(&error),
                    copied: false,
                    retrying: false,
                }
            }
        };
        Self {
            state,
            runtime,
            colors: Palette::get(cx),
        }
    }

    fn enter_inbox(
        &mut self,
        backend: Arc<dyn UiBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inbox = cx.new(|cx| Inbox::new(backend.clone(), self.runtime.clone(), window, cx));
        self.state = ShellState::Ready { inbox, backend };
        cx.notify();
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
        let task = self.runtime.spawn(live());
        cx.spawn_in(window, async move |this, cx| {
            let result = match task.await {
                Ok(Ok(backend)) => Ok(Arc::new(backend) as Arc<dyn UiBackend>),
                Ok(Err(err)) => Err(err),
                Err(err) => Err(clean(&err.to_string())),
            };
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(backend) => this.enter_inbox(backend, window, cx),
                Err(err) => {
                    if let ShellState::Startup {
                        error, retrying, ..
                    } = &mut this.state
                    {
                        *error = err;
                        *retrying = false;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn menu_intent(&mut self, intent: Intent, window: &mut Window, cx: &mut Context<Self>) {
        match &self.state {
            ShellState::Ready { inbox, .. } => {
                inbox.update(cx, |v, cx| v.act(intent, window, cx));
            }
            ShellState::Startup { .. } if matches!(intent, Intent::Quit) => cx.quit(),
            ShellState::Startup { .. } => {}
        }
    }

    fn close_panes(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(Arc<dyn UiBackend>, Vec<SessionTarget>)> {
        match &self.state {
            ShellState::Ready { inbox, backend } => {
                let targets = inbox.update(cx, |v, cx| v.close_panes(cx));
                Some((backend.clone(), targets))
            }
            ShellState::Startup { .. } => None,
        }
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.state {
            ShellState::Ready { inbox, .. } => div().size_full().child(inbox.clone()),
            ShellState::Startup {
                error,
                copied,
                retrying,
            } => {
                let c = self.colors;
                let missing = error.to_lowercase().contains("not found")
                    || error.to_lowercase().contains("no such file");
                let heading = if missing {
                    "Finish Riposte setup"
                } else {
                    "Riposte couldn't start"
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
                            .w(px(560.))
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
                            .child(label(
                                "Run setup in your terminal to create config.toml and verify your GitHub and agent tools, then retry here — or explore Riposte with offline demo data.",
                                14.,
                                c.second,
                            ))
                            .child(
                                col()
                                    .gap(px(4.))
                                    .p(px(12.))
                                    .bg(rgb(c.paper))
                                    .border_1()
                                    .border_color(rgb(c.cut))
                                    .rounded(px(8.))
                                    .child(bold("Details", 12., c.sub))
                                    .child(label(error, 13., c.bad)),
                            )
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
                                            .id("Retry")
                                            .test_support()
                                            .cursor_pointer()
                                            .child(bold(retry_label, 13., c.on_fill))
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
    Week,
    Theme(ThemeMode),
    Show(Dialog),
    Cancel,
    Dismiss,
    Send(UserAction),
    Pick(PrKey, Option<AgentProvider>),
    ConfigureLaunch(launcher::Choice),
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
    week_scroll: ScrollHandle,
    command_scroll: ScrollHandle,
    highlight: usize,
    team: Option<String>,
    category: Option<AttentionGroup>,
    folded: std::collections::BTreeSet<AttentionGroup>,
    last_fold: Option<AttentionGroup>,
    before_search: Option<PrKey>,
    selected: Option<PrKey>,
    show_done: bool,
    all_history: bool,
    week: bool,
    dialog: Option<Dialog>,
    dialog_generation: u64,
    settings: Option<settings::Editor>,
    notice: Option<String>,
    pending: Vec<UserAction>,
    overrides: BTreeMap<PrKey, AgentProvider>,
    launch_choice: Option<launcher::Choice>,
    workflow_menu: Entity<gpui_cn::MenuState>,
    panes: BTreeMap<PrKey, Pane>,
    expanded: bool,
    collapsed: bool,
    height: Option<Pixels>,
    resize_start: Option<(Pixels, Pixels)>,
    detail_scroll: ScrollHandle,
    list_scroll: ScrollHandle,
    colors: Palette,
    quitting: bool,
}

impl Inbox {
    fn new(
        client: Arc<dyn UiBackend>,
        runtime: Handle,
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
                    if this.query.is_empty() && !query.is_empty() {
                        this.before_search = this
                            .saved_search
                            .as_ref()
                            .and_then(|(_, key)| key.clone())
                            .or_else(|| this.selected.clone());
                    } else if !this.query.is_empty() && query.is_empty() {
                        this.selected = this.before_search.take();
                    }
                    this.query = query;
                    this.reselect(window, cx);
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
            this.dispatch(
                UserAction::SetFocused {
                    focused: window.is_window_active(),
                },
                window,
                cx,
            );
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
        let category = Some(
            snapshot
                .board
                .items
                .first()
                .map_or(AttentionGroup::NeedsYou, |i| i.group),
        );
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
            week_scroll: ScrollHandle::new(),
            command_scroll: ScrollHandle::new(),
            highlight: 0,
            team: None,
            category,
            folded: Default::default(),
            last_fold: None,
            before_search: None,
            selected: None,
            show_done: false,
            all_history: false,
            week: false,
            dialog: None,
            dialog_generation: 0,
            settings: None,
            notice: None,
            pending: vec![],
            overrides: BTreeMap::new(),
            launch_choice: None,
            workflow_menu: cx.new(gpui_cn::MenuState::new),
            panes: BTreeMap::new(),
            expanded: false,
            collapsed: false,
            height: None,
            resize_start: None,
            detail_scroll: ScrollHandle::new(),
            list_scroll: ScrollHandle::new(),
            colors: Palette::get(cx),
            quitting: false,
        };
        inbox.reselect(window, cx);

        inbox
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
            self.dialog_scroll = ScrollHandle::new();
            if fresh.config.auto_exposure.is_none() {
                self.dialog = None;
                self.focus.focus(window, cx);
            }
        }
        let pairing = self
            .current_pane()
            .is_some_and(|p| p.state.read(cx).focus_handle().is_focused(window));
        self.snapshot = fresh;
        let changing_session = self.pending.iter().any(|action| match action {
            UserAction::StartWorkflow { pr_key, .. } => Some(pr_key) == self.selected.as_ref(),
            UserAction::StopSession { target, .. } => {
                Some(&target.pr_key) == self.selected.as_ref()
            }
            _ => false,
        });
        if (pairing || changing_session)
            && let Some(group) = self.item().map(|i| i.group)
        {
            self.reveal(group);
        }
        if self
            .team
            .as_ref()
            .is_some_and(|team| !self.snapshot.config.team_keys.contains(team))
        {
            self.team = None;
        }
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
            self.detail_scroll.set_offset(Point::default());
        }
        self.sync_launcher(window, cx);
        self.sync_panes(window, cx);
    }
}

fn target(s: &SessionSnapshot) -> SessionTarget {
    SessionTarget {
        session_id: s.session.session_id.clone(),
        pr_key: s.session.pr_key.clone(),
    }
}

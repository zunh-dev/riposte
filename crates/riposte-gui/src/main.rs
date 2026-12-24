#![forbid(unsafe_code)]
mod board;
mod decisions;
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
    agent::{SessionHost, SessionTarget, SystemAgentEnvProbe},
    backend::{
        ActionOutcome, DashboardSnapshot, LiveBackend, LiveBackendConfig, PrDetailSnapshot,
        SessionSnapshot, UiBackend, UserAction,
    },
    config::{ConfigReloader, resolve_config_path},
    demo::DemoBackend,
    github::GhCliReader,
    host::SystemTerminalHost,
    program::{SystemClock, SystemProgramRunner},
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

async fn live() -> Result<LiveBackend, Box<dyn std::error::Error>> {
    let config = ConfigReloader::load(&resolve_config_path(None)?)?;
    let store = SqliteStore::open(resolve_db_path(None)?).await?;
    let runner = Arc::new(SystemProgramRunner);
    let clock = Arc::new(SystemClock);
    let host = SystemTerminalHost::stdout(Default::default(), runner.clone(), clock.clone());
    let mut options = LiveBackendConfig::new(
        store,
        config,
        Arc::new(GhCliReader::new(runner.clone())),
        runner,
        Arc::new(SystemAgentEnvProbe),
        Arc::new(host),
        clock,
        jiff::tz::TimeZone::system(),
    );
    options.emit_terminal_escapes = false;
    options.session_host = SessionHost::Embedded;
    Ok(LiveBackend::start(options).await?)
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
    let backend: Arc<dyn UiBackend> = if demo {
        Arc::new(DemoBackend::new())
    } else {
        Arc::new(runtime.block_on(live()).map_err(|e| {
            format!(
                "{} · Check riposte setup or try --demo.",
                clean(&e.to_string())
            )
        })?)
    };
    let handle = runtime.handle().clone();
    gpui_kit::application().run(move |cx| {
        initialize(cx);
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
        let shutdown = backend.clone();
        let rt = handle.clone();
        match gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| Inbox::new(backend, handle, window, cx))
        }) {
            Ok((_, view)) => {
                // Native OS termination can bypass both the shortcut and the
                // window close callback. Drain any panes that remain.
                cx.on_app_quit(move |cx| {
                    let targets = view.update(cx, |v, cx| v.close_panes(cx));
                    let client = shutdown.clone();
                    let task = rt.spawn(async move {
                        Inbox::close_sessions(client.clone(), targets).await;
                        client.shutdown().await;
                    });
                    async move {
                        let _ = task.await;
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

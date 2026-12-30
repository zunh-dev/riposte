use super::*;
use Intent::Preferences;
use gpui_cn::{Textarea, TextareaState};
use riposte_app::{
    agent::AgentEnvProbe,
    config::{
        AgentMessageAlerts, Config, format_refresh_duration, format_toast_duration,
        resolve_config_path,
    },
    flows::{DoctorCheck, DoctorSeverity, run_doctor},
    program::SystemClock,
    settings::{Edit, SettingsDocument, edit, field, validate},
    skills::{
        EMBEDDED_VERSION, SkillFileStatus, SkillInstallAction, SkillInstallState, SkillName,
        inspect_skills, install_skills, load_embedded_skills,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    General,
    Notifications,
    Agents,
    Hours,
    Teams,
    Shortcuts,
    Updates,
    Health,
    File,
}
use Page::*;

const PAGES: [(Page, &str, Glyph); 9] = [
    (General, "General", Glyph::Sliders),
    (Notifications, "Notifications", Glyph::Bell),
    (Agents, "Agents", Glyph::Terminal),
    (Hours, "Working hours", Glyph::Clock),
    (Teams, "Teams", Glyph::Branch),
    (Shortcuts, "Shortcuts", Glyph::Keys),
    (Updates, "Updates", Glyph::Download),
    (Health, "Health", Glyph::Approved),
    (File, "config.toml", Glyph::File),
];

#[derive(Clone)]
pub enum Action {
    Page(Page),
    Change(Edit),
    Focus(usize),
    RefreshHealth,
    InstallSkills,
    CheckUpdates,
    Save,
}

pub struct HealthSnapshot {
    pub checks: Vec<DoctorCheck>,
    pub skills: Vec<SkillFileStatus>,
}

enum Field {
    Input(Entity<InputState>),
    Toggle(&'static str, &'static str, bool),
    Agent(&'static str, AgentProvider),
    AgentMessages(AgentMessageAlerts),
    Finish(usize, FinishMode),
}

struct Setting {
    name: String,
    note: String,
    field: Field,
}

pub struct Editor {
    original: Arc<SettingsDocument>,
    text: String,
    config: Result<Config, String>,
    error: Option<String>,
    page: Page,
    fields: Vec<Setting>,
    raw: Option<Entity<TextareaState>>,
    cursor: Option<usize>,
    pub saving: bool,
    pub health: Option<HealthSnapshot>,
    pub health_loading: bool,
    pub skills_installing: bool,
    pub health_summary: Option<String>,
}

impl Editor {
    fn new(original: SettingsDocument) -> Self {
        let text = original.text().to_owned();
        Self {
            original: Arc::new(original),
            config: validate(&text),
            text,
            error: None,
            page: General,
            fields: vec![],
            raw: None,
            cursor: None,
            saving: false,
            health: None,
            health_loading: false,
            skills_installing: false,
            health_summary: None,
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.text != self.original.text()
    }

    fn can_save(&self) -> bool {
        !self.saving && self.config.is_ok() && self.is_dirty()
    }

    fn update_text(&mut self, text: String) {
        self.config = validate(&text);
        self.text = text;
        self.error = None;
    }

    fn change(&mut self, change: Edit) {
        if self.saving {
            return;
        }
        match edit(&self.text, change) {
            Ok(text) => self.update_text(text),
            Err(error) => self.error = Some(error),
        }
    }

    fn show(&mut self, page: Page, w: &mut Window, cx: &mut Context<Inbox>) {
        self.page = page;
        self.cursor = None;
        self.raw = None;
        self.fields.clear();
        if page == File {
            let raw = cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(12, 12)
                    .default_value(self.text.clone())
            });
            cx.subscribe(&raw, |view, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(s) = &mut view.settings
                    && s.raw.as_ref() == Some(&input)
                    && !s.saving
                {
                    s.update_text(input.read(cx).value().to_string());
                    cx.notify();
                }
            })
            .detach();
            raw.focus_handle(cx).focus(w, cx);
            self.raw = Some(raw);
            return;
        }
        let Ok(cfg) = &self.config else { return };
        let mut push = |name: &str, note: &str, field| {
            self.fields.push(Setting {
                name: name.into(),
                note: note.into(),
                field,
            })
        };
        let mut input = |value: String, change: Edit| {
            let state = cx.new(|cx| InputState::new(w, cx).default_value(clean(&value)));
            cx.subscribe(&state, move |view, input, event: &InputEvent, cx| {
                let Some(editor) = &mut view.settings else {
                    return;
                };
                if editor.page != page {
                    return;
                }
                if matches!(event, InputEvent::Change) {
                    let mut patch = change.clone();
                    match &mut patch {
                        Edit::Text(_, _, text)
                        | Edit::OptionalText(_, _, text)
                        | Edit::Team(_, _, text) => *text = input.read(cx).value().to_string(),
                        Edit::Toggle(..) => return,
                    }
                    editor.change(patch);
                } else if matches!(event, InputEvent::Focus) {
                    editor.cursor = editor
                        .fields
                        .iter()
                        .position(|f| matches!(&f.field,Field::Input(v) if *v==input));
                }
                cx.notify();
            })
            .detach();
            Field::Input(state)
        };
        match page {
            General => {
                push(
                    "Interface motion",
                    "Allow transitions",
                    Field::Toggle("look", "motion", cfg.look.motion),
                );
                push(
                    "Emoji in titles",
                    "Include the fencer in the window title",
                    Field::Toggle("look", "emoji", cfg.look.emoji),
                );
                push(
                    "Refresh while active",
                    "How often to check PRs while focused (15s–10m)",
                    input(
                        field(&self.text, "refresh", "focused")
                            .unwrap_or_else(|| format_refresh_duration(cfg.refresh.focused_secs)),
                        Edit::Text("refresh", "focused", String::new()),
                    ),
                );
                push(
                    "Refresh in background",
                    "How often to check PRs while unfocused (30s–30m)",
                    input(
                        field(&self.text, "refresh", "unfocused")
                            .unwrap_or_else(|| format_refresh_duration(cfg.refresh.unfocused_secs)),
                        Edit::Text("refresh", "unfocused", String::new()),
                    ),
                );
            }
            Notifications => {
                push(
                    "OS notifications",
                    "Show native banners when Riposte is in the background",
                    Field::Toggle("alerts", "notify", cfg.alerts.notify),
                );
                push(
                    "Notification sound",
                    "Play a sound with OS notifications",
                    Field::Toggle("alerts", "sound", cfg.alerts.sound),
                );
                push(
                    "In-app popups",
                    "Show floating toast cards while Riposte is focused",
                    Field::Toggle("alerts", "in_app", cfg.alerts.in_app),
                );
                push(
                    "Popup duration",
                    "Auto-hide floating toasts after 3s–60s, or stay",
                    input(
                        field(&self.text, "alerts", "toast_duration").unwrap_or_else(|| {
                            format_toast_duration(cfg.alerts.toast_duration_secs)
                        }),
                        Edit::Text("alerts", "toast_duration", String::new()),
                    ),
                );
                push(
                    "Agent terminal alerts",
                    "Where embedded agent messages appear",
                    Field::AgentMessages(cfg.alerts.agent_messages),
                );
                push(
                    "Quiet hours",
                    "Suppress OS banners during HH:MM-HH:MM (blank for off)",
                    input(
                        field(&self.text, "alerts", "quiet").unwrap_or_default(),
                        Edit::OptionalText("alerts", "quiet", String::new()),
                    ),
                );
                push(
                    "External agent alerts",
                    "Push alerts to your phone for external agent sessions",
                    Field::Toggle("alerts", "phone", cfg.alerts.phone),
                );
            }
            Agents => {
                push(
                    "Default agent",
                    "Used for new workflows",
                    Field::Agent("default", cfg.agent.default),
                );
                push(
                    "Weekly report",
                    "Used for local drafts",
                    Field::Agent("report", cfg.agent.report),
                );
                push(
                    "Watch comment wait",
                    "Quiet wait after comments or pushes before waking (0s–5m)",
                    input(
                        field(&self.text, "watch", "settle")
                            .unwrap_or_else(|| format_refresh_duration(cfg.watch.settle_secs)),
                        Edit::Text("watch", "settle", String::new()),
                    ),
                );
                push(
                    "Watch max wait",
                    "Upper cap on continuous burst settling (30s–15m)",
                    input(
                        field(&self.text, "watch", "max_settle")
                            .unwrap_or_else(|| format_refresh_duration(cfg.watch.max_settle_secs)),
                        Edit::Text("watch", "max_settle", String::new()),
                    ),
                );
                push(
                    "Watch poll interval",
                    "Fallback GitHub poll while watching (15s–5m)",
                    input(
                        field(&self.text, "watch", "poll")
                            .unwrap_or_else(|| format_refresh_duration(cfg.watch.poll_secs)),
                        Edit::Text("watch", "poll", String::new()),
                    ),
                );
            }
            Hours => {
                for (key, name, note, default) in [
                    (
                        "work_hours",
                        "Work hours",
                        "Local time in 24-hour format",
                        "09:00-17:00",
                    ),
                    (
                        "respond_within",
                        "Overdue after",
                        "Counts only working hours",
                        "8h",
                    ),
                ] {
                    push(
                        name,
                        note,
                        input(
                            field(&self.text, "me", key).unwrap_or_else(|| default.into()),
                            Edit::Text("me", key, String::new()),
                        ),
                    );
                }
            }
            Teams => {
                for (index, team) in cfg.teams.iter().enumerate() {
                    push(
                        "Team key",
                        &team.repos.join(", "),
                        input(team.key.clone(), Edit::Team(index, "key", String::new())),
                    );
                    push(
                        "Finish mode",
                        "Hold asks before approval or merge. Auto skips that step.",
                        Field::Finish(index, team.finish),
                    );
                }
            }
            Shortcuts => {
                for (binding, name) in [
                    (Binding::Merge, "Direct merge ready PR"),
                    (Binding::Browser, "Open in browser"),
                    (Binding::Find, "Find pull requests"),
                    (Binding::PickAgent, "Pick agent"),
                    (Binding::Week, "Week"),
                    (Binding::Help, "Keyboard shortcuts"),
                ] {
                    let key = binding.config_name();
                    let bindings = cfg.keys.keys_for(binding);
                    if let [value] = bindings {
                        push(
                            name,
                            &format!("keys.{key}"),
                            input(
                                value.to_config_str(),
                                Edit::Text("keys", key, String::new()),
                            ),
                        );
                    }
                }
            }
            Updates => {
                push(
                    "Automatic update checks",
                    "Check GitHub Releases at most once every 24 hours",
                    Field::Toggle("updates", "check", cfg.updates.check),
                );
            }
            Health | File => {}
        }
    }
}

fn demo_health_snapshot() -> HealthSnapshot {
    let checks = vec![
        DoctorCheck {
            category: "gh".into(),
            name: "GitHub CLI (gh)".into(),
            severity: DoctorSeverity::Ok,
            detail: "Demo mode (read-only offline fixtures)".into(),
            remedy: None,
        },
        DoctorCheck {
            category: "config".into(),
            name: "Configuration".into(),
            severity: DoctorSeverity::Ok,
            detail: "In-memory demo config.toml".into(),
            remedy: None,
        },
        DoctorCheck {
            category: "skills".into(),
            name: "Agent skills".into(),
            severity: DoctorSeverity::Ok,
            detail: format!("All 4 demo skills match v{EMBEDDED_VERSION}"),
            remedy: None,
        },
    ];
    let mut skills = Vec::new();
    for provider in AgentProvider::ALL {
        for skill in SkillName::ALL {
            skills.push(SkillFileStatus {
                skill,
                target_path: std::path::PathBuf::from(format!(
                    "/demo/{}/{}/SKILL.md",
                    provider.id(),
                    skill.as_str()
                )),
                providers: vec![provider],
                state: SkillInstallState::UpToDate {
                    version: EMBEDDED_VERSION.to_owned(),
                },
            });
        }
    }
    HealthSnapshot { checks, skills }
}

pub(crate) fn provider_skill_summary(
    provider: AgentProvider,
    files: &[SkillFileStatus],
) -> (String, bool) {
    let matching: Vec<_> = files
        .iter()
        .filter(|f| f.providers.contains(&provider))
        .collect();
    if matching.is_empty() {
        return ("Not inspected".into(), false);
    }
    let dir_count = matching
        .iter()
        .filter_map(|f| f.target_path.parent().and_then(std::path::Path::parent))
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        .max(1);
    let mut up_to_date = 0usize;
    let mut missing = 0usize;
    let mut outdated = 0usize;
    let mut hand_edited = 0usize;
    let mut distinct_skills = std::collections::BTreeSet::new();
    for file in &matching {
        distinct_skills.insert(file.skill);
        match &file.state {
            SkillInstallState::UpToDate { .. } => up_to_date += 1,
            SkillInstallState::NotInstalled => missing += 1,
            SkillInstallState::OutdatedManaged { .. } => outdated += 1,
            SkillInstallState::HandEdited { .. } => hand_edited += 1,
        }
    }
    let total_skills = SkillName::ALL.len();
    if missing == 0 && outdated == 0 && hand_edited == 0 {
        let ok_skills = distinct_skills.len();
        let summary = if dir_count > 1 {
            format!("Up to date ({ok_skills}/{total_skills} · {dir_count} dirs)")
        } else {
            format!("Up to date ({ok_skills}/{total_skills})")
        };
        return (summary, ok_skills == total_skills);
    }
    let multi_dir = dir_count > 1;
    let mut parts = Vec::new();
    let mut push_part = |count: usize, status: &str| {
        if count == 0 {
            return;
        }
        if multi_dir && parts.is_empty() {
            let unit = if count == 1 { "file" } else { "files" };
            parts.push(format!("{count} {unit} {status}"));
        } else {
            parts.push(format!("{count} {status}"));
        }
    };
    push_part(up_to_date, "up to date");
    push_part(missing, "missing");
    push_part(outdated, "outdated");
    push_part(hand_edited, "hand-edited");
    let joined = parts.join(" · ");
    let summary = if multi_dir {
        format!("{joined} ({dir_count} dirs)")
    } else {
        joined
    };
    (summary, false)
}

impl Inbox {
    pub fn open_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_on_page(General, w, cx);
    }

    pub fn open_settings_on_page(
        &mut self,
        initial_page: Page,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let backend = self.client.clone();
        let task = cx.background_spawn(async move { backend.open_settings() });
        let generation = self.dialog_generation;
        cx.spawn_in(w, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |v, w, cx| {
                if v.dialog != Some(Dialog::Settings) || v.dialog_generation != generation {
                    return;
                }
                match result {
                    Ok(doc) => {
                        let mut editor = Editor::new(doc);
                        let target = if editor.config.is_ok()
                            || matches!(initial_page, File | Health | Updates)
                        {
                            initial_page
                        } else {
                            File
                        };
                        editor.show(target, w, cx);
                        v.settings = Some(editor);
                        if matches!(target, Health | Updates) {
                            v.load_health(w, cx);
                        }
                    }
                    Err(message) => {
                        v.push_app_notification(
                            "Settings error",
                            clean(&message),
                            notifications::NotificationTone::Error,
                            None,
                            cx,
                        );
                        v.act(Intent::Cancel, w, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn settings_key(&self, k: &str, primary: bool, shift: bool, w: &Window) -> Option<Intent> {
        if k == "escape" || primary && k == "w" {
            return Some(Intent::Cancel);
        }
        let s = self.settings.as_ref()?;
        if primary {
            if k == "s" {
                return Some(Preferences(Action::Save));
            }
            let i = k.parse::<usize>().ok()?.checked_sub(1)?;
            return Some(Preferences(Action::Page(PAGES.get(i)?.0)));
        }
        if k == "tab" && !s.fields.is_empty() {
            let n = s.fields.len();
            let index = match (s.cursor, shift) {
                (Some(i), true) => (i + n - 1) % n,
                (Some(i), false) => (i + 1) % n,
                (None, true) => n - 1,
                (None, false) => 0,
            };
            return Some(Preferences(Action::Focus(index)));
        }
        if !self.focus.is_focused(w) {
            return None;
        }
        if matches!(k, "up" | "down") {
            let i = PAGES.iter().position(|(page, ..)| *page == s.page)?;
            let n = PAGES.len();
            return Some(Preferences(Action::Page(
                PAGES[(i + if k == "up" { n - 1 } else { 1 }) % n].0,
            )));
        }
        let field = &s.fields.get(s.cursor?)?.field;
        if !matches!(k, "space" | "enter" | "left" | "right") {
            return None;
        }
        let change = match field {
            Field::Toggle(section, key, v) => Edit::Toggle(section, key, !v),
            Field::Agent(key, agent) => {
                let providers = AgentProvider::ALL;
                let i = providers.iter().position(|p| p == agent)?;
                let n = providers.len();
                let next = providers[(i + if k == "left" { n - 1 } else { 1 }) % n];
                Edit::Text("agent", key, next.id().into())
            }
            Field::AgentMessages(current) => {
                let choices = AgentMessageAlerts::ALL;
                let i = choices.iter().position(|c| c == current)?;
                let n = choices.len();
                let next = choices[(i + if k == "left" { n - 1 } else { 1 }) % n];
                Edit::Text("alerts", "agent_messages", next.as_str().into())
            }
            Field::Finish(index, mode) => Edit::Team(
                *index,
                "finish",
                if *mode == FinishMode::Hold {
                    "auto"
                } else {
                    "hold"
                }
                .into(),
            ),
            Field::Input(_) => return None,
        };
        Some(Preferences(Action::Change(change)))
    }

    pub fn settings_action(&mut self, action: Action, w: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.settings else {
            return;
        };
        if editor.saving {
            return;
        }
        match action {
            Action::Focus(index) => {
                editor.cursor = Some(index);
                if let Some(Setting {
                    field: Field::Input(input),
                    ..
                }) = editor.fields.get(index)
                {
                    input.focus_handle(cx).focus(w, cx);
                } else {
                    self.focus.focus(w, cx);
                }
                self.dialog_scroll.scroll_to_item(index);
            }
            Action::Page(page) => {
                if editor.config.is_err() && !matches!(page, File | Health | Updates) {
                    return;
                }
                self.focus.focus(w, cx);
                self.dialog_scroll = ScrollHandle::new();
                editor.show(page, w, cx);
                if matches!(page, Health | Updates)
                    && editor.health.is_none()
                    && !editor.health_loading
                {
                    self.load_health(w, cx);
                }
            }
            Action::RefreshHealth => {
                self.load_health(w, cx);
            }
            Action::InstallSkills => {
                self.install_desktop_skills(w, cx);
            }
            Action::CheckUpdates => {
                self.check_updates(true, w, cx);
            }
            Action::Change(change) => {
                let cursor = editor.cursor;
                editor.change(change);
                if editor.config.is_ok() {
                    self.focus.focus(w, cx);
                    editor.show(editor.page, w, cx);
                    editor.cursor = cursor;
                }
            }
            Action::Save => {
                if !editor.can_save() {
                    return;
                }
                editor.saving = true;
                let backend = self.client.clone();
                let original = editor.original.clone();
                let text = editor.text.clone();
                let task =
                    cx.background_spawn(async move { backend.save_settings(&original, &text) });
                let generation = self.dialog_generation;
                cx.spawn_in(w, async move |view, cx| {
                    let result = task.await;
                    let _ = view.update_in(cx, |v, w, cx| {
                        if v.dialog_generation != generation {
                            return;
                        }
                        let Some(editor) = &mut v.settings else {
                            return;
                        };
                        editor.saving = false;
                        match result {
                            Ok(()) => v.act(Intent::Cancel, w, cx),
                            Err(message) => editor.error = Some(clean(&message)),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    pub fn load_health(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.snapshot.is_demo {
            if let Some(editor) = &mut self.settings {
                editor.health = Some(demo_health_snapshot());
                editor.health_loading = false;
            }
            cx.notify();
            return;
        }
        let Some(editor) = &mut self.settings else {
            return;
        };
        if editor.health_loading {
            return;
        }
        editor.health_loading = true;
        // Re-probe backend provider readiness alongside Health diagnostics so PR Details and
        // the Agent Picker never retain stale skill or auth warnings.
        self.dispatch(UserAction::RefreshProviderReadiness, w, cx);
        let generation = self.dialog_generation;
        let desktop_path = Arc::new(env::desktop_path());
        let runner = env::DesktopProgramRunner::new(desktop_path.clone());
        let env_probe = env::DesktopAgentEnvProbe::new(desktop_path);
        let task = self.runtime.spawn(async move {
            let config_path = resolve_config_path(None).unwrap_or_default();
            let report = run_doctor(&config_path, &runner, &env_probe).await;
            let assets = load_embedded_skills();
            let skills = inspect_skills(&env_probe.skill_env(), &AgentProvider::ALL, &assets)
                .unwrap_or_default();
            HealthSnapshot {
                checks: report.checks,
                skills,
            }
        });
        cx.spawn_in(w, async move |view, cx| {
            let result = task.await.ok();
            let _ = view.update_in(cx, |v, _, cx| {
                if v.dialog_generation != generation {
                    return;
                }
                if let Some(editor) = &mut v.settings {
                    editor.health_loading = false;
                    if let Some(snapshot) = result {
                        editor.health = Some(snapshot);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn install_desktop_skills(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.snapshot.is_demo {
            if let Some(editor) = &mut self.settings {
                editor.health_summary =
                    Some("Demo mode keeps skill files untouched on disk.".into());
            }
            cx.notify();
            return;
        }
        let Some(editor) = &mut self.settings else {
            return;
        };
        if editor.skills_installing {
            return;
        }
        editor.skills_installing = true;
        editor.health_summary = None;
        let generation = self.dialog_generation;
        let desktop_path = Arc::new(env::desktop_path());
        let env_probe = env::DesktopAgentEnvProbe::new(desktop_path);
        let task = self.runtime.spawn(async move {
            let assets = load_embedded_skills();
            install_skills(
                &env_probe.skill_env(),
                &AgentProvider::ALL,
                &assets,
                &SystemClock,
                false,
                |_, _| Ok(false),
            )
            .map_err(|err| clean(&err.to_string()))
        });
        cx.spawn_in(w, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |v, w, cx| {
                // Always refresh backend provider readiness after installing skills, even if the
                // user closed Settings before the background install finished.
                v.dispatch(UserAction::RefreshProviderReadiness, w, cx);
                if v.dialog_generation != generation {
                    return;
                }
                if let Some(editor) = &mut v.settings {
                    editor.skills_installing = false;
                    match result {
                        Ok(Ok(report)) => {
                            let mut installed = 0usize;
                            let mut upgraded = 0usize;
                            let mut preserved = 0usize;
                            for outcome in &report.outcomes {
                                match outcome.action {
                                    SkillInstallAction::Installed => installed += 1,
                                    SkillInstallAction::Upgraded { .. } => upgraded += 1,
                                    SkillInstallAction::SkippedHandEdited => preserved += 1,
                                    SkillInstallAction::Unchanged
                                    | SkillInstallAction::OverwroteHandEdited { .. } => {}
                                }
                            }
                            editor.health_summary = Some(if installed == 0 && upgraded == 0 && preserved == 0 {
                                format!("All managed skills are up to date (v{EMBEDDED_VERSION}).")
                            } else {
                                format!(
                                    "Installed {installed}, updated {upgraded}, preserved {preserved} hand-edited skill file(s)."
                                )
                            });
                        }
                        Ok(Err(err)) => editor.health_summary = Some(err),
                        Err(err) => editor.health_summary = Some(clean(&err.to_string())),
                    }
                }
                v.load_health(w, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn desktop_update_card(&self, s: &Editor, cx: &Context<Self>) -> impl IntoElement + use<> {
        let c = self.colors;
        let version = env!("CARGO_PKG_VERSION");
        let update_detail = self.update_status.clone().unwrap_or_else(|| {
            if self.snapshot.is_demo {
                "Demo mode does not check the network.".into()
            } else if self.snapshot.config.updates_check {
                "Automatic checks run at most once every 24 hours.".into()
            } else {
                "Automatic checks are off. Use Check for updates anytime.".into()
            }
        });
        let check_button: AnyElement = if self.update_checking {
            action_body(c)
                .id("Checking…")
                .test_support()
                .opacity(0.8)
                .child(
                    Spinner::new("updates-check-spinner")
                        .size(px(13.))
                        .text_color(rgb(c.accent))
                        .accessibility_label("Checking for updates"),
                )
                .child(bold("Checking…", 13., c.second).whitespace_nowrap())
                .into_any_element()
        } else {
            self.button("Check for updates", Preferences(Action::CheckUpdates), cx)
                .into_any_element()
        };
        col()
            .id("updates-desktop-card")
            .test_support()
            .gap(px(8.))
            .p(px(12.))
            .bg(rgb(c.side))
            .border_1()
            .border_color(rgb(c.cut))
            .rounded(px(8.))
            .child(
                row()
                    .gap(px(10.))
                    .child(
                        col()
                            .flex_1()
                            .gap(px(2.))
                            .child(bold(format!("Riposte Desktop v{version}"), 14., c.ink))
                            .child(label(update_detail, 12.5, c.sub)),
                    )
                    .when_some(self.available_update, |e, latest| {
                        if s.is_dirty() {
                            e.child(self.primary(
                                "View release",
                                Intent::Send(UserAction::OpenRelease { version: latest }),
                                cx,
                            ))
                        } else {
                            e.child(self.primary(
                                "What's new",
                                Intent::Show(Dialog::ReleaseNotes(latest)),
                                cx,
                            ))
                        }
                    })
                    .child(check_button),
            )
    }

    fn skills_card(&self, s: &Editor, cx: &Context<Self>) -> impl IntoElement + use<> {
        let c = self.colors;
        let mut skills_card = col()
            .id("updates-skills-card")
            .test_support()
            .mt(px(10.))
            .mb(px(10.))
            .gap(px(8.))
            .p(px(12.))
            .bg(rgb(c.side))
            .border_1()
            .border_color(rgb(c.cut))
            .rounded(px(8.))
            .child(
                row()
                    .gap(px(10.))
                    .child(
                        col()
                            .flex_1()
                            .gap(px(2.))
                            .child(bold("Agent skills", 14., c.ink))
                            .child(label(
                                "Bundled /attack, /defend, /fleche, and /riposte skills. Hand-edited files are preserved.",
                                12.5,
                                c.sub,
                            )),
                    )
                    .child(self.button(
                        if s.skills_installing {
                            "Installing…"
                        } else {
                            "Install / update skills"
                        },
                        Preferences(Action::InstallSkills),
                        cx,
                    )),
            );
        if let Some(summary) = &s.health_summary {
            skills_card = skills_card.child(bold(summary, 12.5, c.accent));
        }
        if let Some(health) = &s.health {
            for provider in AgentProvider::ALL {
                let (status_text, ok) = provider_skill_summary(provider, &health.skills);
                skills_card = skills_card.child(
                    row()
                        .gap(px(8.))
                        .child(bold(provider.display_name(), 13., c.ink).w(px(110.)))
                        .child(
                            label(status_text, 12.5, if ok { c.good } else { c.need })
                                .id(format!("health-skill-{}", provider.id()))
                                .test_support()
                                .flex_1(),
                        ),
                );
            }
        } else {
            skills_card = skills_card.child(label("Inspecting agent skills…", 12.5, c.sub));
        }
        skills_card
    }

    fn health_view(&self, s: &Editor, cx: &Context<Self>) -> impl IntoElement + use<> {
        let c = self.colors;
        let mut doctor_card = col()
            .id("health-doctor-card")
            .test_support()
            .mb(px(10.))
            .gap(px(8.))
            .p(px(12.))
            .bg(rgb(c.side))
            .border_1()
            .border_color(rgb(c.cut))
            .rounded(px(8.))
            .child(
                row()
                    .gap(px(10.))
                    .child(bold("Doctor diagnostics", 14., c.ink).flex_1())
                    .child(self.button(
                        if s.health_loading {
                            "Checking…"
                        } else {
                            "Refresh health"
                        },
                        Preferences(Action::RefreshHealth),
                        cx,
                    )),
            );
        if let Some(health) = &s.health {
            for check in &health.checks {
                let (tag, fg, bg) = match check.severity {
                    DoctorSeverity::Ok => ("OK", c.good, c.paper),
                    DoctorSeverity::Info => ("Info", c.accent, c.paper),
                    DoctorSeverity::Warning => ("Warn", c.need, c.gold),
                    DoctorSeverity::Blocking => ("Fix", c.bad, c.paper),
                };
                doctor_card = doctor_card.child(
                    col()
                        .gap(px(2.))
                        .pt(px(6.))
                        .border_t_1()
                        .border_color(rgb(c.cut))
                        .child(
                            row()
                                .gap(px(8.))
                                .child(chip(tag, fg, bg))
                                .child(bold(&check.name, 13., c.ink).flex_1()),
                        )
                        .child(label(&check.detail, 12.5, c.second))
                        .when_some(check.remedy.as_ref(), |e, remedy| {
                            e.child(mono(remedy, 12., c.sub))
                        }),
                );
            }
        } else if s.health_loading {
            doctor_card = doctor_card.child(
                row()
                    .gap(px(8.))
                    .child(
                        Spinner::new("health-diagnostics-spinner")
                            .size(px(13.))
                            .text_color(rgb(c.accent))
                            .accessibility_label("Running diagnostics"),
                    )
                    .child(label("Running diagnostics…", 12.5, c.sub)),
            );
        } else {
            doctor_card = doctor_card.child(label(
                "Diagnostics unavailable. Select Refresh health to try again.",
                12.5,
                c.sub,
            ));
        }
        doctor_card
    }
}

impl Inbox {
    fn preference(
        &self,
        index: usize,
        setting: &Setting,
        focused: bool,
        cx: &Context<Self>,
    ) -> Div {
        let c = self.colors;
        let mut item = row()
            .h(px(66.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(c.cut))
            .gap(px(12.))
            .when(focused, |e| e.bg(rgb(c.soft)).border_color(rgb(c.accent)))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(bold(&setting.name, 13.5, c.ink))
                    .child(label(&setting.note, 12., c.sub).truncate()),
            );
        let option = |name: &str, active: bool, change| {
            self.control(
                format!("setting-{index}-{name}"),
                row()
                    .flex_shrink_0()
                    .rounded(px(6.))
                    .h(ACTION_HEIGHT)
                    .px(px(8.))
                    .when(active, |e| e.bg(rgb(c.tint)))
                    .hover(|e| e.bg(rgb(c.hover)))
                    .child(
                        bold(name, 12., if active { c.accent } else { c.second })
                            .whitespace_nowrap(),
                    ),
                Preferences(Action::Change(change)),
                cx,
            )
        };
        match &setting.field {
            Field::Input(input) => item.child(
                div().w(px(150.)).child(
                    Input::new(input)
                        .id(format!("setting-{index}"))
                        .accessibility_label(setting.name.clone()),
                ),
            ),
            Field::Toggle(section, key, v) => item.child(
                self.control(
                    format!("toggle-{key}"),
                    row()
                        .w(px(36.))
                        .h(px(21.))
                        .rounded_full()
                        .bg(rgb(if *v { c.fill } else { c.sub }))
                        .px(px(3.))
                        .when(*v, |e| e.justify_end())
                        .child(div().size(px(15.)).rounded_full().bg(rgb(if *v {
                            c.on_fill
                        } else {
                            c.paper
                        }))),
                    Preferences(Action::Change(Edit::Toggle(section, key, !v))),
                    cx,
                ),
            ),
            Field::Agent(key, agent) => {
                for p in AgentProvider::ALL {
                    item = item.child(option(
                        p.display_name(),
                        p == *agent,
                        Edit::Text("agent", key, p.id().into()),
                    ));
                }
                item.gap(px(3.))
            }
            Field::AgentMessages(current) => {
                for value in AgentMessageAlerts::ALL {
                    item = item.child(option(
                        value.display_name(),
                        *current == value,
                        Edit::Text("alerts", "agent_messages", value.as_str().into()),
                    ));
                }
                item.gap(px(3.))
            }
            Field::Finish(i, mode) => {
                for (value, name) in [(FinishMode::Hold, "Hold"), (FinishMode::Auto, "Auto")] {
                    item = item.child(option(
                        name,
                        *mode == value,
                        Edit::Team(*i, "finish", value.as_str().into()),
                    ));
                }
                item
            }
        }
    }

    pub fn settings_modal(&self, w: &Window, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let backdrop = div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x090b197f))
            .flex()
            .items_center()
            .justify_center();
        let Some(s) = &self.settings else {
            return backdrop.child(
                label("Opening Settings…", 14., c.ink)
                    .bg(rgb(c.paper))
                    .p(px(20.)),
            );
        };
        let mut nav = col()
            .id("settings-nav")
            .w(px(171.))
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .bg(rgb(c.side))
            .border_r_1()
            .border_color(rgb(c.cut))
            .px(px(11.))
            .py(px(8.))
            .gap(px(3.));
        let mut heading = "";
        for (page, name, icon) in PAGES {
            let active = s.page == page;
            if active {
                heading = name;
            }
            let color = if active { c.accent } else { c.second };
            nav = nav.child(
                self.control(
                    format!("settings-{name}"),
                    row()
                        .h(px(32.))
                        .flex_shrink_0()
                        .px(px(9.))
                        .gap(px(8.))
                        .rounded(px(7.))
                        .when(active, |e| e.bg(rgb(c.tint)))
                        .hover(|e| e.bg(rgb(c.hover)))
                        .child(icon.draw(15., color))
                        .child(bold(name, 13., color)),
                    Preferences(Action::Page(page)),
                    cx,
                ),
            );
        }
        let mut form = col()
            .id("settings-form")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.dialog_scroll);
        if s.page == Updates {
            form = form.child(self.desktop_update_card(s, cx));
        }
        for (i, setting) in s.fields.iter().enumerate() {
            form = form.child(self.preference(i, setting, s.cursor == Some(i), cx));
        }
        if s.page == Updates {
            form = form.child(self.skills_card(s, cx));
        } else if s.page == Health {
            form = form.child(self.health_view(s, cx));
        } else if let Some(raw) = &s.raw {
            form = form.child(
                Textarea::new(raw)
                    .id("toml")
                    .accessibility_label("config.toml")
                    .font_family("JetBrains Mono")
                    .h_full()
                    .readonly(s.saving),
            );
        } else if s.fields.is_empty() {
            form = form.child(label("Use config.toml to add entries.", 13., c.sub));
        }
        let (message, color) = if let Some(error) = s.error.as_ref().or(s.config.as_ref().err()) {
            (error.as_str(), c.bad)
        } else if s.saving {
            ("Saving…", c.sub)
        } else if s
            .config
            .as_ref()
            .is_ok_and(|config| !config.auto_teams().is_empty())
        {
            ("Auto allows approval or merge without a prompt.", c.need)
        } else if s.can_save() {
            ("Unsaved changes", c.sub)
        } else if self.snapshot.is_demo {
            ("Demo settings reset when you quit.", c.sub)
        } else {
            ("Shared with the dashboard and CLI", c.sub)
        };
        let body = col()
            .w(px(724.))
            .h((w.viewport_size().height - px(122.)).min(px(536.)))
            .rounded(px(14.))
            .overflow_hidden()
            .shadow_xl()
            .bg(rgb(c.paper))
            .border_1()
            .border_color(rgb(c.cut))
            .child(
                row()
                    .px(px(22.))
                    .h(px(73.))
                    .gap(px(12.))
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(rgb(c.cut))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(bold("Settings", 20., c.ink))
                            .child(mono(s.original.label(), 11.5, c.sub).truncate()),
                    )
                    .child(if s.saving {
                        self.disabled_close_icon_button(
                            "Close settings",
                            "Close settings",
                            "Cannot close while saving settings",
                        )
                        .into_any_element()
                    } else {
                        self.close_icon_button("Close settings", "Close settings", cx)
                            .into_any_element()
                    }),
            )
            .child(
                row().flex_1().min_h_0().child(nav).child(
                    col()
                        .flex_1()
                        .h_full()
                        .p(px(21.))
                        .gap(px(10.))
                        .child(bold(heading, 16., c.ink))
                        .child(form),
                ),
            )
            .child(
                row()
                    .px(px(20.))
                    .py(px(14.))
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(rgb(c.cut))
                    .gap(px(9.))
                    .child(
                        div()
                            .id("settings-status")
                            .max_h(px(74.))
                            .overflow_y_scroll()
                            .flex_1()
                            .child(label(message, 12.5, color)),
                    )
                    .child(self.button("Cancel", Intent::Cancel, cx))
                    .child(
                        div()
                            .when(!s.can_save(), |e| e.opacity(0.45))
                            .child(self.primary("Save changes", Preferences(Action::Save), cx)),
                    ),
            );
        backdrop.child(maybe_enter(
            body,
            ("settings-enter", self.dialog_generation),
            120,
            6.,
            cx,
        ))
    }
}

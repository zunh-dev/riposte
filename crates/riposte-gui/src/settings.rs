use super::*;
use Intent::Preferences;
use gpui_cn::{Textarea, TextareaState};
use riposte_app::{
    config::Config,
    settings::{Edit, SettingsDocument, edit, field, validate},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    General,
    Agents,
    Hours,
    Teams,
    Shortcuts,
    File,
}
use Page::*;

const PAGES: [(Page, &str, Glyph); 6] = [
    (General, "General", Glyph::Sliders),
    (Agents, "Agents", Glyph::Terminal),
    (Hours, "Working hours", Glyph::Clock),
    (Teams, "Teams", Glyph::Branch),
    (Shortcuts, "Shortcuts", Glyph::Keys),
    (File, "config.toml", Glyph::File),
];

#[derive(Clone)]
pub enum Action {
    Page(Page),
    Change(Edit),
    Focus(usize),
    Save,
}

enum Field {
    Input(Entity<InputState>),
    Toggle(&'static str, &'static str, bool),
    Agent(&'static str, AgentProvider),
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
        }
    }

    fn can_save(&self) -> bool {
        !self.saving && self.config.is_ok() && self.text != self.original.text()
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
                        Edit::Text(_, _, text) | Edit::Team(_, _, text) => {
                            *text = input.read(cx).value().to_string()
                        }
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
                    "Desktop notifications",
                    "When a PR needs your attention",
                    Field::Toggle("alerts", "notify", cfg.alerts.notify),
                );
                push(
                    "Notification sound",
                    "Play a sound with alerts",
                    Field::Toggle("alerts", "sound", cfg.alerts.sound),
                );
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
            File => {}
        }
    }
}

impl Inbox {
    pub fn open_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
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
                        editor.show(if editor.config.is_ok() { General } else { File }, w, cx);
                        v.settings = Some(editor);
                    }
                    Err(message) => {
                        v.notice = Some(clean(&message));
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
                if editor.config.is_err() && page != File {
                    return;
                }
                self.focus.focus(w, cx);
                self.dialog_scroll = ScrollHandle::new();
                editor.show(page, w, cx);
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
                    .gap(px(2.))
                    .child(bold(&setting.name, 13.5, c.ink))
                    .child(label(&setting.note, 12., c.sub).truncate()),
            );
        let option = |name: &str, active: bool, change| {
            self.control(
                format!("setting-{index}-{name}"),
                row()
                    .rounded(px(6.))
                    .h(ACTION_HEIGHT)
                    .px(px(8.))
                    .when(active, |e| e.bg(rgb(c.tint)))
                    .hover(|e| e.bg(rgb(c.hover)))
                    .child(bold(name, 12., if active { c.accent } else { c.second })),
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
            .w(px(171.))
            .h_full()
            .bg(rgb(c.side))
            .border_r_1()
            .border_color(rgb(c.cut))
            .p(px(11.))
            .gap(px(4.));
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
                        .h(px(35.))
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
        for (i, setting) in s.fields.iter().enumerate() {
            form = form.child(self.preference(i, setting, s.cursor == Some(i), cx));
        }
        if let Some(raw) = &s.raw {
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
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(rgb(c.cut))
                    .child(
                        col()
                            .flex_1()
                            .gap(px(3.))
                            .child(bold("Settings", 20., c.ink))
                            .child(mono(s.original.label(), 11.5, c.sub).truncate()),
                    )
                    .child(
                        self.control(
                            "Close settings",
                            row()
                                .size(ACTION_HEIGHT)
                                .justify_center()
                                .child(Glyph::Close.draw(18., c.sub)),
                            Intent::Cancel,
                            cx,
                        ),
                    ),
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
        backdrop.child(body)
    }
}

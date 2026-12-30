use super::*;
use gpui_cn::terminal::{
    EngineOptions, FixtureSource, LocalTerminalOptions, ShellIntegration, Terminal,
    TerminalAppearance, TerminalConfig, TerminalEvent, TerminalState, TerminalStatus,
    WorkingDirectory,
};
use riposte_app::{program::ProgramSpec, store::StoredSession};

pub struct Pane {
    pub state: Entity<TerminalState>,
    target: SessionTarget,
    pub ended: bool,
    fixture: Option<String>,
    #[cfg(test)]
    pub inputs: Option<Arc<std::sync::Mutex<Vec<gpui_cn::terminal::TerminalInput>>>>,
}

/// Structured, sanitized agent terminal notification extracted from an `OSC 9`/`777` payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedTerminalNotification {
    pub title: String,
    pub body: String,
}

const MAX_TERMINAL_NOTIFICATION_TITLE_WIDTH: usize = 80;
const MAX_TERMINAL_NOTIFICATION_BODY_WIDTH: usize = 320;

const KNOWN_PROVIDERS: [&str; 8] = [
    "claude",
    "claude code",
    "antigravity",
    "codex",
    "openai codex",
    "grok",
    "grok build",
    "riposte",
];

const SLASH_COMMANDS: [&str; 5] = [
    "/attack",
    "/defend",
    "/fleche",
    "/fl\u{00e8}che",
    "/riposte",
];

fn is_known_provider(text: &str, provider: &str) -> bool {
    let lower = text.trim().to_lowercase();
    lower == provider.to_lowercase() || KNOWN_PROVIDERS.contains(&lower.as_str())
}

fn is_pr_token(token: &str, pr_key: Option<&PrKey>) -> bool {
    let Some(key) = pr_key else {
        return false;
    };
    let lower = token
        .trim_matches(['(', ')', '[', ']', ',', ':'])
        .to_lowercase();
    let slug = key.slug().to_lowercase();
    let short = format!("{}#{}", key.repo(), key.number()).to_lowercase();
    let num = format!("#{}", key.number());
    lower == slug || lower == short || lower == num
}

fn strip_leading_colon_provider<'a>(text: &'a str, provider: &str) -> &'a str {
    let trimmed = text.trim();
    if let Some((prefix, rest)) = trimmed.split_once(':')
        && is_known_provider(prefix, provider)
        && !rest.trim().is_empty()
    {
        return rest.trim();
    }
    trimmed
}

fn clean_terminal_segment(segment: &str, provider: &str, pr_key: Option<&PrKey>) -> Option<String> {
    let trimmed = strip_leading_colon_provider(segment, provider);
    if trimmed.is_empty() || is_known_provider(trimmed, provider) || is_pr_token(trimmed, pr_key) {
        return None;
    }
    let lower = trimmed.to_lowercase();
    for cmd in SLASH_COMMANDS {
        if let Some(after) = lower.strip_prefix(cmd) {
            let boundary = after.is_empty()
                || after.starts_with(char::is_whitespace)
                || after.starts_with(':');
            if !boundary {
                continue;
            }
            // Slice original text after the matched slash command using character count so
            // case-folded UTF-8 (like `/FLÈCHE`) never indexes inside a multibyte character.
            let cmd_chars = cmd.chars().count();
            let rest: String = trimmed.chars().skip(cmd_chars).collect();
            let rest = rest.trim_start();
            if rest.is_empty() {
                return None;
            }
            if let Some(payload) = rest.strip_prefix(':') {
                let payload = payload.trim();
                return (!payload.is_empty() && !is_pr_token(payload, pr_key))
                    .then(|| payload.to_owned());
            }
            // Drop a single trailing PR slug argument (e.g., `/defend acme/api#378`), keeping
            // any meaningful remainder after it.
            let mut parts = rest.splitn(2, char::is_whitespace);
            let first = parts.next().unwrap_or_default();
            let tail = parts.next().unwrap_or_default().trim();
            if is_pr_token(first, pr_key) {
                let tail = tail.trim_start_matches(':').trim();
                return (!tail.is_empty()).then(|| tail.to_owned());
            }
            return (!rest.is_empty()
                && !is_known_provider(rest, provider)
                && !is_pr_token(rest, pr_key))
            .then(|| rest.to_owned());
        }
    }
    Some(trimmed.to_owned())
}

/// Parses and sanitizes an embedded terminal `OSC 9`/`777` notification into a clean title and
/// wrapped body, stripping duplicate provider names, slash-command tab labels, and redundant PR
/// slugs that are already rendered separately in the notification header.
pub(crate) fn parse_terminal_notification(
    provider: &str,
    pr_key: Option<&PrKey>,
    title: &str,
    body: &str,
) -> Option<ParsedTerminalNotification> {
    let clean_provider = clean(provider);
    let provider_label = if clean_provider.trim().is_empty() {
        "Agent"
    } else {
        clean_provider.trim()
    };
    let clean_title = clean(title);
    let clean_title = clean_title.trim();
    let clean_body_raw = clean(body);
    let clean_body = strip_leading_colon_provider(clean_body_raw.trim(), provider_label);
    if clean_title.is_empty() && clean_body.is_empty() {
        return None;
    }

    let mut meaningful_parts: Vec<String> = Vec::new();
    for raw_part in clean_title
        .split('\u{00B7}')
        .flat_map(|s| s.split(" \u{2014} "))
        .flat_map(|s| s.split(" - "))
    {
        if let Some(part) = clean_terminal_segment(raw_part, provider_label, pr_key)
            && !meaningful_parts
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&part))
        {
            meaningful_parts.push(part);
        }
    }
    let subtitle = meaningful_parts.join(" \u{00B7} ");

    let (out_title, out_body) = if !clean_body.is_empty() {
        if !subtitle.is_empty() && !subtitle.eq_ignore_ascii_case(clean_body) {
            (
                format!("{provider_label} \u{00B7} {subtitle}"),
                clean_body.to_owned(),
            )
        } else {
            (provider_label.to_owned(), clean_body.to_owned())
        }
    } else if !subtitle.is_empty() {
        (provider_label.to_owned(), subtitle)
    } else {
        (provider_label.to_owned(), clean_title.to_owned())
    };

    Some(ParsedTerminalNotification {
        title: riposte_core::clean::truncate_graphemes(
            &out_title,
            MAX_TERMINAL_NOTIFICATION_TITLE_WIDTH,
            "\u{2026}",
        ),
        body: riposte_core::clean::truncate_graphemes(
            &out_body,
            MAX_TERMINAL_NOTIFICATION_BODY_WIDTH,
            "\u{2026}",
        ),
    })
}

pub fn options(spec: ProgramSpec) -> LocalTerminalOptions {
    options_with_path(spec, &crate::env::desktop_path())
}

pub(crate) fn options_with_path(spec: ProgramSpec, path: &std::ffi::OsStr) -> LocalTerminalOptions {
    let spec = crate::env::augment_spec(spec, path);
    let mut options = LocalTerminalOptions::default()
        .with_program(spec.program, spec.args)
        .with_shell_integration(ShellIntegration::None)
        .with_login(false)
        .with_engine(EngineOptions::default().with_clipboard_write_max_bytes(0));
    if let Some(dir) = spec.cwd {
        options = options.with_cwd(WorkingDirectory::Path(dir));
    }
    if let Some(input) = spec.stdin {
        options = options.with_input(input);
    }
    for (name, value) in spec.env_overrides {
        if name != "OSC7577_TOKEN" {
            options = options.with_env(name, value);
        }
    }
    for name in spec.env_removals {
        options = options.without_env(name);
    }
    options.without_env("OSC7577_TOKEN")
}

impl Inbox {
    pub fn sync_palette(&mut self, cx: &mut Context<Self>) {
        self.colors = Palette::get(cx);
        // FixtureSource does not publish on set_colors. Rebuild only fixtures
        // on the next sync, leaving every live PTY and its scrollback intact.
        self.panes.retain(|_, p| {
            p.fixture.is_none() || p.state.read(cx).colors() == &self.colors.terminal()
        });
        for p in self.panes.values() {
            p.state
                .update(cx, |s, cx| s.set_colors(self.colors.terminal(), cx));
        }
        self.sync_refresh_spin(cx);
        cx.notify();
    }

    pub fn current_pane(&self) -> Option<&Pane> {
        self.panes.get(self.selected.as_ref()?)
    }

    pub fn mount(
        &mut self,
        session: &StoredSession,
        spec: Option<ProgramSpec>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &session.pr_key;
        let fixture = spec.is_none().then(|| {
            self.snapshot
                .pr_details
                .get(key)
                .and_then(|d| d.session.as_ref())
                .map(|s| clean(&s.signal.status_sentence()))
                .unwrap_or_default()
        });
        if let Some(existing) = self.panes.get(key) {
            if !existing.ended
                && existing.target.session_id == session.session_id
                && (existing.fixture.is_none() || fixture == existing.fixture)
            {
                return;
            }
            existing.state.update(cx, |s, cx| s.close(cx));
        }
        let target = SessionTarget {
            pr_key: key.clone(),
            session_id: session.session_id.clone(),
        };
        // LocalTerminalOptions otherwise falls back to the home directory.
        if spec
            .as_ref()
            .and_then(|s| s.cwd.as_ref())
            .is_some_and(|path| !path.is_dir())
        {
            self.push_app_notification(
                "Repository folder missing",
                "Repository folder not found. Check its path in Settings.",
                notifications::NotificationTone::Error,
                Some(key.clone()),
                cx,
            );
            self.dispatch(
                UserAction::EmbeddedClosed {
                    target,
                    unexpected: true,
                },
                w,
                cx,
            );
            return;
        }
        let appearance = TerminalAppearance::default()
            .with_font_family("JetBrains Mono")
            .with_font_size(px(13.))
            .with_padding(px(13.))
            .with_cursor_blink(Some(false));
        let config = TerminalConfig::default()
            .with_colors(self.colors.terminal())
            .with_appearance(appearance);
        #[cfg(test)]
        let mut inputs = None;
        let state = if let Some(spec) = spec {
            cx.new(|cx| TerminalState::local(options(spec), config, w, cx))
        } else {
            let signal = fixture.as_deref().unwrap_or_default();
            let text = format!(
                "\x1b[34;1m{}\x1b[0m  ·  {}\r\n\r\n\x1b[32m✓\x1b[0m  Context loaded for {}\r\n   {}\r\n\r\n\x1b[34m›\x1b[0m ",
                session.provider.display_name(),
                key.repo_slug(),
                key.slug(),
                signal
            );
            let source = FixtureSource::new(text);
            #[cfg(test)]
            {
                inputs = Some(source.inputs());
            }
            cx.new(|cx| TerminalState::new(source, config, w, cx))
        };
        cx.observe(&state, |_, s, cx| {
            if s.read(cx).is_visible() {
                cx.notify()
            }
        })
        .detach();
        let id = target.clone();
        cx.subscribe_in(
            &state,
            w,
            move |this, _, event: &TerminalEvent, w, cx| match event {
                TerminalEvent::Exited(_) | TerminalEvent::Failed(_) => this.exited(&id, w, cx),
                TerminalEvent::Notification { title, body } => {
                    this.terminal_notification(&id, title, body, w, cx);
                }
                TerminalEvent::Focused => {
                    this.dismiss_agent_notifications_for_pr(&id.pr_key, cx);
                    cx.notify();
                }
                TerminalEvent::ForegroundChanged | TerminalEvent::TitleChanged => cx.notify(),
                _ => {}
            },
        )
        .detach();
        let failed = matches!(state.read(cx).status(), TerminalStatus::Failed(_));
        self.panes.insert(
            key.clone(),
            Pane {
                state,
                target: target.clone(),
                ended: false,
                fixture,
                #[cfg(test)]
                inputs,
            },
        );
        if failed {
            self.exited(&target, w, cx);
        }
    }

    pub(crate) fn exited(&mut self, id: &SessionTarget, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.panes.get_mut(&id.pr_key)
            && p.target == *id
            && !p.ended
            && !self.quitting
        {
            p.ended = true;
            if p.state.read(cx).focus_handle().is_focused(w) {
                self.focus.focus(w, cx);
            }
            self.dispatch(
                UserAction::EmbeddedClosed {
                    target: id.clone(),
                    unexpected: true,
                },
                w,
                cx,
            );
            cx.notify();
        }
    }

    pub(crate) fn terminal_notification(
        &mut self,
        id: &SessionTarget,
        title: &str,
        body: &str,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.quitting
            || !self
                .panes
                .get(&id.pr_key)
                .is_some_and(|p| p.target == *id && !p.ended)
        {
            return;
        }
        let provider = self
            .snapshot
            .pr_details
            .get(&id.pr_key)
            .and_then(|d| d.session.as_ref())
            .map_or("Agent", |s| s.session.provider.display_name());
        if let Some(parsed) = parse_terminal_notification(provider, Some(&id.pr_key), title, body) {
            self.push_agent_notification(id.pr_key.clone(), parsed, w, cx);
            cx.notify();
        }
    }

    pub fn close_owned_pane(
        &mut self,
        target: &SessionTarget,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .panes
            .get(&target.pr_key)
            .is_some_and(|p| p.target == *target)
            && let Some(pane) = self.panes.remove(&target.pr_key)
        {
            if pane.state.read(cx).focus_handle().is_focused(w) {
                self.focus.focus(w, cx);
            }
            pane.state.update(cx, |s, cx| s.close(cx));
            if self.current_pane().is_none() {
                self.expanded = false;
            }
        }
    }

    pub fn dismiss_terminal(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(key) = self.selected.clone()
            && self.panes.get(&key).is_some_and(|p| p.ended)
            && let Some(pane) = self.panes.remove(&key)
        {
            if pane.state.read(cx).focus_handle().is_focused(w) {
                self.focus.focus(w, cx);
            }
            pane.state.update(cx, |s, cx| s.close(cx));
            self.expanded = false;
            self.collapsed = false;
            self.focus.focus(w, cx);
        }
    }

    fn stopping(&self, session: &StoredSession) -> bool {
        self.pending.iter().any(|action| {
            matches!(
                action,
                UserAction::StopSession { target }
                    if target.pr_key == session.pr_key && target.session_id == session.session_id
            )
        })
    }

    pub fn sync_panes(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        if self.snapshot.is_demo
            && let Some(s) = self
                .current()
                .and_then(|d| d.session.as_ref())
                .filter(|s| !s.session.stopped && !self.stopping(&s.session))
        {
            self.mount(&s.session.clone(), None, w, cx);
        }
        self.panes.retain(|key, p| {
            let pr_present = self.snapshot.pr_details.contains_key(key);
            let same = self
                .snapshot
                .pr_details
                .get(key)
                .and_then(|d| d.session.as_ref())
                .is_some_and(|s| !s.session.stopped && s.session.session_id == p.target.session_id);
            let visible = !self.week && !self.collapsed && Some(key) == self.selected.as_ref();
            if (!visible || !same) && p.state.read(cx).focus_handle().is_focused(w) {
                self.focus.focus(w, cx);
            }
            if (!same && !p.ended)
                || (p.ended && !pr_present)
                || (p.ended
                    && same
                    && !self.pending.iter().any(
                        |a| matches!(a, UserAction::EmbeddedClosed { target, .. } if *target == p.target),
                    ))
            {
                p.state.update(cx, |s, cx| s.close(cx));
                return false;
            }
            if visible != p.state.read(cx).is_visible() {
                p.state.update(cx, |s, cx| s.set_visible(visible, cx));
            }
            true
        });
        if self.current_pane().is_none() {
            self.expanded = false;
        }
    }

    pub fn needs_guard(&self, cx: &App) -> bool {
        self.panes.values().any(|p| {
            let state = p.state.read(cx);
            !p.ended && (!state.is_closed() || state.needs_confirm_close())
        }) || self.busy()
    }

    pub fn busy(&self) -> bool {
        self.pending.iter().any(|a| {
            !matches!(
                a,
                UserAction::SetFocused { .. }
                    | UserAction::Refresh { .. }
                    | UserAction::RefreshProviderReadiness
                    | UserAction::LoadWeek { .. }
            )
        })
    }

    pub fn shutdown(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            self.push_feedback(
                "Waiting for the current action to finish.",
                notifications::NotificationTone::Info,
                cx,
            );
            return;
        }
        let targets = self.close_panes(cx);
        let client = self.client.clone();
        let task = self.runtime.spawn(Self::close_sessions(client, targets));
        cx.spawn(async move |_, cx| {
            let _ = task.await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    pub fn close_panes(&mut self, cx: &mut Context<Self>) -> Vec<SessionTarget> {
        self.quitting = true;
        let mut targets = vec![];
        for (_, pane) in std::mem::take(&mut self.panes) {
            pane.state.update(cx, |s, cx| s.close(cx));
            if !pane.ended {
                targets.push(pane.target);
            }
        }
        targets
    }

    pub async fn close_sessions(client: Arc<dyn UiBackend>, targets: Vec<SessionTarget>) {
        for target in targets {
            let _ = client
                .dispatch(UserAction::EmbeddedClosed {
                    target,
                    unexpected: false,
                })
                .await;
        }
    }

    pub fn terminal(&self, w: &Window, cx: &Context<Self>) -> Div {
        let Some(pane) = self.current_pane() else {
            return div();
        };
        let c = self.colors;
        let s = pane.state.read(cx);
        let focused = s.focus_handle().is_focused(w);
        let title = clean(s.title());
        let provider = self
            .current()
            .and_then(|d| d.session.as_ref())
            .map_or("Agent", |s| s.session.provider.display_name());
        let foreground = s.foreground().map(|p| clean(p.name())).unwrap_or_default();
        let info = match s.status() {
            TerminalStatus::Exited(exit) => format!(
                "Exited {} · Start a new workflow to continue",
                exit.code().map(|v| v.to_string()).unwrap_or_default()
            ),
            TerminalStatus::Failed(error) => format!("Could not start · {}", clean(error)),
            _ if pane.fixture.is_some() => "Demo".into(),
            _ => [title, foreground]
                .into_iter()
                .filter(|v| !v.is_empty())
                .collect::<Vec<_>>()
                .join(" · "),
        };
        let height = w.viewport_size().height;
        let size = self
            .height
            .unwrap_or(height * if height < px(730.) { 0.24 } else { 0.27 })
            .clamp(px(116.), height * 0.63);
        let header_height = px(38.);
        let head = row()
            .px(px(15.))
            .h(header_height)
            .gap(px(8.))
            .flex_shrink_0()
            .bg(rgb(if focused { c.tint } else { c.chrome }))
            .child(Glyph::Terminal.draw(16., c.accent))
            .child(bold(provider, 13., c.ink))
            .child(label(info, 12., c.sub).truncate().flex_1())
            .when(focused, |e| {
                e.child(chip(
                    if cfg!(target_os = "macos") {
                        "Terminal   ⌘B  Inbox"
                    } else {
                        "Terminal   Alt+B  Inbox"
                    },
                    c.on_fill,
                    c.fill,
                ))
            })
            .when(!focused && !pane.ended, |e| {
                e.child(self.link("Focus", Intent::Focus, cx))
            })
            .when(pane.ended, |e| {
                e.child(self.link("Close", Intent::DismissTerminal, cx))
            })
            .child(self.link(
                if self.expanded { "Restore" } else { "Expand" },
                Intent::Expand,
                cx,
            ))
            .child(self.link(
                if self.collapsed {
                    "Show ↑"
                } else {
                    "Hide ↓"
                },
                Intent::Collapse,
                cx,
            ));
        col()
            .relative()
            .w_full()
            .overflow_hidden()
            .bg(rgb(c.term))
            .when(self.expanded, |e| e.flex_1())
            .when(!self.expanded, |e| {
                e.h(if self.collapsed { header_height } else { size })
                    .flex_shrink_0()
            })
            .child(head)
            // Overlay the hit target on the header so the divider paints just one hairline.
            .child(
                div()
                    .id("terminal-divider")
                    .test_support()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(8.))
                    .border_t_1()
                    .border_color(rgb(if focused || self.resize_start.is_some() {
                        c.accent
                    } else {
                        c.cut
                    }))
                    .when(!self.expanded && !self.collapsed, |e| {
                        e.cursor(CursorStyle::ResizeUpDown)
                            .hover(move |e| e.border_color(rgb(c.accent)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                    this.resize_start = Some((ev.position.y, size));
                                    cx.notify();
                                }),
                            )
                    }),
            )
            .when(!self.collapsed, |e| {
                e.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(Terminal::new("pty", &pane.state).size_full()),
                )
            })
    }
}

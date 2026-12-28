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

pub(crate) fn format_terminal_notification(
    provider: &str,
    title: &str,
    body: &str,
) -> Option<String> {
    let title = clean(title);
    let title = title.trim();
    let body = clean(body);
    let body = body.trim();
    let text = match (title.is_empty(), body.is_empty()) {
        (true, true) => return None,
        (false, true) => title.to_owned(),
        (true, false) => body.to_owned(),
        (false, false) if title == body => title.to_owned(),
        (false, false) => format!("{title}: {body}"),
    };
    let message = format!("{provider} · {text}");
    let mut chars = message.chars();
    let prefix: String = chars.by_ref().take(180).collect();
    if chars.next().is_some() {
        Some(format!("{prefix}…"))
    } else {
        Some(prefix)
    }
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
            self.notice = Some("Repository folder not found. Check its path in Settings.".into());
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
                    this.terminal_notification(&id, title, body, cx);
                }
                TerminalEvent::Focused
                | TerminalEvent::ForegroundChanged
                | TerminalEvent::TitleChanged => cx.notify(),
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
        if let Some(msg) = format_terminal_notification(provider, title, body) {
            self.notice = Some(msg);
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
            self.notice = Some("Waiting for the current action to finish.".into());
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

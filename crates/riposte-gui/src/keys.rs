use super::*;
use crate::decisions::{PRESETS, answer, decide, launch, ordered_options};
use Intent::*;
use riposte_app::config::{FocusContext as F, KeyAction as K, KeyCode as Key};
use riposte_app::store::HoldDecision;
use riposte_core::agent::QuestionAnswer;

pub const OPTIONS: [K; 4] = [K::Option1, K::Option2, K::Option3, K::Option4];
const TEAMS: [K; 10] = [
    K::Team0,
    K::Team1,
    K::Team2,
    K::Team3,
    K::Team4,
    K::Team5,
    K::Team6,
    K::Team7,
    K::Team8,
    K::Team9,
];

fn physical(key: &Keystroke) -> Option<Key> {
    let m = key.modifiers;
    if m.platform || m.control || m.alt {
        return None;
    }
    Some(match key.key.as_str() {
        "tab" if m.shift => Key::BackTab,
        "tab" => Key::Tab,
        "enter" => Key::Enter,
        "escape" => Key::Esc,
        "space" => Key::Space,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        other => {
            let mut chars = key.key_char.as_deref().unwrap_or(other).chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            Key::Char(if m.shift {
                match ch {
                    '/' => '?',
                    '1' => '!',
                    ch => ch.to_ascii_uppercase(),
                }
            } else {
                ch
            })
        }
    })
}

pub fn key_label(key: &Key) -> String {
    match key {
        Key::Up => "↑",
        Key::Down => "↓",
        Key::Left => "←",
        Key::Right => "→",
        Key::Tab => "Tab",
        Key::BackTab => "⇧Tab",
        Key::Space => "Space",
        Key::Esc => "Esc",
        Key::Enter => "Enter",
        Key::PageUp => "PgUp",
        Key::PageDown => "PgDn",
        Key::Char(_) => return key.to_config_str(),
    }
    .into()
}

impl Inbox {
    pub fn hint(&self, action: K) -> String {
        self.snapshot
            .config
            .keymap
            .keys_for(action)
            .first()
            .map(key_label)
            .unwrap_or_default()
    }

    pub fn launch_hint(&self, kind: WorkflowKind, auto: bool) -> String {
        let action = match (kind, auto) {
            (WorkflowKind::Fleche, true) => K::FlecheAuto,
            (WorkflowKind::Fleche, false) => K::Fleche,
            (_, true) => K::StartAuto,
            (_, false) => K::Start,
        };
        let keys = self.snapshot.config.keymap.keys_for(action);
        let index = usize::from(kind == WorkflowKind::Defend && keys.len() > 1);
        if kind == WorkflowKind::Attack
            && keys.len() == 1
            && self
                .item()
                .is_some_and(|i| i.eligible_workflows.first() == Some(&WorkflowKind::Fleche))
        {
            return String::new();
        }
        keys.get(index).map(key_label).unwrap_or_default()
    }

    pub fn item(&self) -> Option<&BoardItem> {
        let key = self.selected.as_ref()?;
        self.snapshot.board.items.iter().find(|i| &i.key == key)
    }

    // GPUI resolves widget bindings before bubbling key events. Intercept
    // desktop shortcuts and named field bindings before the terminal or input.
    pub fn accelerator(&self, key: &Keystroke, w: &Window, cx: &App) -> Option<Intent> {
        let m = key.modifiers;
        let mac = cfg!(target_os = "macos");
        let primary = if mac {
            m.platform && !m.control && !m.alt
        } else {
            m.control && !m.alt && !m.shift
        };
        let nav = if mac {
            primary
        } else {
            m.control && m.shift && !m.alt || m.alt && !m.control
        };
        let k = key.key.as_str();
        if self.dialog == Some(Dialog::Settings) {
            return self.settings_key(k, primary, m.shift, w);
        }
        if nav && matches!(k, "q" | "w") {
            return Some(Quit);
        }
        if self.dialog == Some(Dialog::Commands) {
            let len = self.choices(cx).len();
            return match k {
                "escape" => Some(Cancel),
                "enter" => self
                    .choices(cx)
                    .into_iter()
                    .nth(self.highlight)
                    .map(|(_, _, i)| i),
                "down" if len > 0 => Some(Highlight((self.highlight + 1) % len)),
                "up" if len > 0 => Some(Highlight((self.highlight + len - 1) % len)),
                _ => None,
            };
        }
        if self.dialog.is_none() {
            if m.alt
                && !m.control
                && !m.platform
                && !m.shift
                && self.focus.is_focused(w)
                && !self.week
                && let Some(intent) = self.sidebar_key(k)
            {
                return Some(intent);
            }
            if primary && k == "," {
                return Some(Show(Dialog::Settings));
            }
            if primary && k == "k" {
                return Some(Show(Dialog::Commands));
            }
            if primary && k == "f" {
                return Some(Search);
            }
            if nav {
                return match k {
                    "b" => Some(Board),
                    "j" => Some(Next),
                    "t" => Some(Collapse),
                    "e" => Some(Expand),
                    "l" => Some(Focus),
                    _ => None,
                };
            }
        }
        let context =
            if k == "tab" && self.focus.is_focused(w) && !self.week && self.dialog.is_none() {
                F::Board
            } else if self.search.focus_handle(cx).is_focused(w) {
                F::Search
            } else if self.draft.focus_handle(cx).is_focused(w) {
                F::Editor
            } else {
                return None;
            };
        let code = physical(key)?;
        let action = self.snapshot.config.keymap.action_for(context, code)?;
        self.resolve(context, action, code, cx)
    }

    pub fn key_down(&mut self, ev: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        // Intercepted events still reach GPUI's capture phase. Their action
        // may have moved focus, so never interpret them a second time.
        if w.default_prevented() || !self.focus.is_focused(w) {
            return;
        }
        let Some(code) = physical(&ev.keystroke) else {
            return;
        };
        let context = match &self.dialog {
            Some(Dialog::Commands | Dialog::Settings) => return,
            Some(Dialog::Picker(_)) => F::Picker,
            Some(Dialog::Ask(..)) => F::Question,
            Some(Dialog::Hold { defer: true, .. }) => F::NotYet,
            Some(
                Dialog::Hold { .. } | Dialog::Merge { .. } | Dialog::Launch(..) | Dialog::Quit,
            ) => F::GoAhead,
            Some(Dialog::Session(_)) => F::Stop,
            Some(Dialog::Notices) => F::AutoNotice,
            Some(Dialog::Help | Dialog::Report(_) | Dialog::ReleaseNotes(_)) => F::Dialog,
            None if self.week => F::Week,
            None => F::Board,
        };
        let Some(action) = self.snapshot.config.keymap.action_for(context, code) else {
            // Allow `1`/`2`/`3` to pick an allowed merge method inside Confirm merge when
            // those keys do not collide with any GoAhead binding.
            if let Some(Dialog::Merge {
                pr_key,
                merge_queue: false,
                stale: false,
                ..
            }) = &self.dialog
                && !ev.is_held
                && !self.merge_pending_for(pr_key)
                && let Some(opt_action) = self.snapshot.config.keymap.action_for(F::Picker, code)
                && let Some(index) = OPTIONS.iter().position(|&k| k == opt_action)
                && let Some(method) = self
                    .snapshot
                    .pr_details
                    .get(pr_key)
                    .and_then(|d| d.pull_request.repo_merge_methods)
                    .and_then(|allowed| allowed.allowed_methods().get(index).copied())
            {
                cx.stop_propagation();
                w.prevent_default();
                self.act(Intent::SelectMergeMethod(method), w, cx);
            }
            return;
        };
        cx.stop_propagation();
        w.prevent_default();
        if ev.is_held
            && !matches!(
                action,
                K::Up | K::Down | K::ScrollUp | K::ScrollDown | K::PageUp | K::PageDown
            )
        {
            return;
        }
        if let Some(intent) = self.resolve(context, action, code, cx) {
            self.act(intent, w, cx);
        }
    }

    pub fn back_intent(&self, context: F) -> Intent {
        match context {
            F::Editor => EndEdit,
            F::Search => RestoreSearch,
            F::Board if self.details_focus || self.expanded => Board,
            F::Board if !self.query.is_empty() => RestoreSearch,
            F::Board if self.notifications.has_dismissible_toasts() => Dismiss,
            F::Board if self.snapshot.config.auto_exposure.is_some() => Show(Dialog::Notices),
            F::Board | F::Week => Board,
            _ => Cancel,
        }
    }

    fn resolve(&self, context: F, action: K, code: Key, cx: &App) -> Option<Intent> {
        Some(match action {
            K::Back => self.back_intent(context),
            K::ScrollUp | K::ScrollDown | K::PageUp | K::PageDown => Scroll(
                matches!(action, K::ScrollDown | K::PageDown),
                matches!(action, K::PageUp | K::PageDown),
            ),
            K::Help => Show(Dialog::Help),
            K::Notices => Show(Dialog::Notices),
            K::Quit => Quit,
            K::Week => Week,
            K::PreviousWeek | K::NextWeek | K::WriteReport | K::OpenReport => {
                self.week_action(action)?
            }
            K::ApplyFilter => Board,
            K::Find => Search,
            K::More => Done,
            K::Refresh => Send(UserAction::Refresh { force_pr: None }),
            K::Up | K::Down | K::PreviousResult | K::NextResult => {
                let items = self.visible();
                let i = items
                    .iter()
                    .position(|v| Some(&v.key) == self.selected.as_ref())?;
                let key = items
                    .get(if matches!(action, K::Up | K::PreviousResult) {
                        i.checked_sub(1)?
                    } else {
                        i + 1
                    })?
                    .key
                    .clone();
                if context == F::Search {
                    Preview(key)
                } else {
                    Select(key)
                }
            }
            K::NextTeam | K::PreviousTeam => {
                let teams = &self.snapshot.config.team_keys;
                let index = teams
                    .iter()
                    .position(|v| Some(v) == self.team.as_ref())
                    .map_or(0, |i| i + 1);
                let delta = if action == K::NextTeam {
                    1
                } else {
                    teams.len()
                };
                return self.team_at((index + delta) % (teams.len() + 1));
            }
            _ if context == F::Board => {
                if let Some(i) = TEAMS.iter().position(|a| *a == action) {
                    return self.team_at(i);
                }
                self.pr_key_action(action, Some(code))
            }
            _ => self.dialog_action(action, cx)?,
        })
    }

    fn team_at(&self, i: usize) -> Option<Intent> {
        Some(Team(if i == 0 {
            None
        } else {
            Some(self.snapshot.config.team_keys.get(i - 1)?.clone())
        }))
    }

    pub fn pr_action(&self, action: K) -> Intent {
        self.pr_key_action(action, None)
    }

    fn pr_key_action(&self, action: K, code: Option<Key>) -> Intent {
        let (Some(d), Some(item)) = (self.current(), self.item()) else {
            return Explain("No pull request selected.");
        };
        let key = &item.key;
        let session = d.session.as_ref().filter(|s| !s.session.stopped);
        let provider = session.map_or(d.next_launch.provider, |s| s.session.provider);
        let attach = || {
            if self.current_pane().is_some_and(|p| !p.ended) {
                return Focus;
            }
            if let Some(s) = d.session.as_ref().filter(|s| s.can_attach) {
                return Send(UserAction::AttachSession { target: target(s) });
            }
            Explain("No agent available to open.")
        };
        let primary = item.eligible_workflows.first().copied();
        let (kind, auto) = match action {
            K::Details => return Details,
            K::PickAgent => return Show(Dialog::Picker(key.clone())),
            K::Browser => {
                return Send(UserAction::OpenBrowser {
                    pr_key: key.clone(),
                });
            }
            K::Agent => return attach(),
            K::Stop => {
                return session
                    .filter(|s| s.can_stop)
                    .map_or(Explain("No session to stop."), |s| {
                        Show(Dialog::Session(target(s)))
                    });
            }
            K::GoAhead | K::NotYet => {
                return decisions::active_hold(d, self.snapshot.captured_at).map_or(
                    Explain("No approval or merge request pending."),
                    |plan| {
                        Show(Dialog::Hold {
                            plan: Box::new(plan.clone()),
                            agent: provider,
                            defer: action == K::NotYet,
                            stale: !decisions::same_plan(&self.snapshot, plan),
                        })
                    },
                );
            }
            K::Merge => {
                if item.group == AttentionGroup::DoneToday {
                    return Explain("This PR is already merged.");
                }
                if decisions::can_direct_merge(d, item, self.snapshot.captured_at) {
                    return Show(decisions::open_merge_dialog(d));
                }
                if session.is_some() {
                    return Explain("An active agent session is already handling this PR.");
                }
                if item.role != riposte_core::agent::Role::Author {
                    return Explain("Direct merge is only available for your own PRs.");
                }
                return Explain("This PR is not ready to merge yet.");
            }
            K::Main => {
                if let Some(q) = &d.open_question {
                    return Show(Dialog::Ask(Box::new(q.clone()), provider));
                }
                if decisions::can_direct_merge(d, item, self.snapshot.captured_at) {
                    return Details;
                }
                let Some(kind) = primary
                    .filter(|_| decisions::active_hold(d, self.snapshot.captured_at).is_none())
                else {
                    return Details;
                };
                if session.is_some() || d.session.as_ref().is_some_and(|s| s.can_attach) {
                    return attach();
                }
                let (kind, finish) = self.launch_options(d, kind);
                (kind, finish == FinishMode::Auto)
            }
            K::Start | K::StartAuto => {
                let keys = self.snapshot.config.keymap.keys_for(action);
                let kind = if keys.len() == 1 {
                    let Some(kind) = primary else {
                        return Explain("This PR is already merged.");
                    };
                    kind
                } else if keys.first().copied() == code {
                    WorkflowKind::Attack
                } else {
                    WorkflowKind::Defend
                };
                (kind, action == K::StartAuto)
            }
            K::Fleche | K::FlecheAuto => (WorkflowKind::Fleche, action == K::FlecheAuto),
            _ => return Details,
        };
        if item.eligible_workflows.is_empty() {
            return Explain("This PR is already merged.");
        }
        if !item.eligible_workflows.contains(&kind) {
            return Explain(match kind {
                WorkflowKind::Attack => "Attack is for teammates’ PRs.",
                WorkflowKind::Defend => "Defend is for your own PRs.",
                WorkflowKind::Fleche => "Flèche is for bot updates.",
            });
        }
        if session.is_some() {
            return attach();
        }
        let choice = self.overrides.get(key).copied();
        if auto {
            Show(Dialog::Launch(
                key.clone(),
                kind,
                choice.unwrap_or(d.next_launch.provider),
            ))
        } else {
            launch(key, kind, choice, FinishMode::Hold)
        }
    }

    fn dialog_action(&self, action: K, cx: &App) -> Option<Intent> {
        let option = OPTIONS.iter().position(|&k| k == action);
        let text = || self.draft.read(cx).value().trim().to_owned();
        let bottom = || self.dialog_scroll.max_offset().y + self.dialog_scroll.offset().y <= px(1.);
        Some(match (self.dialog.as_ref()?, action) {
            (
                Dialog::Hold {
                    plan, defer: false, ..
                },
                K::Confirm,
            ) => {
                if bottom() {
                    decide(plan, HoldDecision::Go)
                } else {
                    Explain("Scroll to the bottom to review the full plan before confirming.")
                }
            }
            (
                Dialog::Merge {
                    pr_key,
                    head_sha,
                    base_branch,
                    merge_queue,
                    method,
                    stale: false,
                    ..
                },
                K::Confirm,
            ) => {
                if self.merge_pending_for(pr_key) {
                    return None;
                }
                if self.snapshot.refresh.signed_out {
                    Explain("Signed out. Run gh auth login.")
                } else if self.snapshot.refresh.offline_since.is_some() {
                    Explain("Offline · Reconnect to merge this pull request.")
                } else if !merge_queue && method.is_none() {
                    Explain("Loading repository merge settings…")
                } else if bottom() {
                    decisions::direct_merge_action(pr_key, head_sha, base_branch, *method)
                } else {
                    Explain("Scroll to the bottom to review the merge details before confirming.")
                }
            }
            (
                Dialog::Hold {
                    plan, defer: true, ..
                },
                K::Send,
            ) if !text().is_empty() => decide(plan, HoldDecision::NotYet { note: Some(text()) }),
            (Dialog::Hold { defer: true, .. }, K::Note) | (Dialog::Ask(..), K::Reply) => Edit,
            (
                Dialog::Hold {
                    plan, defer: true, ..
                },
                _,
            ) => decide(
                plan,
                HoldDecision::NotYet {
                    note: Some(PRESETS.get(option?)?.to_string()),
                },
            ),
            (Dialog::Ask(q, _), K::Send) if !text().is_empty() => {
                answer(q, QuestionAnswer::CustomReply { text: text() })
            }
            (Dialog::Ask(q, _), K::Delegate) => answer(q, QuestionAnswer::Delegated),
            (Dialog::Ask(q, _), _) => answer(
                q,
                QuestionAnswer::Option {
                    option_id: ordered_options(q).get(option?)?.id.clone(),
                },
            ),
            (Dialog::Picker(key), K::ResetAgent) => Pick(key.clone(), None),
            (Dialog::Picker(key), _) => Pick(key.clone(), Some(*AgentProvider::ALL.get(option?)?)),
            (Dialog::Session(t), K::ConfirmStop) => {
                Send(UserAction::StopSession { target: t.clone() })
            }
            (Dialog::Launch(key, kind, p), K::Confirm) => {
                launch(key, *kind, Some(*p), FinishMode::Auto)
            }
            (Dialog::Quit, K::Confirm) if !self.busy() => ConfirmQuit,
            (Dialog::Notices, K::Acknowledge) => {
                let exposure_id = self.snapshot.config.auto_exposure.as_ref()?.exposure_id;
                let auto_bottom = self.auto_notice_scroll.max_offset().y
                    + self.auto_notice_scroll.offset().y
                    <= px(1.);
                if auto_bottom {
                    Send(UserAction::AcknowledgeAutoExposure { exposure_id })
                } else {
                    Explain("Scroll to the bottom before acknowledging.")
                }
            }
            _ => return None,
        })
    }
}

impl Inbox {
    pub fn help(&self) -> Div {
        use K::*;
        let c = self.colors;
        let mut out = col().gap(px(7.)).flex_shrink_0();
        for (heading, actions) in [
            (
                "Inbox",
                &[
                    ("Previous / next PR", &[Up, Down][..]),
                    ("Previous / next team", &[PreviousTeam, NextTeam]),
                    ("All teams / jump to team", &TEAMS),
                    ("Open or focus details", &[Main, Details]),
                    ("Find a PR / show more merged PRs", &[Find, More]),
                    ("Refresh / notifications", &[Refresh, Notices]),
                    (
                        "Pick agent / open agent / browser",
                        &[PickAgent, Agent, Browser],
                    ),
                    ("Week / help / quit", &[K::Week, Help, K::Quit]),
                ][..],
            ),
            (
                "Workflows",
                &[
                    ("Attack / Defend with Ask first", &[Start][..]),
                    ("Attack / Defend with Auto", &[StartAuto]),
                    ("Flèche · Ask first / Auto", &[Fleche, FlecheAuto]),
                    ("Direct merge ready PR", &[Merge]),
                    (
                        "Review plan / Not yet / Stop session",
                        &[GoAhead, NotYet, Stop],
                    ),
                ],
            ),
            (
                "Decisions",
                &[
                    ("Choose an option", &OPTIONS[..]),
                    ("Reply / let agent decide", &[Reply, Delegate]),
                    ("Write a note / send text", &[Note, K::Send]),
                    ("Reset agent", &[ResetAgent]),
                    (
                        "Confirm / confirm stop / acknowledge",
                        &[Confirm, ConfirmStop, Acknowledge],
                    ),
                ],
            ),
            (
                "Week",
                &[
                    ("Older / newer", &[PreviousWeek, NextWeek][..]),
                    ("Write report / open report", &[WriteReport, OpenReport]),
                ],
            ),
            (
                "Navigation",
                &[
                    (
                        "Preview results / apply search",
                        &[PreviousResult, NextResult, ApplyFilter][..],
                    ),
                    ("Scroll up / down", &[ScrollUp, ScrollDown]),
                    ("Page up / down", &[PageUp, PageDown]),
                    ("Go back", &[Back]),
                ],
            ),
        ] {
            out = out.child(bold(heading, 14., c.accent).mt(px(6.)));
            for (name, actions) in actions {
                let keycaps = actions
                    .iter()
                    .flat_map(|&a| self.snapshot.config.keymap.keys_for(a))
                    .map(key_label)
                    .collect::<Vec<_>>()
                    .join("  ");
                out = out.child(
                    row()
                        .gap(px(8.))
                        .child(label(name, 13., c.second).flex_1())
                        .child(mono(keycaps, 12., c.ink)),
                );
            }
        }
        let mac = cfg!(target_os = "macos");
        out = out.child(bold("Desktop and terminal", 14., c.accent).mt(px(6.)));
        for (name, k) in [
            ("Previous / next queue", "↑ / ↓"),
            ("Collapse / expand group", "← / →"),
            ("Settings", ","),
            ("Commands", "K"),
            ("Find", "F"),
            ("Back to Inbox", "B"),
            ("Next PR that needs you", "J"),
            ("Focus terminal", "L"),
            ("Expand terminal", "E"),
            ("Toggle terminal", "T"),
        ] {
            let modifier = if k.contains('/') {
                if mac { "⌥" } else { "Alt+" }
            } else if mac {
                "⌘"
            } else if matches!(k, "K" | "F" | ",") {
                "Ctrl+"
            } else {
                "Alt+"
            };
            out = out.child(
                row()
                    .child(label(name, 13., c.second))
                    .child(space())
                    .child(mono(format!("{modifier}{k}"), 12., c.ink)),
            );
        }
        out
    }
}

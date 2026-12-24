use super::*;
use Intent::*;
use riposte_core::{
    agent::SessionSignal,
    board::RowClauseTone,
    pull::{PrEventKind, ReadinessState, ReviewVerdict},
    week::format_compact_age,
};

pub fn ownership(item: &BoardItem) -> &str {
    match item.role {
        riposte_core::agent::Role::Author => "You",
        riposte_core::agent::Role::Lander => "Bot",
        riposte_core::agent::Role::Reviewer => &item.author,
    }
}

fn title_parts(item: &BoardItem) -> (String, String) {
    let title = clean(&item.title);
    if let Some((tag, rest)) = title.split_once(' ')
        && let Some((prefix, number)) = tag.trim_matches(['[', ']', '(', ')']).split_once('-')
        && item
            .team
            .as_ref()
            .is_some_and(|t| t.eq_ignore_ascii_case(prefix))
        && number.parse::<u64>().is_ok()
    {
        return (tag.to_owned(), rest.to_owned());
    }
    (String::new(), title)
}

fn history(event: &PrEventKind) -> String {
    use PrEventKind::*;
    match event {
        CommitPushed { sha, author } => format!(
            "{author} pushed {}",
            sha.chars().take(7).collect::<String>()
        ),
        ReviewSubmitted {
            author, verdict, ..
        } => format!(
            "{author} {}",
            match verdict {
                ReviewVerdict::Approved => "approved",
                ReviewVerdict::ChangesRequested => "requested changes",
                ReviewVerdict::Commented => "left a review",
                ReviewVerdict::Dismissed => "had a review dismissed",
            }
        ),
        ReviewDismissed { reviewer, .. } => format!(
            "Review dismissed · {}",
            reviewer.as_deref().unwrap_or("reviewer")
        ),
        CommentAdded { author, .. } => format!("{author} commented"),
        ReviewRequested { .. } => "Review requested".into(),
        ThreadResolved { .. } => "Review point resolved".into(),
        MarkedReadyForReview => "Ready for review".into(),
        ConvertedToDraft => "Moved back to draft".into(),
        Merged { .. } => "Merged".into(),
        Closed => "Closed".into(),
        Reopened => "Reopened".into(),
    }
}

fn status(s: &SessionSnapshot) -> &'static str {
    match s.signal {
        SessionSignal::Question { .. } => "Ask",
        SessionSignal::Hold { .. } => "Hold",
        SessionSignal::Watching { .. } => "Watching",
        SessionSignal::Stopped { .. } => "Exited",
        SessionSignal::Unconfirmed { .. } => "Unconfirmed",
        SessionSignal::PermissionRequired { .. } => "Permission",
        SessionSignal::SignInRequired { .. } => "Sign in",
        SessionSignal::Active { .. } => "Working",
    }
}

impl Inbox {
    fn header(&self, compact: bool, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let s = &self.snapshot;
        let r = &s.refresh;
        let sync = if r.signed_out {
            "Signed out"
        } else if r.offline_since.is_some() {
            "Offline"
        } else if r.refreshing {
            "Refreshing"
        } else if r.rate_limited {
            "Rate limited"
        } else if s.is_demo {
            "Demo"
        } else if r.last_complete_refresh_at.is_some() {
            "Up to date"
        } else {
            "Refresh"
        };
        let mut bar = row()
            .h(px(57.))
            .flex_shrink_0()
            .px(px(if compact { 12. } else { 20. }))
            .gap(px(7.))
            .bg(rgb(c.chrome))
            .border_b_1()
            .border_color(rgb(c.cut))
            .child(
                bold("R", 18., c.on_fill)
                    .bg(rgb(c.fill))
                    .rounded(px(8.))
                    .px(px(8.))
                    .py(px(2.)),
            )
            .child(bold("Riposte", 17., c.ink).mr(px(if compact { 6. } else { 21. })));
        let mut tabs = row().id("teams").flex_1().gap(px(4.)).overflow_x_scroll();
        for (key, n) in std::iter::once((None, s.board.all_needs_you_count)).chain(
            s.board
                .team_counts
                .iter()
                .map(|t| (Some(t.key.clone()), t.needs_you_count)),
        ) {
            let name = key.as_deref().unwrap_or("All");
            let active = self.team == key && !self.week;
            let body = row()
                .flex_shrink_0()
                .gap(px(7.))
                .rounded(px(8.))
                .px(px(10.))
                .h(px(32.))
                .when(active, |e| e.bg(rgb(c.tint)))
                .child(bold(name, 13., if active { c.accent } else { c.second }))
                .child(if n > 0 {
                    chip(n.to_string(), c.need, c.gold)
                } else {
                    label("0", 12., c.sub)
                });
            tabs = tabs.child(self.control(format!("team-{name}"), body, Team(key), cx));
        }
        let dark = gpui_cn::Theme::global(cx).is_dark();
        bar = bar
            .child(tabs)
            .child(
                self.control(
                    "refresh",
                    row()
                        .px(px(8.))
                        .py(px(4.))
                        .gap(px(6.))
                        .rounded(px(6.))
                        .child(label("↻", 17., c.second))
                        .child(label(sync, 12.5, c.sub)),
                    Send(UserAction::Refresh { force_pr: None }),
                    cx,
                ),
            )
            .child(self.button(
                if cfg!(target_os = "macos") {
                    "⌘ K"
                } else {
                    "Ctrl K"
                },
                Show(Dialog::Commands),
                cx,
            ))
            .child(self.button(self.hint(Binding::Help), Show(Dialog::Help), cx))
            .child(self.button(
                if dark { "☼  Light" } else { "◐  Dark" },
                Theme(if dark {
                    ThemeMode::Light
                } else {
                    ThemeMode::Dark
                }),
                cx,
            ))
            .child(self.button(if self.week { "Inbox" } else { "Week" }, Week, cx));
        bar
    }

    pub fn notice_list(&self, cx: &Context<Self>) -> Div {
        if self.snapshot.config.auto_exposure.is_none()
            && self.snapshot.config.reload_error.is_none()
            && !self.snapshot.refresh.signed_out
            && self.snapshot.refresh.offline_since.is_none()
            && self.notice.is_none()
        {
            return label("No notices", 14., self.colors.sub);
        }
        self.notices(cx)
    }

    fn notices(&self, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let s = &self.snapshot;
        let mut notices = col().flex_shrink_0();
        let banner = |msg: String| {
            row()
                .px(px(18.))
                .py(px(6.))
                .gap(px(12.))
                .bg(rgb(c.soft))
                .border_b_1()
                .border_color(rgb(c.rim))
                .child(bold(msg, 13., c.second).flex_1())
        };
        if let Some(a) = &s.config.auto_exposure {
            let list = a
                .newly_exposed_teams
                .iter()
                .chain(&a.newly_exposed_repos)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            notices = notices.child(
                banner(format!(
                    "Auto finish enabled for {list}. Agents can finish without a go-ahead."
                ))
                .child(self.button(
                    "Acknowledge",
                    Send(UserAction::AcknowledgeAutoExposure {
                        exposure_id: a.exposure_id,
                    }),
                    cx,
                )),
            );
        }
        if let Some(err) = &s.config.reload_error {
            notices = notices.child(banner(format!(
                "Keeping previous settings · {} line {} · {} {}",
                err.file.display(),
                err.line,
                err.message,
                err.suggestion.as_deref().unwrap_or("")
            )));
        }
        if s.refresh.signed_out {
            notices = notices.child(banner(
                "Signed out · Run gh auth login, then refresh.".into(),
            ));
        } else if s.refresh.offline_since.is_some() {
            notices = notices.child(banner(
                "Offline · Showing saved data. Go ahead needs a fresh verification.".into(),
            ));
        }
        if let Some(msg) = &self.notice {
            notices = notices.child(banner(msg.clone()).child(self.link("Dismiss", Dismiss, cx)));
        }
        notices
    }

    fn board(&self, cx: &Context<Self>) -> Div {
        use AttentionGroup::*;
        let c = self.colors;
        let items = self.visible();
        let mut list = col()
            .id("board")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.list_scroll)
            .px(px(10.))
            .pb(px(14.));
        if items.is_empty() {
            list = list.child(
                label(
                    if self.query.is_empty() {
                        "No open pull requests"
                    } else {
                        "No matches. Try a different search."
                    },
                    14.,
                    c.sub,
                )
                .p(px(12.)),
            );
        }
        for (group, mark) in [
            (NeedsYou, "●"),
            (WithAgent, "◈"),
            (Waiting, "◷"),
            (DoneToday, "✓"),
        ] {
            let n = self
                .snapshot
                .board
                .items
                .iter()
                .filter(|i| i.group == group && self.matches(i))
                .count();
            if n == 0 && group != NeedsYou {
                continue;
            }
            let urgent = group == NeedsYou && n > 0;
            list = list.child(
                row()
                    .h(px(40.))
                    .flex_shrink_0()
                    .px(px(9.))
                    .gap(px(8.))
                    .child(label(mark, 13., if urgent { c.need } else { c.sub }))
                    .child(bold(group.label(), 14., c.ink))
                    .child(chip(
                        n.to_string(),
                        if urgent { c.need } else { c.second },
                        if urgent { c.gold } else { c.hover },
                    ))
                    .child(space())
                    .when(urgent, |e| e.child(self.link("Next ↓", Next, cx)))
                    .when(group == DoneToday && n > 5 && self.query.is_empty(), |e| {
                        e.child(self.link(
                            if self.show_done {
                                "Show five"
                            } else {
                                "Show all"
                            },
                            Done,
                            cx,
                        ))
                    }),
            );
            if n == 0 {
                list = list.child(
                    label("Nobody’s waiting for you", 13., c.sub)
                        .px(px(12.))
                        .py(px(6.)),
                );
            }
            for item in items.iter().filter(|i| i.group == group) {
                let selected = Some(&item.key) == self.selected.as_ref();
                let (_, title) = title_parts(item);
                let primary = &item.row_status.primary;
                let fg = match primary.tone {
                    RowClauseTone::Bad => c.bad,
                    RowClauseTone::Good => c.good,
                    _ if urgent => c.need,
                    _ => c.second,
                };
                let mut status = if primary.text.is_empty() {
                    item.status_sentence.clone()
                } else {
                    primary.text.clone()
                };
                if let Some(a) = &item.row_status.activity {
                    status.push_str(&format!("  ·  {}", a.display_text()));
                }
                let body = col()
                    .gap(px(3.))
                    .flex_shrink_0()
                    .mb(px(3.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(rgb(if selected { c.rim } else { c.side }))
                    .bg(rgb(if selected { c.tint } else { c.side }))
                    .px(px(12.))
                    .py(px(9.))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(bold(title, 14.5, c.ink).truncate().flex_1())
                            .child(
                                label(
                                    if item.overdue {
                                        format!("Overdue · {}", item.display_age)
                                    } else {
                                        item.display_age.clone()
                                    },
                                    12.,
                                    if item.overdue { c.bad } else { c.sub },
                                )
                                .flex_shrink_0(),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(7.))
                            .when_some(item.eligible_workflows.first(), |e, kind| {
                                let own = *kind == WorkflowKind::Defend;
                                e.child(
                                    chip(
                                        decisions::workflow_name(*kind),
                                        if own { c.accent } else { c.second },
                                        if own && !selected {
                                            c.tint
                                        } else if selected {
                                            c.paper
                                        } else {
                                            c.hover
                                        },
                                    )
                                    .w(px(62.))
                                    .text_center(),
                                )
                            })
                            .child(
                                bold(
                                    ownership(item),
                                    12.5,
                                    if item.role == riposte_core::agent::Role::Author {
                                        c.accent
                                    } else {
                                        c.second
                                    },
                                )
                                .max_w(px(95.))
                                .truncate(),
                            )
                            .child(label("·", 12., c.sub))
                            .child(
                                mono(
                                    item.key.slug(),
                                    12.,
                                    if selected { c.accent } else { c.sub },
                                )
                                .truncate()
                                .flex_1(),
                            ),
                    )
                    .child(label(status, 13., fg).truncate());
                list =
                    list.child(self.control(item.key.slug(), body, Select(item.key.clone()), cx));
            }
        }
        col()
            .h_full()
            .w(relative(0.39))
            .max_w(px(580.))
            .flex_shrink_0()
            .bg(rgb(c.side))
            .border_r_1()
            .border_color(rgb(c.cut))
            .child(
                div().px(px(16.)).pt(px(14.)).pb(px(4.)).child(
                    Input::new(&self.search)
                        .id("search")
                        .cleanable(true)
                        .suffix(mono(self.hint(Binding::Find), 13., c.sub)),
                ),
            )
            .child(list)
    }

    fn detail(&self, compact: bool, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let Some(d) = self.current() else {
            let empty = self.snapshot.board.items.is_empty();
            let title = if !empty {
                "No matching pull requests"
            } else if self.snapshot.refresh.refreshing {
                "Loading pull requests…"
            } else if !self.snapshot.refresh.has_cache {
                "Waiting for the first refresh"
            } else {
                "No open pull requests"
            };
            return col()
                .flex_1()
                .justify_center()
                .items_center()
                .gap(px(12.))
                .child(bold(title, 18., c.sub))
                .when(empty, |e| {
                    e.child(label(
                        "Check gh auth status and your configured repositories.",
                        14.,
                        c.sub,
                    ))
                    .child(self.button(
                        "Refresh",
                        Send(UserAction::Refresh { force_pr: None }),
                        cx,
                    ))
                })
                .when(!empty, |e| e.child(self.button("Edit search", Search, cx)));
        };
        let Some(item) = self.snapshot.board.items.iter().find(|i| i.key == d.pr_key) else {
            return div();
        };
        let (tag, title) = title_parts(item);
        let pr = &d.pull_request;
        let source = self.overrides.get(&d.pr_key);
        let provider = source.copied().unwrap_or(d.next_launch.provider);
        let source = if source.is_some() {
            "picker".into()
        } else {
            d.next_launch.winning_source.to_string()
        };
        let mut identity = row()
            .gap(px(7.))
            .child(
                self.link(
                    format!("{}  ↗", d.pr_key.slug()),
                    Send(UserAction::OpenBrowser {
                        pr_key: d.pr_key.clone(),
                    }),
                    cx,
                )
                .font_family("JetBrains Mono"),
            )
            .child(space())
            .child(self.button(
                format!("{}  ·  {}  ⌄", provider.display_name(), source),
                Show(Dialog::Picker(d.pr_key.clone())),
                cx,
            ));
        if let Some(s) = d
            .session
            .as_ref()
            .filter(|s| !s.session.stopped && s.can_stop)
        {
            identity = identity.child(self.button("•••", Show(Dialog::Session(target(s))), cx));
        }
        let mut details = col()
            .gap(px(if compact { 10. } else { 14. }))
            .p(px(if compact { 14. } else { 21. }))
            .flex_shrink_0()
            .child(
                col()
                    .gap(px(5.))
                    .child(identity)
                    .child(bold(title, if compact { 21. } else { 24. }, c.ink))
                    .child(
                        row()
                            .gap(px(10.))
                            .when(!tag.is_empty(), |e| e.child(bold(tag, 13., c.sub)))
                            .child(label(
                                if item.role == riposte_core::agent::Role::Author {
                                    format!("by you ({})", pr.author)
                                } else {
                                    format!("by {}", pr.author)
                                },
                                13.,
                                c.sub,
                            ))
                            .child(mono(
                                format!("·  {}", pr.head_sha.chars().take(8).collect::<String>()),
                                12.,
                                c.sub,
                            )),
                    ),
            )
            .child(self.actions(d, item, cx));
        let mut checklist = col().gap(px(7.)).child(bold("Readiness", 15., c.ink));
        let mut checks = vec![];
        for entry in &item.readiness {
            let (symbol, color) = match entry.state {
                ReadinessState::Pass => ("✓", c.good),
                ReadinessState::Pending => ("○", c.sub),
                ReadinessState::Fail => ("×", c.bad),
            };
            checks.push(
                row()
                    .gap(px(8.))
                    .items_start()
                    .flex_1()
                    .child(bold(symbol, 14., color))
                    .child(label(&entry.label, 13., c.second).flex_1()),
            );
        }
        if let Some(desc) = item.pending_reviews.details_label() {
            checks.push(
                row()
                    .gap(px(7.))
                    .flex_1()
                    .child(label("○", 14., c.sub))
                    .child(
                        label(
                            format!(
                                "{}  {}",
                                desc,
                                item.pending_reviews.display_names().join(", ")
                            ),
                            13.,
                            c.second,
                        )
                        .flex_1(),
                    ),
            );
        }
        let mut elements = checks.into_iter();
        while let Some(left) = elements.next() {
            checklist = checklist.child(
                row()
                    .gap(px(14.))
                    .items_start()
                    .child(left)
                    .children(elements.next()),
            );
        }
        if item.readiness.is_empty() {
            checklist = checklist.child(label("Waiting for PR details", 13., c.sub));
        }
        details = details.child(checklist).child(line(c));
        let mut timeline = col().gap(px(7.)).child(
            row()
                .gap(px(8.))
                .child(bold("History", 15., c.ink))
                .child(label(d.history.len().to_string(), 12., c.sub))
                .child(space())
                .when(d.history.len() > if compact { 1 } else { 2 }, |e| {
                    e.child(self.link(
                        if self.all_history {
                            "Show less"
                        } else {
                            "View all"
                        },
                        History,
                        cx,
                    ))
                }),
        );
        let mut events = d.history.iter().collect::<Vec<_>>();
        events.sort_by_key(|e| std::cmp::Reverse(e.at));
        for event in events.into_iter().take(if self.all_history {
            usize::MAX
        } else if compact {
            1
        } else {
            2
        }) {
            let age = (self.snapshot.captured_at.as_second() - event.at.as_second()).max(0) as u64;
            timeline = timeline.child(
                row()
                    .gap(px(10.))
                    .child(label("•", 15., c.sub))
                    .child(label(history(&event.kind), 13., c.second).flex_1())
                    .child(mono(format_compact_age(age), 11.5, c.sub)),
            );
        }
        if d.history.is_empty() {
            timeline = timeline.child(label("No recorded events yet", 13., c.sub));
        }
        col().flex_1().min_h_0().child(
            div()
                .id("details")
                .when(self.details_focus, |e| {
                    e.border_l_2().border_color(rgb(c.accent))
                })
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.detail_scroll)
                .child(details.child(timeline)),
        )
    }

    fn sessions(&self, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let mut pills = row()
            .id("sessions")
            .gap(px(8.))
            .flex_1()
            .overflow_x_scroll();
        let mut count = 0;
        for i in &self.snapshot.board.items {
            let detail = self.snapshot.pr_details.get(&i.key);
            let session = detail.and_then(|d| d.session.as_ref());
            let ended = self.panes.get(&i.key).is_some_and(|p| p.ended);
            if !ended
                && session
                    .is_none_or(|s| s.session.stopped && s.session.unexpected_exit_at.is_none())
            {
                continue;
            }
            count += 1;
            let provider = session.map_or("Agent", |s| s.session.provider.display_name());
            let selected = Some(&i.key) == self.selected.as_ref() && !self.week;
            let status = if ended {
                "Exited"
            } else {
                session.map_or("Exited", status)
            };
            let color = if i.group == AttentionGroup::NeedsYou {
                c.need
            } else {
                c.sub
            };
            let body = row()
                .h(px(31.))
                .px(px(10.))
                .gap(px(7.))
                .flex_shrink_0()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(if selected { c.rim } else { c.cut }))
                .bg(rgb(if selected { c.tint } else { c.paper }))
                .child(bold(
                    format!("{provider}  #{}", i.key.number()),
                    12.5,
                    c.ink,
                ))
                .child(label(format!("•  {status}"), 12., color));
            pills = pills.child(self.control(
                format!("session-{}", i.key.slug()),
                body,
                Select(i.key.clone()),
                cx,
            ));
        }
        row()
            .h(px(52.))
            .px(px(17.))
            .flex_shrink_0()
            .bg(rgb(c.chrome))
            .border_t_1()
            .border_color(rgb(c.cut))
            .gap(px(14.))
            .child(bold("Active sessions", 12.5, c.second))
            .child(pills)
            .when(count == 0, |e| {
                e.child(label("No agents running", 13., c.sub))
            })
    }
}

impl Render for Inbox {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = self.colors;
        let compact = w.viewport_size().width < px(1100.);
        let body = if self.week {
            self.week_view(w.viewport_size().height < px(755.), cx)
        } else {
            row().flex_1().min_h_0().child(self.board(cx)).child(
                col()
                    .flex_1()
                    .h_full()
                    .when(!self.expanded, |e| e.child(self.detail(compact, cx)))
                    .child(self.terminal(w, cx)),
            )
        };
        col()
            .size_full()
            .track_focus(&self.focus)
            .key_context("Inbox")
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, w, cx| {
                this.key_down(event, w, cx);
            }))
            .bg(rgb(c.paper))
            .text_color(rgb(c.ink))
            .text_size(px(14.))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, w, cx| {
                if this.dragging && e.pressed_button == Some(MouseButton::Left) {
                    this.height = Some(w.viewport_size().height - e.position.y - px(52.));
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .child(self.notices(cx))
            .child(
                col()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(self.header(compact, cx))
                    .child(body)
                    .child(self.sessions(cx))
                    .when_some(self.dialog.as_ref(), |e, d| e.child(self.modal(d, w, cx))),
            )
    }
}

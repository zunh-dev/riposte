use super::*;
use Intent::*;
use riposte_core::{
    agent::SessionSignal,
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

pub(super) fn title_parts(item: &BoardItem) -> (String, String) {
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

fn history(event: &PrEventKind, c: Palette) -> Div {
    use PrEventKind::*;
    let (icon, actor, verb, color) = match event {
        CommitPushed { author, .. } => (Glyph::Commit, author.as_str(), "pushed", c.second),
        ReviewSubmitted {
            author, verdict, ..
        } => match verdict {
            ReviewVerdict::Approved => (Glyph::Approved, author.as_str(), "approved", c.good),
            ReviewVerdict::ChangesRequested => {
                (Glyph::Review, author.as_str(), "requested changes", c.need)
            }
            ReviewVerdict::Commented => (Glyph::Review, author.as_str(), "left a review", c.second),
            ReviewVerdict::Dismissed => (
                Glyph::Review,
                author.as_str(),
                "had a review dismissed",
                c.sub,
            ),
        },
        ReviewDismissed { reviewer, .. } => (
            Glyph::Review,
            reviewer.as_deref().unwrap_or("Reviewer"),
            "had a review dismissed",
            c.sub,
        ),
        CommentAdded { author, .. } => (Glyph::Review, author.as_str(), "commented", c.second),
        ReviewRequested { .. } => (Glyph::Review, "", "Review requested", c.second),
        ThreadResolved { .. } => (Glyph::Approved, "", "Review point resolved", c.good),
        MarkedReadyForReview => (Glyph::Review, "", "Ready for review", c.accent),
        ConvertedToDraft => (Glyph::File, "", "Moved back to draft", c.sub),
        Merged { .. } => (Glyph::Branch, "", "Merged", c.good),
        Closed => (Glyph::Clear, "", "Closed", c.bad),
        Reopened => (Glyph::Branch, "", "Reopened", c.accent),
    };
    row()
        .flex_1()
        .gap(px(7.))
        .child(
            row()
                .size(px(23.))
                .rounded_full()
                .justify_center()
                .bg(rgb(c.hover))
                .child(icon.draw(15., if color == c.second { c.accent } else { color })),
        )
        .when(!actor.is_empty(), |e| {
            e.child(bold(actor, 13., c.ink).truncate().max_w(px(162.)))
        })
        .child(label(verb, 13., color))
        .when_some(
            if let CommitPushed { sha, .. } = event {
                Some(sha)
            } else {
                None
            },
            |e, sha| {
                e.child(
                    mono(sha.chars().take(7).collect::<String>(), 11.5, c.accent)
                        .px(px(6.))
                        .py(px(1.))
                        .bg(rgb(c.soft))
                        .rounded(px(5.)),
                )
            },
        )
}

fn status(s: &SessionSnapshot) -> &'static str {
    match s.signal {
        SessionSignal::Question { .. } => "Question",
        SessionSignal::Hold { action_kind, .. } => decisions::hold_labels(action_kind).status,
        SessionSignal::Watching { .. } => "Watching",
        SessionSignal::Stopped { .. } => "Exited",
        SessionSignal::Unconfirmed { .. } => "Status unknown",
        SessionSignal::PermissionRequired { .. } => "Needs permission",
        SessionSignal::SignInRequired { .. } => "Sign in",
        SessionSignal::Active { .. } => "Working",
    }
}

impl Inbox {
    fn header(&self, compact: bool, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        let dark = gpui_cn::Theme::global(cx).is_dark();
        let logo = icons::toolbar_logo(w, cx);
        let tool = |id: &'static str, icon: Glyph, action: Intent| {
            self.control(
                id,
                row()
                    .size(ACTION_HEIGHT)
                    .rounded(px(7.))
                    .justify_center()
                    .hover(|e| e.bg(rgb(c.hover)))
                    .child(icon.draw(18., c.second)),
                action,
                cx,
            )
        };
        let unread = self.notifications.unread_count();
        let has_critical = self.has_critical_system_alert();
        let bell_open = self.dialog == Some(Dialog::Notices);
        let badge_text = if unread > 9 {
            "9+".to_owned()
        } else {
            unread.to_string()
        };
        let bell_button = self.control(
            "Notifications",
            row()
                .h(ACTION_HEIGHT)
                .px(px(if unread > 0 { 8. } else { 7. }))
                .gap(px(5.))
                .rounded(px(7.))
                .justify_center()
                .when(bell_open, |e| e.bg(rgb(c.tint)))
                .hover(|e| e.bg(rgb(c.hover)))
                .child(Glyph::Bell.draw(
                    18.,
                    if bell_open {
                        c.accent
                    } else if has_critical {
                        c.need
                    } else {
                        c.second
                    },
                ))
                .when(unread > 0, |e| {
                    e.child(
                        row()
                            .id("notification-badge")
                            .test_support()
                            .h(px(17.))
                            .min_w(px(17.))
                            .px(px(4.))
                            .rounded_full()
                            .justify_center()
                            .bg(rgb(if has_critical { c.need } else { c.accent }))
                            .child(bold(badge_text, 10.5, c.on_fill)),
                    )
                })
                .when(unread == 0 && has_critical, |e| {
                    e.child(
                        div()
                            .id("notification-alert-dot")
                            .test_support()
                            .size(px(7.))
                            .rounded_full()
                            .bg(rgb(c.need)),
                    )
                }),
            if bell_open {
                Cancel
            } else {
                Show(Dialog::Notices)
            },
            cx,
        );
        row()
            .id("toolbar-header")
            .test_support()
            .h(px(58.))
            .flex_shrink_0()
            .px(px(if compact { 12. } else { 18. }))
            .gap(px(7.))
            .bg(rgb(c.chrome))
            .border_b_1()
            .border_color(rgb(c.cut))
            .child(logo)
            .child(bold("Riposte", 17., c.ink).mr(px(if compact { 16. } else { 38. })))
            .child(label(if self.week { "Week" } else { "Inbox" }, 13., c.sub))
            .when(!self.week, |e| {
                e.child(Glyph::Right.draw(12., c.sub)).child(
                    bold(self.team.as_deref().unwrap_or("All teams"), 13., c.second).truncate(),
                )
            })
            .child(space())
            .child(
                self.control(
                    "Refresh",
                    row()
                        .px(px(7.))
                        .gap(px(6.))
                        .h(ACTION_HEIGHT)
                        .child(Glyph::Refresh.draw(15., c.sub))
                        .child(label(sync, 12.5, c.sub)),
                    Send(UserAction::Refresh { force_pr: None }),
                    cx,
                ),
            )
            .child(self.button(if self.week { "Inbox" } else { "Week" }, Week, cx))
            .child(self.button("Commands", Show(Dialog::Commands), cx))
            .child(bell_button)
            .child(tool(
                if dark { "Light theme" } else { "Dark theme" },
                if dark { Glyph::Sun } else { Glyph::Moon },
                Intent::Theme(if dark {
                    ThemeMode::Light
                } else {
                    ThemeMode::Dark
                }),
            ))
            .child(tool("Keyboard shortcuts", Glyph::Keys, Show(Dialog::Help)))
            .child(tool("Settings", Glyph::Gear, Show(Dialog::Settings)))
    }

    /// High-severity system strips that must stay visible and actionable above dialogs and Week.
    fn critical_notices(&self, cx: &Context<Self>) -> Div {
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
        let warning = |msg: String| {
            row()
                .px(px(18.))
                .py(px(6.))
                .gap(px(12.))
                .bg(rgb(c.gold))
                .border_b_1()
                .border_color(rgb(c.need))
                .child(bold(msg, 13., c.need).flex_1())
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
                warning(format!(
                    "Auto is on for {list}. Agents can approve or merge without asking."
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
                if s.refresh.has_cache {
                    "Offline. Showing saved PRs. Reconnect to verify plans."
                } else {
                    "Offline. Reconnect and refresh to load PRs."
                }
                .into(),
            ));
        }
        notices
    }

    /// Compact cards for active critical system alerts pinned inside the Notification Center.
    pub(crate) fn critical_alert_cards(&self, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let s = &self.snapshot;
        let mut cards = col().gap(px(8.));
        if let Some(a) = &s.config.auto_exposure {
            let list = a
                .newly_exposed_teams
                .iter()
                .chain(&a.newly_exposed_repos)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            cards = cards.child(
                col()
                    .gap(px(8.))
                    .p(px(10.))
                    .rounded(px(9.))
                    .bg(rgb(c.gold))
                    .border_1()
                    .border_color(rgb(c.need))
                    .child(bold(
                        format!(
                            "Auto is on for {list}. Agents can approve or merge without asking."
                        ),
                        12.5,
                        c.need,
                    ))
                    .child(row().justify_end().child(self.control(
                        "notif-acknowledge-auto",
                        action_body(c).child(bold("Acknowledge", 13., c.second)),
                        Send(UserAction::AcknowledgeAutoExposure {
                            exposure_id: a.exposure_id,
                        }),
                        cx,
                    ))),
            );
        }
        let info_card = |title: &str, detail: String| {
            col()
                .gap(px(3.))
                .p(px(10.))
                .rounded(px(9.))
                .bg(rgb(c.paper))
                .border_1()
                .border_color(rgb(c.rim))
                .child(bold(title, 12.5, c.ink))
                .child(label(detail, 12.5, c.second))
        };
        if let Some(err) = &s.config.reload_error {
            cards = cards.child(info_card(
                "Keeping previous settings",
                format!(
                    "{} line {} · {} {}",
                    err.file.display(),
                    err.line,
                    err.message,
                    err.suggestion.as_deref().unwrap_or("")
                ),
            ));
        }
        if s.refresh.signed_out {
            cards = cards.child(info_card(
                "Signed out",
                "Run gh auth login, then refresh.".into(),
            ));
        } else if s.refresh.offline_since.is_some() {
            cards = cards.child(info_card(
                "Offline",
                if s.refresh.has_cache {
                    "Showing saved PRs. Reconnect to verify plans."
                } else {
                    "Reconnect and refresh to load PRs."
                }
                .into(),
            ));
        }
        cards
    }

    fn detail(&self, compact: bool, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let Some(d) = self.current() else {
            let empty = self.snapshot.board.items.is_empty();
            let folded = self
                .snapshot
                .board
                .items
                .iter()
                .find(|i| {
                    self.matches(i)
                        && self.category.is_none_or(|g| g == i.group)
                        && self.folded.contains(&i.group)
                })
                .map(|i| i.group);
            let title = if folded.is_some() {
                "Queue collapsed"
            } else if !empty && self.query.is_empty() {
                "This queue is empty"
            } else if !empty {
                "No matching pull requests"
            } else if self.snapshot.refresh.refreshing {
                "Loading pull requests…"
            } else if !self.snapshot.refresh.has_cache {
                "Refresh to load pull requests"
            } else {
                "No open pull requests"
            };
            return col()
                .flex_1()
                .justify_center()
                .items_center()
                .gap(px(12.))
                .child(bold(title, 18., c.sub))
                .when(empty && !self.snapshot.refresh.refreshing, |e| {
                    e.when(self.snapshot.refresh.has_cache, |e| {
                        e.child(label(
                            "You can check which repositories are listed in Settings.",
                            14.,
                            c.sub,
                        ))
                    })
                    .child(self.button(
                        "Refresh",
                        Send(UserAction::Refresh { force_pr: None }),
                        cx,
                    ))
                })
                .when_some(folded, |e, group| {
                    e.child(self.button(
                        format!("Expand {}", group.label()),
                        Fold(group, false),
                        cx,
                    ))
                })
                .when(!empty && folded.is_none(), |e| {
                    if self.query.is_empty() {
                        e.child(self.button("View all PRs", Category(None), cx))
                    } else {
                        e.child(self.button("Clear search", ClearSearch, cx))
                    }
                });
        };
        let Some(item) = self.snapshot.board.items.iter().find(|i| i.key == d.pr_key) else {
            return div();
        };
        let (tag, title) = title_parts(item);
        let pr = &d.pull_request;
        let source = self.overrides.get(&d.pr_key);
        let provider = source.copied().unwrap_or(d.next_launch.provider);
        let source = if source.is_some() {
            "your choice".into()
        } else {
            d.next_launch.winning_source.to_string()
        };
        let mut identity = row()
            .gap(px(7.))
            .child(
                self.control(
                    "Open in browser",
                    row()
                        .h(ACTION_HEIGHT)
                        .gap(px(5.))
                        .flex_1()
                        .child(mono(d.pr_key.slug(), 12.5, c.accent).truncate())
                        .child(Glyph::External.draw(14., c.accent)),
                    Send(UserAction::OpenBrowser {
                        pr_key: d.pr_key.clone(),
                    }),
                    cx,
                ),
            )
            .child(
                self.control(
                    "Pick agent",
                    action_body(c)
                        .child(bold(provider.display_name(), 13., c.ink))
                        .child(label(source, 12., c.sub).truncate().max_w(px(if compact {
                            68.
                        } else {
                            124.
                        })))
                        .child(Glyph::Down.draw(13., c.sub)),
                    Show(Dialog::Picker(d.pr_key.clone())),
                    cx,
                ),
            );
        if let Some(s) = d
            .session
            .as_ref()
            .filter(|s| !s.session.stopped && s.can_stop)
        {
            identity = identity.child(self.control(
                "Session actions",
                action_body(c).child(Glyph::More.draw(18., c.second)),
                Show(Dialog::Session(target(s))),
                cx,
            ));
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
        let mut push_check = |symbol: Glyph, color: u32, text: &str| {
            let index = checks.len();
            // Center the glyph inside the first text line's box so single-line
            // and wrapped readiness labels align identically on line 1.
            checks.push(
                row()
                    .gap(px(8.))
                    .items_start()
                    .flex_1()
                    .child(
                        row().h(line_height(13.)).flex_shrink_0().child(
                            div()
                                .id(format!("readiness-icon-{index}"))
                                .test_support()
                                .size(px(15.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(symbol.draw(15., color)),
                        ),
                    )
                    .child(
                        label(text, 13., c.second)
                            .id(format!("readiness-label-{index}"))
                            .test_support()
                            .min_w_0()
                            .flex_1(),
                    ),
            );
        };
        for entry in &item.readiness {
            let (symbol, color) = match entry.state {
                ReadinessState::Pass => (Glyph::Approved, c.good),
                ReadinessState::Pending => (Glyph::Clock, c.sub),
                ReadinessState::Fail => (Glyph::Clear, c.bad),
            };
            push_check(symbol, color, &entry.label);
        }
        if let Some(desc) = item.pending_reviews.details_label() {
            let names = item.pending_reviews.display_names();
            let pending = if names.is_empty() {
                desc
            } else {
                format!("{desc}  {}", names.join(", "))
            };
            push_check(Glyph::Clock, c.sub, &pending);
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
            checklist = checklist.child(label("Loading PR details…", 13., c.sub));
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
                    .child(history(&event.kind, c))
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
                .h(ACTION_HEIGHT)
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
            pills = pills.child(
                self.control(
                    format!("session-{}", i.key.slug()),
                    body,
                    Select(i.key.clone()),
                    cx,
                )
                .role(Role::Button)
                .aria_label(format!("{provider} #{} · {status}", i.key.number())),
            );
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
            row()
                .flex_1()
                .min_h_0()
                .when(!self.expanded, |e| {
                    e.child(self.sidebar(compact, cx)).child(self.board(cx))
                })
                .child(
                    col()
                        .flex_1()
                        .h_full()
                        .when(!self.expanded, |e| e.child(self.detail(compact, cx)))
                        .child(self.terminal(w, cx)),
                )
        };
        let modal_blocks_toolbar = self.dialog.is_some() && self.dialog != Some(Dialog::Notices);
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
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if let Some((start, height)) = this.resize_start
                    && e.pressed_button == Some(MouseButton::Left)
                {
                    this.height = Some(height + start - e.position.y);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.resize_start.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.resize_start.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .child(self.header(compact, w, cx))
                    .when(modal_blocks_toolbar, |e| {
                        e.child(
                            div()
                                .id("toolbar-modal-scrim")
                                .test_support()
                                .absolute()
                                .inset_0()
                                .occlude()
                                .bg(rgba(0x090b1970)),
                        )
                    }),
            )
            .child(self.critical_notices(cx))
            .child(
                col()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(body)
                    .child(self.sessions(cx))
                    .child(self.toast_overlay(w, cx))
                    .when_some(self.dialog.as_ref(), |e, d| e.child(self.modal(d, w, cx))),
            )
    }
}

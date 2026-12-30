use super::*;
use Intent::*;
use riposte_core::{
    agent::SessionSignal,
    pull::{
        BriefHistoryEntry, PrEventKind, ReadinessState, ReviewTarget, ReviewVerdict,
        summarize_brief_history,
    },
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum HistoryTier {
    Milestone,
    Normal,
    Quiet,
}

fn history_verb_with_actor(actor: &str, with_actor: &str, standalone: &str) -> String {
    if actor.is_empty() {
        standalone.to_owned()
    } else {
        with_actor.to_owned()
    }
}

fn history(
    event: &PrEventKind,
    count: usize,
    viewer_login: Option<&str>,
    c: Palette,
) -> (Div, String) {
    use PrEventKind::*;
    let is_viewer =
        |login: &str| viewer_login.is_some_and(|v| !v.is_empty() && v.eq_ignore_ascii_case(login));

    let (icon, badge_bg, icon_color, actor, verb, target_actor, text_color, tier, is_bot) =
        match event {
            CommitPushed { author, .. } => {
                let actor = clean(author);
                let verb = if count > 1 {
                    if actor.is_empty() {
                        format!("Pushed {count} commits")
                    } else {
                        format!("pushed {count} commits")
                    }
                } else {
                    history_verb_with_actor(&actor, "pushed", "Pushed")
                };
                (
                    Glyph::Commit,
                    c.side,
                    c.sub,
                    actor,
                    verb,
                    String::new(),
                    c.sub,
                    HistoryTier::Normal,
                    false,
                )
            }
            ReviewSubmitted {
                author,
                verdict,
                is_bot,
                points_raised,
            } => {
                let actor = clean(author);
                let review_verb = |points: u32, actor: &str| -> String {
                    let prefix = if actor.is_empty() {
                        "Left a review"
                    } else {
                        "left a review"
                    };
                    if points > 1 {
                        format!("{prefix} ({points} points)")
                    } else if points == 1 {
                        format!("{prefix} (1 point)")
                    } else {
                        prefix.to_owned()
                    }
                };
                if *is_bot {
                    let verb = match verdict {
                        ReviewVerdict::Approved => {
                            history_verb_with_actor(&actor, "approved", "Approved")
                        }
                        ReviewVerdict::ChangesRequested => history_verb_with_actor(
                            &actor,
                            "requested changes",
                            "Requested changes",
                        ),
                        ReviewVerdict::Commented => review_verb(*points_raised, &actor),
                        ReviewVerdict::Dismissed => history_verb_with_actor(
                            &actor,
                            "had a review dismissed",
                            "Review dismissed",
                        ),
                    };
                    (
                        match verdict {
                            ReviewVerdict::Approved => Glyph::Approved,
                            ReviewVerdict::ChangesRequested => Glyph::ChangesRequested,
                            ReviewVerdict::Dismissed => Glyph::Dismissed,
                            ReviewVerdict::Commented => Glyph::Review,
                        },
                        c.side,
                        c.sub,
                        actor,
                        verb,
                        String::new(),
                        c.sub,
                        HistoryTier::Quiet,
                        true,
                    )
                } else {
                    match verdict {
                        ReviewVerdict::Approved => {
                            let verb = history_verb_with_actor(&actor, "approved", "Approved");
                            (
                                Glyph::Approved,
                                c.tint,
                                c.good,
                                actor,
                                verb,
                                String::new(),
                                c.good,
                                HistoryTier::Milestone,
                                false,
                            )
                        }
                        ReviewVerdict::ChangesRequested => {
                            let verb = history_verb_with_actor(
                                &actor,
                                "requested changes",
                                "Requested changes",
                            );
                            (
                                Glyph::ChangesRequested,
                                c.gold,
                                c.need,
                                actor,
                                verb,
                                String::new(),
                                c.need,
                                HistoryTier::Milestone,
                                false,
                            )
                        }
                        ReviewVerdict::Commented => {
                            let verb = review_verb(*points_raised, &actor);
                            (
                                Glyph::Review,
                                c.tint,
                                c.accent,
                                actor,
                                verb,
                                String::new(),
                                c.ink,
                                HistoryTier::Milestone,
                                false,
                            )
                        }
                        ReviewVerdict::Dismissed => {
                            let verb = history_verb_with_actor(
                                &actor,
                                "had a review dismissed",
                                "Review dismissed",
                            );
                            (
                                Glyph::Dismissed,
                                c.side,
                                c.sub,
                                actor,
                                verb,
                                String::new(),
                                c.sub,
                                HistoryTier::Quiet,
                                false,
                            )
                        }
                    }
                }
            }
            ReviewDismissed { reviewer, .. } => (
                Glyph::Dismissed,
                c.side,
                c.sub,
                reviewer
                    .as_deref()
                    .map(clean)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Reviewer".to_owned()),
                "had a review dismissed".to_owned(),
                String::new(),
                c.sub,
                HistoryTier::Quiet,
                false,
            ),
            CommentAdded { author, is_bot } => {
                let actor = clean(author);
                let verb = history_verb_with_actor(&actor, "commented", "Commented");
                (
                    Glyph::Comment,
                    if *is_bot { c.side } else { c.hover },
                    if *is_bot { c.sub } else { c.second },
                    actor,
                    verb,
                    String::new(),
                    if *is_bot { c.sub } else { c.second },
                    if *is_bot {
                        HistoryTier::Quiet
                    } else {
                        HistoryTier::Normal
                    },
                    *is_bot,
                )
            }
            ReviewRequested { target } => {
                let target_label = match target {
                    ReviewTarget::User { login } => {
                        let cleaned = clean(login);
                        if cleaned.is_empty() {
                            String::new()
                        } else if is_viewer(&cleaned) {
                            "you".to_owned()
                        } else {
                            cleaned
                        }
                    }
                    ReviewTarget::Team { team_slug } => {
                        let cleaned = clean(team_slug);
                        if cleaned.is_empty() {
                            String::new()
                        } else {
                            format!("@{cleaned}")
                        }
                    }
                };
                let verb = if target_label.is_empty() {
                    "Review requested".to_owned()
                } else {
                    "Review requested from".to_owned()
                };
                (
                    Glyph::ReviewRequested,
                    c.tint,
                    c.accent,
                    String::new(),
                    verb,
                    target_label,
                    c.second,
                    HistoryTier::Milestone,
                    false,
                )
            }
            ThreadResolved { .. } => {
                let verb = if count > 1 {
                    format!("{count} review points resolved")
                } else {
                    "Review point resolved".to_owned()
                };
                (
                    Glyph::Resolved,
                    c.hover,
                    c.good,
                    String::new(),
                    verb,
                    String::new(),
                    c.good,
                    HistoryTier::Normal,
                    false,
                )
            }
            MarkedReadyForReview => (
                Glyph::Ready,
                c.tint,
                c.accent,
                String::new(),
                "Ready for review".to_owned(),
                String::new(),
                c.accent,
                HistoryTier::Milestone,
                false,
            ),
            ConvertedToDraft => (
                Glyph::File,
                c.side,
                c.sub,
                String::new(),
                "Moved back to draft".to_owned(),
                String::new(),
                c.sub,
                HistoryTier::Quiet,
                false,
            ),
            Merged { by } => {
                let actor = by.as_deref().map(clean).unwrap_or_default();
                let verb = if actor.is_empty() {
                    "Merged".to_owned()
                } else {
                    "merged".to_owned()
                };
                (
                    Glyph::Merge,
                    c.tint,
                    c.good,
                    actor,
                    verb,
                    String::new(),
                    c.good,
                    HistoryTier::Milestone,
                    false,
                )
            }
            Closed => (
                Glyph::Clear,
                c.hover,
                c.bad,
                String::new(),
                "Closed".to_owned(),
                String::new(),
                c.bad,
                HistoryTier::Milestone,
                false,
            ),
            Reopened => (
                Glyph::Branch,
                c.hover,
                c.accent,
                String::new(),
                "Reopened".to_owned(),
                String::new(),
                c.accent,
                HistoryTier::Normal,
                false,
            ),
        };

    let short_sha = match event {
        CommitPushed { sha, .. } => {
            let cleaned = clean(sha);
            let short: String = cleaned.chars().take(7).collect();
            (!short.is_empty()).then_some(short)
        }
        _ => None,
    };

    let mut summary_parts = Vec::new();
    if !actor.is_empty() {
        summary_parts.push(actor.clone());
    }
    if is_bot {
        summary_parts.push("bot".to_owned());
    }
    summary_parts.push(verb.clone());
    if !target_actor.is_empty() {
        summary_parts.push(target_actor.clone());
    }
    if let Some(sha) = &short_sha {
        summary_parts.push(sha.clone());
    }
    let summary = summary_parts.join(" ");

    let verb_el = if tier == HistoryTier::Milestone && target_actor.is_empty() {
        bold(verb, 13., text_color)
    } else {
        label(verb, 13., text_color)
    };

    let element = row()
        .flex_1()
        .gap(px(7.))
        .child(
            row()
                .size(px(23.))
                .rounded_full()
                .flex_shrink_0()
                .justify_center()
                .bg(rgb(badge_bg))
                .child(icon.draw(14.5, icon_color)),
        )
        .when(!actor.is_empty(), |e| {
            let actor_el = match tier {
                HistoryTier::Milestone => bold(&actor, 13., c.ink),
                HistoryTier::Normal => bold(&actor, 13., c.second),
                HistoryTier::Quiet => label(&actor, 13., c.sub),
            };
            e.child(actor_el.truncate().max_w(px(162.)))
        })
        .when(is_bot, |e| e.child(chip("bot", c.sub, c.side)))
        .child(verb_el)
        .when(!target_actor.is_empty(), |e| {
            e.child(bold(&target_actor, 13., c.ink).truncate().max_w(px(162.)))
        })
        .when_some(short_sha, |e, sha| {
            e.child(
                mono(sha, 11.5, c.accent)
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .px(px(6.))
                    .py(px(1.))
                    .bg(rgb(c.soft))
                    .rounded(px(5.)),
            )
        });
    (element, summary)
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
        let refreshing = self.is_refreshing();
        let (sync, sync_icon_color, sync_text_color) = if r.signed_out {
            ("Signed out", c.bad, c.bad)
        } else if r.offline_since.is_some() {
            ("Offline", c.need, c.need)
        } else if refreshing {
            ("Refreshing", c.accent, c.ink)
        } else if r.rate_limited {
            ("Rate limited", c.need, c.need)
        } else if s.is_demo {
            ("Demo", c.second, c.second)
        } else if r.last_complete_refresh_at.is_some() {
            ("Up to date", c.second, c.second)
        } else {
            ("Refresh", c.second, c.second)
        };
        let mut refresh_icon = Glyph::Refresh.draw(15., sync_icon_color);
        if let Some(angle) = self.refresh_icon_angle(cx) {
            refresh_icon = refresh_icon.rotate(angle);
        }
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
            .child(
                self.control(
                    "Riposte",
                    row()
                        .h(ACTION_HEIGHT)
                        .px(px(6.))
                        .ml(px(-6.))
                        .mr(px(if compact { 10. } else { 32. }))
                        .gap(px(7.))
                        .rounded(px(7.))
                        .hover(|e| e.bg(rgb(c.hover)))
                        .child(logo)
                        .child(bold("Riposte", 17., c.ink)),
                    ToolbarBack,
                    cx,
                ),
            )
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
                    action_body(c)
                        .gap(px(6.))
                        .child(refresh_icon)
                        .child(bold(sync, 13., sync_text_color).whitespace_nowrap()),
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
            if self.is_initial_loading() {
                return col()
                    .flex_1()
                    .justify_center()
                    .items_center()
                    .px(px(28.))
                    .child(
                        col()
                            .id("inbox-loading-state")
                            .test_support()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                Spinner::new("inbox-loading-spinner")
                                    .size(px(26.))
                                    .text_color(rgb(c.accent))
                                    .accessibility_label("Loading pull requests"),
                            )
                            .child(bold("Loading your pull requests…", 18., c.ink))
                            .child(label(
                                "Fetching open reviews, checks, and history from GitHub.",
                                14.,
                                c.sub,
                            )),
                    );
            }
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
            let refreshing = self.shows_refresh_spinner();
            let title = if folded.is_some() {
                "Queue collapsed"
            } else if !empty && self.query.is_empty() {
                "This queue is empty"
            } else if !empty {
                "No matching pull requests"
            } else if self.snapshot.refresh.signed_out && !self.snapshot.refresh.has_cache {
                "Signed out of GitHub"
            } else if self.snapshot.refresh.offline_since.is_some()
                && !self.snapshot.refresh.has_cache
            {
                "Offline"
            } else if refreshing {
                "Loading pull requests…"
            } else if !self.snapshot.refresh.has_cache {
                "Refresh to load pull requests"
            } else {
                "No open pull requests"
            };
            let subtitle = if empty && !refreshing {
                if self.snapshot.refresh.has_cache {
                    Some("You can check which repositories are listed in Settings.")
                } else if self.snapshot.refresh.signed_out {
                    Some("Run gh auth login, then refresh.")
                } else if self.snapshot.refresh.offline_since.is_some() {
                    Some("Reconnect and refresh to load pull requests.")
                } else {
                    None
                }
            } else {
                None
            };
            return col().flex_1().justify_center().items_center().child(
                col()
                    .id("inbox-empty-state")
                    .test_support()
                    .items_center()
                    .gap(px(12.))
                    .when(empty && refreshing, |e| {
                        e.child(
                            Spinner::new("inbox-empty-refresh-spinner")
                                .size(px(22.))
                                .text_color(rgb(c.accent))
                                .accessibility_label("Loading pull requests"),
                        )
                    })
                    .child(bold(title, 18., c.sub))
                    .when_some(subtitle, |e, text| e.child(label(text, 14., c.sub)))
                    .when(empty && !refreshing, |e| {
                        e.child(
                            row()
                                .gap(px(10.))
                                .child(self.button(
                                    "Refresh",
                                    Send(UserAction::Refresh { force_pr: None }),
                                    cx,
                                ))
                                .when(self.snapshot.refresh.has_cache, |e| {
                                    e.child(self.button(
                                        "Open Settings",
                                        Show(Dialog::Settings),
                                        cx,
                                    ))
                                }),
                        )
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
                    }),
            );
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
                row().flex_1().min_w_0().child(
                    self.control(
                        "Open in browser",
                        row()
                            .h(ACTION_HEIGHT)
                            .max_w_full()
                            .px(px(6.))
                            .ml(px(-6.))
                            .gap(px(5.))
                            .rounded(px(7.))
                            .hover(|e| e.bg(rgb(c.hover)).underline())
                            .child(mono(d.pr_key.slug(), 12.5, c.accent).truncate())
                            .child(Glyph::External.draw(14., c.accent)),
                        Send(UserAction::OpenBrowser {
                            pr_key: d.pr_key.clone(),
                        }),
                        cx,
                    ),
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
            checklist = checklist.child(
                row()
                    .gap(px(8.))
                    .child(
                        Spinner::new(SharedString::from(format!(
                            "pr-details-spinner-{}",
                            item.key.slug()
                        )))
                        .size(px(13.))
                        .text_color(rgb(c.accent))
                        .accessibility_label("Loading PR details"),
                    )
                    .child(label("Loading PR details…", 13., c.sub)),
            );
        }
        details = details.child(checklist).child(line(c));
        let brief_cap = if compact { 3 } else { 5 };
        let brief_tz = jiff::tz::TimeZone::system();
        let brief_entries = summarize_brief_history(&d.history, brief_cap, &brief_tz);
        let has_more_history =
            brief_entries.len() < d.history.len() || brief_entries.iter().any(|e| e.count > 1);
        let mut timeline = col().gap(px(7.)).child(
            row()
                .gap(px(8.))
                .child(bold("History", 15., c.ink))
                .child(label(d.history.len().to_string(), 12., c.sub))
                .child(space())
                .when(has_more_history, |e| {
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
        let viewer_login = self.snapshot.refresh.viewer_login.as_deref();
        let entries: Vec<BriefHistoryEntry> = if self.all_history {
            let mut raw = d.history.clone();
            raw.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.id.cmp(&a.id)));
            raw.into_iter()
                .map(|event| BriefHistoryEntry { event, count: 1 })
                .collect()
        } else {
            brief_entries
        };
        for (idx, entry) in entries.iter().enumerate() {
            let age =
                (self.snapshot.captured_at.as_second() - entry.event.at.as_second()).max(0) as u64;
            let (body, summary) = history(&entry.event.kind, entry.count, viewer_login, c);
            timeline = timeline.child(
                row()
                    .id(format!("history-row-{idx}"))
                    .aria_label(summary)
                    .test_support()
                    .gap(px(10.))
                    .child(body)
                    .child(
                        mono(format_compact_age(age), 11.5, c.sub)
                            .flex_shrink_0()
                            .whitespace_nowrap(),
                    ),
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

use super::*;
use Intent::*;
use riposte_core::{
    agent::SessionSignal,
    pull::{
        BriefHistoryEntry, PrEventKind, ReadinessState, ReviewTarget, ReviewVerdict,
        normalize_display_history, summarize_brief_history,
    },
    week::format_compact_age,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LiveBadgeState {
    Idle,
    Working,
    Watching,
    NeedsYou,
}

pub(super) fn live_badge_state(session: Option<&SessionSnapshot>, ended: bool) -> LiveBadgeState {
    if ended {
        return LiveBadgeState::Idle;
    }
    let Some(s) = session.filter(|s| !s.session.stopped) else {
        return LiveBadgeState::Idle;
    };
    match s.signal {
        SessionSignal::Active { .. } | SessionSignal::Unconfirmed { .. } => LiveBadgeState::Working,
        SessionSignal::Watching { .. } => LiveBadgeState::Watching,
        SessionSignal::Question { .. }
        | SessionSignal::Hold { .. }
        | SessionSignal::PermissionRequired { .. }
        | SessionSignal::SignInRequired { .. } => LiveBadgeState::NeedsYou,
        SessionSignal::Stopped { .. } => LiveBadgeState::Idle,
    }
}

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

fn dismissed_verb(actor: &str, count: usize) -> String {
    if count > 1 {
        if actor.is_empty() {
            format!("{count} reviews dismissed")
        } else {
            format!("had {count} reviews dismissed")
        }
    } else {
        history_verb_with_actor(actor, "had a review dismissed", "Review dismissed")
    }
}

fn format_review_target(target: &ReviewTarget, viewer_login: Option<&str>) -> String {
    let is_viewer =
        |login: &str| viewer_login.is_some_and(|v| !v.is_empty() && v.eq_ignore_ascii_case(login));
    match target {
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
    }
}

fn format_review_targets(
    primary: &ReviewTarget,
    grouped: &[ReviewTarget],
    viewer_login: Option<&str>,
) -> String {
    let slice = if grouped.is_empty() {
        std::slice::from_ref(primary)
    } else {
        grouped
    };
    let mut labels = Vec::new();
    for target in slice {
        let formatted = format_review_target(target, viewer_login);
        if !formatted.is_empty()
            && !labels
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(&formatted))
        {
            labels.push(formatted);
        }
    }
    match labels.as_slice() {
        [] => String::new(),
        [only] => only.clone(),
        [first, second] => format!("{first}, {second}"),
        [first, second, rest @ ..] => format!("{first}, {second} +{}", rest.len()),
    }
}

impl Inbox {
    fn history_row_body(
        &self,
        idx: usize,
        pr_key: &PrKey,
        entry: &BriefHistoryEntry,
        viewer_login: Option<&str>,
        cx: &Context<Self>,
    ) -> (Div, String) {
        use PrEventKind::*;
        let c = self.colors;
        let dark = c.is_dark();
        let good_badge = if dark { 0x1b362e } else { 0xe2f6ee };
        let bad_badge = if dark { 0x3b2125 } else { 0xfdebed };
        let event = &entry.event.kind;
        let count = entry.count;

        let (
            icon,
            badge_bg,
            icon_size,
            icon_color,
            actor,
            verb,
            target_actor,
            text_color,
            tier,
            is_bot,
        ) = match event {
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
                    None,
                    14.,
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
                        ReviewVerdict::Dismissed => dismissed_verb(&actor, count),
                    };
                    (
                        match verdict {
                            ReviewVerdict::Approved => Glyph::Resolved,
                            ReviewVerdict::ChangesRequested => Glyph::Alert,
                            ReviewVerdict::Dismissed => Glyph::Dismissed,
                            ReviewVerdict::Commented => Glyph::Review,
                        },
                        None,
                        13.5,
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
                                Glyph::Resolved,
                                Some(good_badge),
                                12.,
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
                                Glyph::Alert,
                                Some(c.gold),
                                12.,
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
                                None,
                                14.,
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
                            let verb = dismissed_verb(&actor, count);
                            (
                                Glyph::Dismissed,
                                None,
                                13.5,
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
            ReviewDismissed { reviewer, .. } => {
                let actor = reviewer
                    .as_deref()
                    .map(clean)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Reviewer".to_owned());
                let verb = dismissed_verb(&actor, count);
                (
                    Glyph::Dismissed,
                    None,
                    13.5,
                    c.sub,
                    actor,
                    verb,
                    String::new(),
                    c.sub,
                    HistoryTier::Quiet,
                    false,
                )
            }
            CommentAdded { author, is_bot } => {
                let actor = clean(author);
                let verb = history_verb_with_actor(&actor, "commented", "Commented");
                (
                    Glyph::Comment,
                    None,
                    14.,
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
                let target_label =
                    format_review_targets(target, &entry.grouped_targets, viewer_login);
                let verb = if target_label.is_empty() {
                    "Review requested".to_owned()
                } else {
                    "Review requested from".to_owned()
                };
                (
                    Glyph::ReviewRequested,
                    None,
                    14.,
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
                    None,
                    14.,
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
                None,
                14.,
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
                None,
                13.5,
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
                    Some(good_badge),
                    12.,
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
                Glyph::Close,
                Some(bad_badge),
                11.5,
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
                None,
                14.,
                c.accent,
                String::new(),
                "Reopened".to_owned(),
                String::new(),
                c.accent,
                HistoryTier::Normal,
                false,
            ),
        };

        let commit_sha = match event {
            CommitPushed { sha, .. } => {
                let cleaned = clean(sha);
                let short: String = cleaned.chars().take(7).collect();
                (!short.is_empty()).then_some((cleaned, short))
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
        if let Some((_, short)) = &commit_sha {
            summary_parts.push(short.clone());
        }
        let summary = summary_parts.join(" ");

        let verb_el = if tier == HistoryTier::Milestone && target_actor.is_empty() {
            bold(verb, 13., text_color)
        } else {
            label(verb, 13., text_color)
        };

        let icon_slot = row()
            .size(px(22.))
            .rounded_full()
            .flex_shrink_0()
            .justify_center()
            .when_some(badge_bg, |e, bg| e.bg(rgb(bg)))
            .child(icon.draw(icon_size, icon_color));

        let mut text_row = row()
            .flex_1()
            .gap(px(4.5))
            .when(!actor.is_empty(), |e| {
                let actor_el = match tier {
                    HistoryTier::Milestone => bold(&actor, 13., c.ink),
                    HistoryTier::Normal => bold(&actor, 13., c.second),
                    HistoryTier::Quiet => label(&actor, 13., c.sub),
                };
                e.child(actor_el.truncate().max_w(px(162.)))
            })
            .when(is_bot, |e| e.child(chip("bot", c.sub, c.side).mx(px(1.5))))
            .child(verb_el)
            .when(!target_actor.is_empty(), |e| {
                e.child(bold(&target_actor, 13., c.ink).truncate().max_w(px(260.)))
            });

        if let Some((full_sha, short)) = commit_sha {
            let chip_body = mono(short, 11.5, c.accent)
                .flex_shrink_0()
                .whitespace_nowrap()
                .ml(px(2.))
                .px(px(6.))
                .py(px(1.))
                .bg(rgb(c.soft))
                .rounded(px(5.));
            if pr_key.github_commit_url(&full_sha).is_some() {
                text_row = text_row.child(self.control(
                    format!("history-commit-{idx}"),
                    chip_body.hover(|e| e.underline()),
                    Send(UserAction::OpenCommit {
                        pr_key: pr_key.clone(),
                        sha: full_sha,
                    }),
                    cx,
                ));
            } else {
                text_row = text_row.child(chip_body);
            }
        }

        let element = row().flex_1().gap(px(9.)).child(icon_slot).child(text_row);
        (element, summary)
    }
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
        let manual_refreshing = self.shows_manual_refresh_spinner();
        let bg_refreshing = self.is_background_refreshing();
        let (sync_icon_color, status_dot_color) = if manual_refreshing {
            (c.accent, None)
        } else if r.signed_out {
            (c.bad, Some(c.bad))
        } else if r.offline_since.is_some() || r.rate_limited {
            (c.need, Some(c.need))
        } else {
            (c.second, None)
        };
        let mut refresh_icon = Glyph::Refresh.draw(17., sync_icon_color);
        if let Some(angle) = self.refresh_icon_angle(cx) {
            refresh_icon = refresh_icon.rotate(angle);
        }
        let refresh_corner_dot: Option<AnyElement> = if let Some(dot_color) = status_dot_color {
            Some(
                div()
                    .id("refresh-status-dot")
                    .test_support()
                    .absolute()
                    .top(px(2.))
                    .right(px(2.))
                    .size(px(8.))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(c.chrome))
                    .bg(rgb(dot_color))
                    .into_any_element(),
            )
        } else if bg_refreshing {
            let dot = div()
                .id("refresh-sync-dot")
                .test_support()
                .size(px(5.))
                .rounded_full()
                .bg(rgb(c.accent));
            let animated: AnyElement = if gpui_cn::Theme::holds_still(cx) {
                dot.into_any_element()
            } else {
                dot.with_animation(
                    "refresh-sync-dot-pulse",
                    Animation::new(std::time::Duration::from_millis(1600))
                        .repeat()
                        .with_easing(gpui_kit::bounce(gpui_kit::ease_in_out)),
                    |e, delta| e.opacity(0.35 + 0.65 * delta),
                )
                .into_any_element()
            };
            Some(
                div()
                    .absolute()
                    .top(px(3.5))
                    .right(px(3.5))
                    .child(animated)
                    .into_any_element(),
            )
        } else {
            None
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
                    .child(icon.draw(17., c.second)),
                action,
                cx,
            )
            .role(Role::Button)
            .aria_label(id)
        };
        let refresh_button = self
            .control(
                "Refresh",
                row()
                    .relative()
                    .size(ACTION_HEIGHT)
                    .rounded(px(7.))
                    .justify_center()
                    .hover(|e| e.bg(rgb(c.hover)))
                    .child(refresh_icon)
                    .when_some(refresh_corner_dot, |e, dot| e.child(dot)),
                Send(UserAction::Refresh { force_pr: None }),
                cx,
            )
            .role(Role::Button)
            .aria_label(self.refresh_aria_label(cx));
        let unread = self.notifications.unread_count();
        let has_critical = self.has_critical_system_alert();
        let bell_open = self.dialog == Some(Dialog::Notices);
        let badge_text = if unread > 9 {
            "9+".to_owned()
        } else {
            unread.to_string()
        };
        let bell_aria = if unread > 0 {
            format!("Notifications ({unread} unread)")
        } else if has_critical {
            "Notifications (alert)".to_owned()
        } else {
            "Notifications".to_owned()
        };
        let bell_button = self
            .control(
                "Notifications",
                row()
                    .relative()
                    .h(ACTION_HEIGHT)
                    .min_w(ACTION_HEIGHT)
                    .when(unread > 0, |e| e.px(px(8.)).gap(px(5.)))
                    .rounded(px(7.))
                    .justify_center()
                    .when(bell_open, |e| e.bg(rgb(c.tint)))
                    .hover(|e| e.bg(rgb(c.hover)))
                    .child(Glyph::Bell.draw(
                        17.,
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
                                .absolute()
                                .top(px(2.))
                                .right(px(2.))
                                .size(px(8.))
                                .rounded_full()
                                .border_1()
                                .border_color(rgb(c.chrome))
                                .bg(rgb(c.need)),
                        )
                    }),
                if bell_open {
                    Cancel
                } else {
                    Show(Dialog::Notices)
                },
                cx,
            )
            .role(Role::Button)
            .aria_label(bell_aria);
        let track_bg = if dark { c.side } else { c.hover };
        let active_seg_bg = if dark { c.button } else { c.paper };
        let inactive_seg_hover = if dark { c.hover } else { c.button_hover };
        let seg_item = |id: &'static str, icon: Glyph, active: bool, target_week: bool| {
            let fg = if active { c.ink } else { c.sub };
            let text_el = if active {
                bold(id, 12.5, fg).whitespace_nowrap()
            } else {
                label(id, 12.5, fg).whitespace_nowrap()
            };
            self.control(
                id,
                row()
                    .h_full()
                    .px(px(10.))
                    .gap(px(5.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(if active && !dark { rgb(c.cut) } else { rgba(0) })
                    .when(active, |e| e.bg(rgb(active_seg_bg)))
                    .when(!active, |e| e.hover(|s| s.bg(rgb(inactive_seg_hover))))
                    .child(icon.draw(13.5, fg))
                    .child(text_el),
                SetWeek(target_week),
                cx,
            )
            .role(Role::Tab)
            .aria_label(id)
            .aria_selected(active)
        };
        let view_switcher = row()
            .id("view-switcher")
            .role(Role::TabList)
            .aria_label("View")
            .test_support()
            .h(ACTION_HEIGHT)
            .p(px(2.))
            .gap(px(2.))
            .flex_shrink_0()
            .rounded(px(7.))
            .bg(rgb(track_bg))
            .border_1()
            .border_color(rgb(c.cut))
            .child(seg_item("Inbox", Glyph::Inbox, !self.week, false))
            .child(seg_item("Week", Glyph::Chart, self.week, true));
        let cmd_shortcut = if cfg!(target_os = "macos") {
            "⌘K"
        } else {
            "Ctrl+K"
        };
        let commands_pill = self
            .control(
                "Commands",
                row()
                    .h(ACTION_HEIGHT)
                    .px(px(10.))
                    .gap(px(8.))
                    .flex_shrink_0()
                    .rounded(px(7.))
                    .bg(rgb(c.side))
                    .border_1()
                    .border_color(rgb(c.cut))
                    .hover(|e| e.bg(rgb(c.hover)))
                    .child(bold("Commands", 12.5, c.second).whitespace_nowrap())
                    .child(
                        mono(cmd_shortcut, 11., c.sub)
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(rgb(c.chrome))
                            .border_1()
                            .border_color(rgb(c.cut))
                            .whitespace_nowrap(),
                    ),
                Show(Dialog::Commands),
                cx,
            )
            .role(Role::Button)
            .aria_label("Commands");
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
                row()
                    .id("Riposte")
                    .role(Role::Button)
                    .aria_label("Riposte")
                    .test_support()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .h(ACTION_HEIGHT)
                    .mr(px(if compact { 8. } else { 18. }))
                    .gap(px(7.))
                    .on_click(cx.listener(|this, _, w, cx| {
                        cx.stop_propagation();
                        this.act(ToolbarBack, w, cx);
                    }))
                    .child(logo)
                    .child(bold("Riposte", 17., c.ink).whitespace_nowrap()),
            )
            .child(view_switcher)
            .when(!self.week, |e| {
                e.child(label("/", 13., c.sub).px(px(2.)).flex_shrink_0())
                    .child(
                        bold(self.team.as_deref().unwrap_or("All teams"), 13., c.second)
                            .min_w_0()
                            .truncate(),
                    )
            })
            .child(space())
            .child(commands_pill)
            .child(
                div()
                    .w(px(1.))
                    .h(px(18.))
                    .mx(px(4.))
                    .bg(rgb(c.cut))
                    .flex_shrink_0(),
            )
            .child(
                row()
                    .gap(px(3.))
                    .flex_shrink_0()
                    .child(refresh_button)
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
                    .child(tool("Settings", Glyph::Gear, Show(Dialog::Settings))),
            )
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
                            .gap(px(5.))
                            .hover(|e| e.underline())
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
        let short_head_sha: String = clean(&pr.head_sha).chars().take(8).collect();
        let head_sha_el: AnyElement =
            if !short_head_sha.is_empty() && d.pr_key.github_commit_url(&pr.head_sha).is_some() {
                row()
                    .gap(px(7.))
                    .child(mono("·", 12., c.sub))
                    .child(
                        self.control(
                            "open-head-commit",
                            mono(short_head_sha, 12., c.sub)
                                .hover(|e| e.text_color(rgb(c.accent)).underline()),
                            Send(UserAction::OpenCommit {
                                pr_key: d.pr_key.clone(),
                                sha: pr.head_sha.clone(),
                            }),
                            cx,
                        ),
                    )
                    .into_any_element()
            } else {
                mono(format!("·  {short_head_sha}"), 12., c.sub).into_any_element()
            };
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
                            .child(head_sha_el),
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
        let display_history = normalize_display_history(&d.history);
        let brief_cap = if compact { 3 } else { 5 };
        let brief_tz = jiff::tz::TimeZone::system();
        let brief_entries = summarize_brief_history(&display_history, brief_cap, &brief_tz);
        let has_more_history = brief_entries.len() < display_history.len()
            || brief_entries.iter().any(|e| e.count > 1);
        let mut timeline = col().gap(px(7.)).child(
            row()
                .gap(px(8.))
                .child(bold("History", 15., c.ink))
                .child(
                    label(display_history.len().to_string(), 12., c.sub)
                        .id("history-count")
                        .test_support(),
                )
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
            display_history
                .iter()
                .cloned()
                .map(|event| BriefHistoryEntry {
                    event,
                    count: 1,
                    grouped_targets: Vec::new(),
                })
                .collect()
        } else {
            brief_entries
        };
        let mut history_rows = col().gap(px(7.));
        for (idx, entry) in entries.iter().enumerate() {
            let age =
                (self.snapshot.captured_at.as_second() - entry.event.at.as_second()).max(0) as u64;
            let (body, summary) = self.history_row_body(idx, &d.pr_key, entry, viewer_login, cx);
            history_rows = history_rows.child(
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
        if !entries.is_empty() {
            if self.all_history {
                timeline = timeline.child(maybe_enter(
                    history_rows,
                    ("history-expand", self.history_expand_gen),
                    120,
                    0.,
                    cx,
                ));
            } else {
                timeline = timeline.child(history_rows);
            }
        } else {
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
            let badge_state = live_badge_state(session, ended);
            let (dot_color, text_color, breathing, muted) = match badge_state {
                LiveBadgeState::NeedsYou => (c.need, c.need, false, false),
                LiveBadgeState::Working => (c.accent, c.second, true, false),
                LiveBadgeState::Watching => (c.sub, c.sub, false, true),
                LiveBadgeState::Idle => (c.sub, c.sub, false, true),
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
                .child(live_dot(
                    SharedString::from(format!("session-dot-{}", i.key.slug())),
                    dot_color,
                    breathing,
                    muted,
                    cx,
                ))
                .child(label(status, 12., text_color));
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

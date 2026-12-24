use super::*;
use Intent::*;
use riposte_app::backend::{BackfillState, MetricSeriesSnapshot, ReportStatus, TrendDirection};
use riposte_core::week::{IsoWeek, format_compact_age};

fn counted(n: u32, noun: &str) -> String {
    let suffix = if n == 1 { "" } else { "s" };
    format!("{n} {noun}{suffix}")
}

fn metric(compact: bool, name: &str, series: &MetricSeriesSnapshot, c: Palette) -> Div {
    let max = series
        .samples
        .iter()
        .flatten()
        .copied()
        .max()
        .unwrap_or(1)
        .max(1) as f32;
    let mut bars = row().items_end().gap(px(5.)).w(px(132.)).h(px(38.));
    for (i, sample) in series.samples.iter().enumerate() {
        bars = bars.child(
            div()
                .flex_1()
                .rounded(px(2.))
                .bg(rgb(if sample.is_none() {
                    c.cut
                } else if i == 7 {
                    c.fill
                } else {
                    c.rim
                }))
                .h(px(sample.map_or(1., |v| 3. + v as f32 / max * 35.))),
        );
    }
    let mut values = row().gap(px(10.)).child(
        mono(series.latest_display.as_deref().unwrap_or("—"), 21., c.ink)
            .font_weight(FontWeight::SEMIBOLD),
    );
    if let Some(trend) = series.trend {
        let (word, color) = match trend {
            TrendDirection::Faster => ("Improved", c.good),
            TrendDirection::Slower => ("Slower", c.sub),
            TrendDirection::Steady => ("Steady", c.sub),
        };
        values = values.child(chip(word, color, c.side));
    }
    row()
        .justify_between()
        .gap(px(10.))
        .py(px(if compact { 5. } else { 12. }))
        .border_b_1()
        .border_color(rgb(c.cut))
        .child(
            col()
                .gap(px(4.))
                .child(label(name, 13., c.sub))
                .child(values),
        )
        .child(bars)
}

impl Inbox {
    fn report(&self, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let r = &self.snapshot.report;
        let state = match &r.status {
            ReportStatus::Absent => "No draft yet",
            ReportStatus::Writing => "Writing…",
            ReportStatus::Draft => "Draft saved",
            ReportStatus::NeedsReview => "Needs review",
            ReportStatus::FactsOnly => "Facts only",
            ReportStatus::Failed { reason } => reason,
        };
        let mut bar = row()
            .gap(px(12.))
            .bg(rgb(c.soft))
            .border_1()
            .border_color(rgb(c.rim))
            .p(px(15.))
            .rounded(px(10.))
            .child(
                col()
                    .flex_1()
                    .gap(px(4.))
                    .child(bold(
                        if r.reminder_due {
                            "Time to draft your weekly report."
                        } else {
                            "Weekly report"
                        },
                        15.,
                        c.ink,
                    ))
                    .child(label(
                        format!(
                            "{state}  ·  {}  ·  {}",
                            r.iso_week,
                            r.provider.display_name()
                        ),
                        13.,
                        c.second,
                    ))
                    .when_some(r.local_path.as_ref(), |e, p| {
                        e.child(mono(p.display().to_string(), 12., c.sub).truncate())
                    }),
            );
        for (binding, title) in [
            (Binding::OpenReport, "Open report"),
            (Binding::WriteReport, "Write report"),
        ] {
            if let Some(action) = self.week_action(binding) {
                bar = bar.child(self.primary(title, action, cx));
            }
        }
        bar
    }
    pub fn week_action(&self, action: Binding) -> Option<Intent> {
        let w = &self.snapshot.week;
        let r = &self.snapshot.report;
        let delta = match action {
            Binding::PreviousWeek if w.has_previous_week => -1,
            Binding::NextWeek if w.has_next_week => 1,
            Binding::OpenReport if r.can_open => {
                let path = r
                    .local_path
                    .clone()
                    .or_else(|| self.snapshot.is_demo.then(std::path::PathBuf::new))?;
                return Some(Send(UserAction::OpenReport {
                    iso_week: r.iso_week.clone(),
                    path,
                }));
            }
            Binding::WriteReport
                if matches!(r.status, ReportStatus::Absent | ReportStatus::Failed { .. }) =>
            {
                return Some(Send(UserAction::WriteReport {
                    iso_week: r.iso_week.clone(),
                }));
            }
            _ => return None,
        };
        let week = IsoWeek::parse(&w.iso_week).ok()?.shift(delta)?;
        Some(Send(UserAction::LoadWeek {
            iso_week: Some(week.to_string()),
        }))
    }
    pub fn week_view(&self, compact: bool, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let w = &self.snapshot.week;
        let mut header = row()
            .gap(px(12.))
            .child(bold("Week", 24., c.ink))
            .child(mono(&w.iso_week, 14., c.accent))
            .child(label(&w.date_range_label, 14., c.sub))
            .child(space());
        for (title, binding) in [
            ("← Older", Binding::PreviousWeek),
            ("Newer →", Binding::NextWeek),
        ] {
            if let Some(action) = self.week_action(binding) {
                header = header.child(self.button(title, action, cx));
            }
        }
        let mut left = col()
            .flex_1()
            .child(bold("Last eight weeks", 16., c.ink))
            .child(label(
                "Median times count working hours only. Merge time excludes drafts.",
                13.,
                c.sub,
            ));
        for (title, series) in [
            ("Merged", &w.merged_series),
            ("Time to merge", &w.ready_to_merged_series),
            ("First human review", &w.first_human_review_series),
            ("Rounds per PR", &w.rounds_series),
            ("Reviews given", &w.reviews_given_series),
            ("Review response", &w.review_response_series),
        ] {
            left = left.child(metric(compact, title, series, c));
        }
        let mut right = col()
            .flex_1()
            .gap(px(if compact { 6. } else { 11. }))
            .child(bold("Merged by team", 16., c.ink))
            .child(
                row().flex_wrap().gap(px(8.)).children(
                    w.team_merged_counts
                        .iter()
                        .map(|(team, n)| chip(format!("{team}    {n}"), c.accent, c.tint)),
                ),
            )
            .child(line(c))
            .child(bold("Agent participation", 16., c.ink))
            .child(label(
                format!(
                    "{} of {}  ·  {} of {}  ·  {}",
                    w.handled_rounds,
                    counted(w.total_rounds, "round"),
                    w.handled_prs,
                    counted(w.total_prs, "PR"),
                    counted(w.interventions, "question"),
                ),
                13.,
                c.sub,
            ));
        for p in AgentProvider::ALL {
            let (n, prs) = w
                .provider_shares
                .iter()
                .find(|r| r.provider == p)
                .map_or((0, 0), |s| (s.rounds, s.distinct_prs));
            let share = (n as f32 / w.handled_rounds.max(1) as f32).min(1.);
            right = right.child(
                row()
                    .gap(px(11.))
                    .child(label(p.display_name(), 13., c.ink).w(px(90.)))
                    .child(
                        div()
                            .h(px(7.))
                            .flex_1()
                            .rounded(px(4.))
                            .bg(rgb(c.hover))
                            .child(
                                div()
                                    .h_full()
                                    .rounded(px(4.))
                                    .bg(rgb(c.fill))
                                    .w(relative(share)),
                            ),
                    )
                    .child(mono(
                        format!("{} · {}", counted(n, "round"), counted(prs, "PR")),
                        12.,
                        c.sub,
                    )),
            );
        }
        right = right
            .child(line(c))
            .child(bold("Stuck pull requests", 16., c.ink));
        if w.stuck.is_empty() {
            right = right.child(label("Nothing stuck this week", 13., c.sub));
        }
        for item in &w.stuck {
            let body = col()
                .gap(px(3.))
                .rounded(px(6.))
                .p(px(5.))
                .child(
                    row()
                        .child(mono(item.pr_key.slug(), 12., c.accent))
                        .child(space())
                        .child(label(format_compact_age(item.idle_secs), 12., c.sub)),
                )
                .child(bold(&item.title, 14., c.second))
                .child(label(&item.waiting_summary, 13., c.sub));
            let action = if self
                .snapshot
                .board
                .items
                .iter()
                .any(|i| i.key == item.pr_key)
            {
                Select(item.pr_key.clone())
            } else {
                Send(UserAction::OpenBrowser {
                    pr_key: item.pr_key.clone(),
                })
            };
            right = right.child(self.control(
                format!("stuck-{}", item.pr_key.slug()),
                body,
                action,
                cx,
            ));
        }
        let body = col()
            .mx_auto()
            .max_w(px(1210.))
            .px(px(35.))
            .py(px(if compact { 9. } else { 20. }))
            .gap(px(if compact { 8. } else { 20. }))
            .child(header)
            .when(
                matches!(w.backfill_state, BackfillState::Loading { .. }),
                |e| e.child(label("Loading earlier weeks…", 13., c.sub)),
            )
            .when(w.backfill_state == BackfillState::DeferredLowQuota, |e| {
                e.child(label(
                    "Earlier weeks will load when GitHub’s rate limit resets.",
                    13.,
                    c.sub,
                ))
            })
            .child(row().gap(px(52.)).items_start().child(left).child(right));
        col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("week")
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.week_scroll)
                    .child(body),
            )
            .child(div().px(px(30.)).py(px(12.)).child(self.report(cx)))
    }
}

//! Responsive Week screen rendering (`120×36` wide, `80×28` medium, `42×24` and `38×16` phone)
//! matching `docs/design.md#week` and `docs/design.md#layout-geometry`.
//!
//! Consumes strictly `DashboardSnapshot` (`week` + `report`) and records half-open hit rectangles
//! (`HitLayer::Overlay`) without touching any I/O or backend internals.

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::Style;
use riposte_app::backend::{
    BackfillState, DashboardSnapshot, MetricSeriesSnapshot, ReportStatus, TrendDirection,
    WeekSnapshot,
};
use riposte_app::config::{KeyAction, Keymap};
use riposte_core::clean::clean_single_line;
use riposte_core::week::{IsoWeek, format_compact_age, render_sparkline};

use crate::dialogs::ModalRenderOutput;
use crate::interaction::ModalFrame;
use crate::theme::{EMOJI_RIPOSTE, EMOJI_STUCK, Theme, ThemeRole};
use crate::views::{
    BoardLayout, HitLayer, HitMap, HitTarget, LayoutBreakpoint, ModalScrollUpdate, OverlayContext,
    StyledRun, ViewContext, draw_box, draw_horizontal_border, format_primary_key, put_str_clipped,
    truncate_to_width, wrap_text_to_width,
};

// ---------------------------------------------------------------------------
// Public entrypoint invoked by `dialogs::render_top_modal`
// ---------------------------------------------------------------------------

/// Renders the Week screen inside `layout.frame` (strictly below any pinned `layout.notices`!).
pub(crate) fn render_week_view(
    buf: &mut Buffer,
    layout: BoardLayout,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    if layout.breakpoint == LayoutBreakpoint::Narrow {
        render_phone_week(buf, layout.frame, snapshot, ctx, overlay, modal, hit_map)
    } else {
        render_desktop_week(buf, layout, snapshot, ctx, overlay, modal, hit_map)
    }
}

// ---------------------------------------------------------------------------
// Shared formatting helpers
// ---------------------------------------------------------------------------

fn week_number_heading(iso_week: &str) -> String {
    IsoWeek::parse(iso_week).map_or_else(
        |_| format!("Week {}", clean_single_line(iso_week)),
        |parsed| format!("Week {}", parsed.week()),
    )
}

fn compact_date_range(wk: &WeekSnapshot, theme: &Theme) -> String {
    let raw = IsoWeek::parse(&wk.iso_week).map_or_else(
        |_| clean_single_line(&wk.date_range_label),
        |iw| iw.format_date_range(false),
    );
    theme.glyphs().sanitize_chrome_text(&raw)
}

fn wide_date_range(wk: &WeekSnapshot, theme: &Theme) -> String {
    let raw = if !wk.date_range_label.trim().is_empty() {
        clean_single_line(&wk.date_range_label)
    } else if let Ok(iw) = IsoWeek::parse(&wk.iso_week) {
        iw.format_date_range(true)
    } else {
        clean_single_line(&wk.iso_week)
    };
    theme.glyphs().sanitize_chrome_text(&raw)
}

fn report_status_label_and_role(status: &ReportStatus) -> (String, ThemeRole, bool) {
    match status {
        ReportStatus::Absent => ("Not written yet".to_owned(), ThemeRole::Quiet, false),
        ReportStatus::Writing => ("Writing locally".to_owned(), ThemeRole::Text, true),
        ReportStatus::Draft => ("Draft saved".to_owned(), ThemeRole::Good, false),
        ReportStatus::NeedsReview => ("Check marked claims".to_owned(), ThemeRole::Bad, true),
        ReportStatus::FactsOnly => (
            "Agent unavailable. Facts saved.".to_owned(),
            ThemeRole::Quiet,
            false,
        ),
        ReportStatus::Failed { reason } => (
            format!("Failed: {}", clean_single_line(reason)),
            ThemeRole::Bad,
            true,
        ),
    }
}

const fn trend_role(trend: TrendDirection) -> ThemeRole {
    match trend {
        // `docs/design.md#week`: "Only improvements get Good."
        TrendDirection::Faster => ThemeRole::Good,
        TrendDirection::Steady => ThemeRole::Quiet,
        TrendDirection::Slower => ThemeRole::Bad,
    }
}

fn percent_rounded(part: u32, total: u32) -> u32 {
    if total == 0 {
        return 0;
    }
    let num = u64::from(part) * 100 + u64::from(total) / 2;
    u32::try_from(num / u64::from(total)).unwrap_or(100)
}

fn week_is_empty(wk: &WeekSnapshot) -> bool {
    wk.merged_series.samples.iter().all(Option::is_none)
        && wk.reviews_given_series.samples.iter().all(Option::is_none)
        && wk.stuck.is_empty()
}

fn format_called_you_in_phone(count: u32) -> String {
    match count {
        0 => "Called you in 0 times".to_owned(),
        1 => "Called you in once".to_owned(),
        2 => "Called you in twice".to_owned(),
        n => format!("Called you in {n} times"),
    }
}

fn saved_filename(path: Option<&std::path::Path>) -> Option<String> {
    path.and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .map(clean_single_line)
        .filter(|s| !s.is_empty())
}

fn clear_rect(buf: &mut Buffer, rect: Rect) {
    let style = Style::default();
    for y in rect.y..rect.bottom().min(buf.area.bottom()) {
        for x in rect.x..rect.right().min(buf.area.right()) {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.reset();
                cell.set_symbol(" ").set_style(style);
            }
        }
    }
}

fn draw_styled_runs(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    max_x: u16,
    runs: &[StyledRun],
    theme: &Theme,
) {
    let mut cx = x;
    for run in runs {
        if cx >= max_x {
            break;
        }
        cx = put_str_clipped(buf, cx, y, max_x, &run.text, run.style, theme);
    }
}

fn percent_floor(percent: u16, total: u16) -> u16 {
    let val = (u32::from(percent) * u32::from(total)) / 100;
    u16::try_from(val).unwrap_or(total)
}

// ---------------------------------------------------------------------------
// Desktop Week renderer (`W >= 70`: Wide `>= 110` two-column, Medium `70..=109` stacked)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct MetricLine {
    runs: Vec<StyledRun>,
}

impl MetricLine {
    const fn blank() -> Self {
        Self { runs: Vec::new() }
    }

    fn single(text: String, style: Style) -> Self {
        Self {
            runs: vec![StyledRun { text, style }],
        }
    }
}

#[allow(clippy::too_many_lines)]
fn render_desktop_week(
    buf: &mut Buffer,
    layout: BoardLayout,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let line_style = theme.style(ThemeRole::Lines);
    let area = layout.frame;
    clear_rect(buf, area);

    // Geometry: `[L(2), M(6), L(4), L(2)]` for header, metrics, report, footer (`docs/design.md#layout-geometry`).
    let [header_area, metrics_area, report_area, footer_area] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(6),
            Constraint::Length(4),
            Constraint::Length(2),
        ])
        .areas(area);

    let is_wide = layout.breakpoint == LayoutBreakpoint::Wide;
    let inner_w = area.width.saturating_sub(2);
    let left_w = if is_wide {
        percent_floor(55, inner_w)
    } else {
        inner_w
    };
    let divider_x = area.x + 1 + left_w;
    let right_w = inner_w.saturating_sub(left_w + 1);

    let wk = &snapshot.week;
    let rep = &snapshot.report;
    let keymap = &snapshot.config.keymap;

    // 1. Header (`L(2)`): top border + title + right controls, separator rule with optional `┬`.
    draw_desktop_week_header(
        buf,
        header_area,
        is_wide,
        divider_x,
        snapshot,
        keymap,
        theme,
        hit_map,
    );

    // 2. Metrics body (`M(6)`): draw side rails + optional center divider + scrolled content.
    for y in metrics_area.y..metrics_area.bottom() {
        put_str_clipped(buf, area.x, y, area.right(), g.v_rule, line_style, theme);
        put_str_clipped(
            buf,
            area.right().saturating_sub(1),
            y,
            area.right(),
            g.v_rule,
            line_style,
            theme,
        );
        if is_wide {
            put_str_clipped(buf, divider_x, y, area.right(), g.v_rule, line_style, theme);
        }
    }

    let view_h = usize::from(metrics_area.height);
    let (resolved_scroll, max_scroll) = if is_wide {
        let left_inner_w = usize::from(left_w.saturating_sub(2));
        let right_inner_w = usize::from(right_w.saturating_sub(2));
        let left_lines = build_desktop_left_lines(wk, rep, left_inner_w, theme);
        let right_lines = build_desktop_right_lines(wk, right_inner_w, theme);
        let total_rows = left_lines.len().max(right_lines.len());
        let max_s = total_rows.saturating_sub(view_h);
        let scroll = modal.scroll.min(max_s);

        let left_x = area.x + 2;
        let left_max_x = divider_x.saturating_sub(1);
        let right_x = divider_x + 2;
        let right_max_x = area.right().saturating_sub(2);

        for row_off in 0..view_h {
            let y = metrics_area.y + u16::try_from(row_off).unwrap_or(0);
            let idx = scroll + row_off;
            if let Some(line) = left_lines.get(idx) {
                draw_styled_runs(buf, left_x, y, left_max_x, &line.runs, theme);
            }
            if let Some(line) = right_lines.get(idx) {
                draw_styled_runs(buf, right_x, y, right_max_x, &line.runs, theme);
            }
        }
        (scroll, max_s)
    } else {
        let content_w = usize::from(inner_w.saturating_sub(2));
        let mut stacked = build_desktop_left_lines(wk, rep, content_w, theme);
        stacked.push(MetricLine::blank());
        stacked.extend(build_desktop_right_lines(wk, content_w, theme));
        let max_s = stacked.len().saturating_sub(view_h);
        let scroll = modal.scroll.min(max_s);

        let start_x = area.x + 2;
        let max_x = area.right().saturating_sub(2);
        for row_off in 0..view_h {
            let y = metrics_area.y + u16::try_from(row_off).unwrap_or(0);
            if let Some(line) = stacked.get(scroll + row_off) {
                draw_styled_runs(buf, start_x, y, max_x, &line.runs, theme);
            }
        }
        (scroll, max_s)
    };

    // 3. Report band (`L(4)`): top rule (with `┴` on wide) + 3 content rows.
    draw_desktop_report_band(
        buf,
        report_area,
        is_wide,
        divider_x,
        snapshot,
        keymap,
        theme,
        hit_map,
    );

    // 4. Footer (`L(2)`): separator rule + bottom rail with key hints or active feedback banner.
    draw_desktop_week_footer(
        buf,
        footer_area,
        is_wide,
        snapshot,
        keymap,
        overlay.feedback_message,
        theme,
        hit_map,
    );

    ModalRenderOutput {
        panel_rect: area,
        scroll: ModalScrollUpdate {
            scroll: resolved_scroll,
            max_scroll,
            page_step: view_h.saturating_sub(1).max(1),
            next_page: (resolved_scroll < max_scroll)
                .then_some((resolved_scroll + view_h.saturating_sub(1).max(1)).min(max_scroll)),
            prev_page: (resolved_scroll > 0)
                .then_some(resolved_scroll.saturating_sub(view_h.saturating_sub(1).max(1))),
            reached_end: resolved_scroll >= max_scroll,
            auto_scopes_reached_end: false,
        },
        cursor: None,
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn draw_desktop_week_header(
    buf: &mut Buffer,
    header_area: Rect,
    is_wide: bool,
    divider_x: u16,
    snapshot: &DashboardSnapshot,
    keymap: &Keymap,
    theme: &Theme,
    hit_map: &mut HitMap,
) {
    let g = theme.glyphs();
    let line_style = theme.style(ThemeRole::Lines);
    let wk = &snapshot.week;
    let y0 = header_area.y;

    // Top rule across full width (`╭─ ... ─╮`).
    draw_horizontal_border(
        buf,
        header_area.x,
        y0,
        header_area.width,
        g.top_left,
        g.h_rule,
        g.top_right,
        line_style,
        theme,
    );

    // Left title: ` 🤺 Riposte   Week 51   14–20 Dec 2026 ` (week number + date range underlined).
    let brand_part = format!(" {}Riposte   ", theme.emoji_prefix(EMOJI_RIPOSTE));
    let week_range_part = format!(
        "{}   {}",
        week_number_heading(&wk.iso_week),
        wide_date_range(wk, theme)
    );
    let mut lx = header_area.x + 2;
    let max_left = header_area.right().saturating_sub(2);
    lx = put_str_clipped(
        buf,
        lx,
        y0,
        max_left,
        &brand_part,
        theme.style(ThemeRole::Text),
        theme,
    );
    lx = put_str_clipped(
        buf,
        lx,
        y0,
        max_left,
        &week_range_part,
        theme.underlined(ThemeRole::Text),
        theme,
    );
    let _ = put_str_clipped(
        buf,
        lx,
        y0,
        max_left,
        " ",
        theme.style(ThemeRole::Text),
        theme,
    );

    // Right controls: ` 3 need you    ← Older   Newer →    Esc Back `
    let needs_count = snapshot.alerts.needs_you_count;
    let needs_text = format!("{needs_count} need you");
    let needs_style = if needs_count > 0 {
        theme.bold(ThemeRole::NeedsYou)
    } else {
        theme.style(ThemeRole::Quiet)
    };
    let older_text = format!("{} Older", g.arrow_left);
    let newer_text = format!("Newer {}", g.arrow_right);
    let back_key = format_primary_key(keymap, KeyAction::Back);
    let back_text = format!("{back_key} Back");

    let needs_w = theme.display_width(&needs_text);
    let older_w = theme.display_width(&older_text);
    let newer_w = theme.display_width(&newer_text);
    let back_w = theme.display_width(&back_text);

    // Compute exact total width needed on right; gracefully drop `need you` if medium header is
    // tight so week nav and Back stay clickable.
    let full_right_w = 1 + needs_w + 4 + older_w + 3 + newer_w + 4 + back_w + 1;
    let compact_right_w = 1 + older_w + 2 + newer_w + 2 + back_w + 1;
    let avail_right = usize::from(header_area.right().saturating_sub(lx + 2));

    if avail_right >= full_right_w {
        let mut rx = header_area
            .right()
            .saturating_sub(1 + u16::try_from(full_right_w).unwrap_or(0));
        rx = put_str_clipped(
            buf,
            rx,
            y0,
            header_area.right() - 1,
            " ",
            theme.style(ThemeRole::Text),
            theme,
        );
        rx = put_str_clipped(
            buf,
            rx,
            y0,
            header_area.right() - 1,
            &needs_text,
            needs_style,
            theme,
        );
        rx = put_str_clipped(
            buf,
            rx,
            y0,
            header_area.right() - 1,
            "    ",
            theme.style(ThemeRole::Text),
            theme,
        );

        let older_x = rx;
        let older_style = if wk.has_previous_week {
            theme.style(ThemeRole::Text)
        } else {
            theme.style(ThemeRole::Quiet)
        };
        rx = put_str_clipped(
            buf,
            rx,
            y0,
            header_area.right() - 1,
            &older_text,
            older_style,
            theme,
        );
        if wk.has_previous_week {
            hit_map.push_clipped(
                HitLayer::Overlay,
                Rect::new(older_x, y0, u16::try_from(older_w).unwrap_or(0), 1),
                header_area,
                HitTarget::WeekOlder,
            );
        }
        rx = put_str_clipped(
            buf,
            rx,
            y0,
            header_area.right() - 1,
            "   ",
            theme.style(ThemeRole::Text),
            theme,
        );

        let newer_x = rx;
        let newer_style = if wk.has_next_week {
            theme.style(ThemeRole::Text)
        } else {
            theme.style(ThemeRole::Quiet)
        };
        rx = put_str_clipped(
            buf,
            rx,
            y0,
            header_area.right() - 1,
            &newer_text,
            newer_style,
            theme,
        );
        if wk.has_next_week {
            hit_map.push_clipped(
                HitLayer::Overlay,
                Rect::new(newer_x, y0, u16::try_from(newer_w).unwrap_or(0), 1),
                header_area,
                HitTarget::WeekNewer,
            );
        }
        rx = put_str_clipped(
            buf,
            rx,
            y0,
            header_area.right() - 1,
            "    ",
            theme.style(ThemeRole::Text),
            theme,
        );

        let back_x = rx;
        rx = put_str_clipped(
            buf,
            rx,
            y0,
            header_area.right() - 1,
            &back_text,
            theme.style(ThemeRole::Quiet),
            theme,
        );
        hit_map.push_clipped(
            HitLayer::Overlay,
            Rect::new(back_x, y0, u16::try_from(back_w).unwrap_or(0), 1),
            header_area,
            HitTarget::ModalBack,
        );
        let _ = put_str_clipped(
            buf,
            rx,
            y0,
            header_area.right() - 1,
            " ",
            theme.style(ThemeRole::Text),
            theme,
        );
    } else if avail_right >= compact_right_w {
        let mut rx = header_area
            .right()
            .saturating_sub(1 + u16::try_from(compact_right_w).unwrap_or(0));
        rx = put_str_clipped(
            buf,
            rx,
            y0,
            header_area.right() - 1,
            " ",
            theme.style(ThemeRole::Text),
            theme,
        );
        let older_x = rx;
        let older_style = if wk.has_previous_week {
            theme.style(ThemeRole::Text)
        } else {
            theme.style(ThemeRole::Quiet)
        };
        rx = put_str_clipped(
            buf,
            rx,
            y0,
            header_area.right() - 1,
            &older_text,
            older_style,
            theme,
        );
        if wk.has_previous_week {
            hit_map.push_clipped(
                HitLayer::Overlay,
                Rect::new(older_x, y0, u16::try_from(older_w).unwrap_or(0), 1),
                header_area,
                HitTarget::WeekOlder,
            );
        }
        rx = put_str_clipped(
            buf,
            rx,
            y0,
            header_area.right() - 1,
            "  ",
            theme.style(ThemeRole::Text),
            theme,
        );
        let newer_x = rx;
        let newer_style = if wk.has_next_week {
            theme.style(ThemeRole::Text)
        } else {
            theme.style(ThemeRole::Quiet)
        };
        rx = put_str_clipped(
            buf,
            rx,
            y0,
            header_area.right() - 1,
            &newer_text,
            newer_style,
            theme,
        );
        if wk.has_next_week {
            hit_map.push_clipped(
                HitLayer::Overlay,
                Rect::new(newer_x, y0, u16::try_from(newer_w).unwrap_or(0), 1),
                header_area,
                HitTarget::WeekNewer,
            );
        }
        rx = put_str_clipped(
            buf,
            rx,
            y0,
            header_area.right() - 1,
            "  ",
            theme.style(ThemeRole::Text),
            theme,
        );
        let back_x = rx;
        rx = put_str_clipped(
            buf,
            rx,
            y0,
            header_area.right() - 1,
            &back_text,
            theme.style(ThemeRole::Quiet),
            theme,
        );
        hit_map.push_clipped(
            HitLayer::Overlay,
            Rect::new(back_x, y0, u16::try_from(back_w).unwrap_or(0), 1),
            header_area,
            HitTarget::ModalBack,
        );
        let _ = put_str_clipped(
            buf,
            rx,
            y0,
            header_area.right() - 1,
            " ",
            theme.style(ThemeRole::Text),
            theme,
        );
    }

    // Row 1: horizontal separator (`├───...┬...───┤` on wide, `├───...───┤` on medium).
    let y1 = header_area.y + 1;
    draw_horizontal_border(
        buf,
        header_area.x,
        y1,
        header_area.width,
        g.tee_left,
        g.h_rule,
        g.tee_right,
        line_style,
        theme,
    );
    if is_wide {
        put_str_clipped(
            buf,
            divider_x,
            y1,
            header_area.right(),
            g.tee_top,
            line_style,
            theme,
        );
    }
}

fn build_section_heading_line(title: &str, width: usize, theme: &Theme) -> MetricLine {
    let g = theme.glyphs();
    let title_w = theme.display_width(title);
    let rule_count = width.saturating_sub(title_w + 1);
    let mut runs = vec![StyledRun {
        text: title.to_owned(),
        style: theme.bold(ThemeRole::Text),
    }];
    if rule_count > 0 {
        runs.push(StyledRun {
            text: format!(" {}", g.h_rule.repeat(rule_count)),
            style: theme.style(ThemeRole::Lines),
        });
    }
    MetricLine { runs }
}

fn build_metric_series_line(
    label: &str,
    label_col_w: usize,
    series: &MetricSeriesSnapshot,
    theme: &Theme,
) -> MetricLine {
    let g = theme.glyphs();
    let value_str = series.latest_display.as_deref().unwrap_or(g.em_dash);
    let spark = render_sparkline(&series.samples, theme.ambiguous_wide());
    let mut runs = vec![
        StyledRun {
            text: format!("  {label:<label_col_w$}"),
            style: theme.style(ThemeRole::Quiet),
        },
        StyledRun {
            text: format!("{value_str:>6}"),
            style: if series.latest_display.is_some() {
                theme.bold(ThemeRole::Text)
            } else {
                theme.style(ThemeRole::Quiet)
            },
        },
        StyledRun {
            text: format!("     {spark}"),
            style: theme.style(ThemeRole::Text),
        },
    ];
    if let Some(trend) = series.trend {
        runs.push(StyledRun {
            text: format!("  {}", trend.label()),
            style: theme.style(trend_role(trend)),
        });
    }
    MetricLine { runs }
}

#[allow(clippy::too_many_lines)]
fn build_desktop_left_lines(
    wk: &WeekSnapshot,
    rep: &riposte_app::backend::ReportSnapshot,
    width: usize,
    theme: &Theme,
) -> Vec<MetricLine> {
    let g = theme.glyphs();
    let mut lines = Vec::new();

    // First-run backfill estimate, low-quota deferred notice, or Friday afternoon reminder above metrics.
    match wk.backfill_state {
        BackfillState::Loading { .. } => {
            let msg = if week_is_empty(wk) {
                g.sanitize_chrome_text("Loading eight weeks. First run takes about 15\u{2013}20 s.")
            } else {
                "Refreshing eight weeks in background.".to_owned()
            };
            for seg in wrap_text_to_width(&msg, width, width, theme) {
                lines.push(MetricLine::single(seg, theme.style(ThemeRole::Quiet)));
            }
            lines.push(MetricLine::blank());
        }
        BackfillState::DeferredLowQuota => {
            let msg = "Backfill deferred while GitHub quota is below 1,000 points.";
            for seg in wrap_text_to_width(msg, width, width, theme) {
                lines.push(MetricLine::single(seg, theme.style(ThemeRole::Quiet)));
            }
            lines.push(MetricLine::blank());
        }
        BackfillState::Idle | BackfillState::Complete => {}
    }

    if rep.reminder_due {
        // Never yellow (`docs/design.md#theme-and-contrast`).
        lines.push(MetricLine::single(
            "Time to draft your week.".to_owned(),
            theme.bold(ThemeRole::Text),
        ));
        lines.push(MetricLine::blank());
    }

    lines.push(build_section_heading_line("Your PRs", width, theme));
    lines.push(MetricLine::blank());
    lines.push(build_metric_series_line(
        "Merged",
        19,
        &wk.merged_series,
        theme,
    ));

    if !wk.team_merged_counts.is_empty() {
        let mut runs = vec![StyledRun {
            text: "  ".to_owned(),
            style: theme.style(ThemeRole::Text),
        }];
        for (idx, (team, count)) in wk.team_merged_counts.iter().enumerate() {
            if idx > 0 {
                runs.push(StyledRun {
                    text: "   ".to_owned(),
                    style: theme.style(ThemeRole::Quiet),
                });
            }
            runs.push(StyledRun {
                text: format!("{} ", clean_single_line(team)),
                style: theme.style(ThemeRole::Quiet),
            });
            runs.push(StyledRun {
                text: count.to_string(),
                style: theme.style(ThemeRole::Text),
            });
        }
        lines.push(MetricLine { runs });
    }

    lines.push(MetricLine::blank());
    lines.push(build_metric_series_line(
        "Ready to merged",
        19,
        &wk.ready_to_merged_series,
        theme,
    ));
    lines.push(build_metric_series_line(
        "First human review",
        19,
        &wk.first_human_review_series,
        theme,
    ));
    lines.push(build_metric_series_line(
        "Rounds",
        19,
        &wk.rounds_series,
        theme,
    ));
    lines.push(MetricLine::blank());
    lines.push(MetricLine::single(
        "  Medians in working hours".to_owned(),
        theme.style(ThemeRole::Quiet),
    ));
    lines.push(MetricLine::blank());

    // Stuck open PRs section (`🧊 Stuck  N ───...`).
    let stuck_heading = format!(
        "{}Stuck  {}",
        theme.emoji_prefix(EMOJI_STUCK),
        wk.stuck.len()
    );
    lines.push(build_section_heading_line(&stuck_heading, width, theme));

    if wk.stuck.is_empty() {
        lines.push(MetricLine::blank());
        lines.push(MetricLine::single(
            "  No stuck pull requests.".to_owned(),
            theme.style(ThemeRole::Quiet),
        ));
    } else {
        for item in &wk.stuck {
            lines.push(MetricLine::blank());
            let age = format_compact_age(item.idle_secs);
            let age_w = theme.display_width(&age);
            let title_budget = width.saturating_sub(2 + age_w + 2);
            let clean_title = clean_single_line(&item.title);
            let fitted_title = truncate_to_width(&clean_title, title_budget, theme);
            let title_w = theme.display_width(&fitted_title);
            let gap = width.saturating_sub(2 + title_w + age_w).max(2);

            lines.push(MetricLine {
                runs: vec![
                    StyledRun {
                        text: format!("  {fitted_title}"),
                        style: theme.style(ThemeRole::Text),
                    },
                    StyledRun {
                        text: " ".repeat(gap),
                        style: theme.style(ThemeRole::Text),
                    },
                    StyledRun {
                        text: age,
                        style: theme.style(ThemeRole::Quiet),
                    },
                ],
            });

            let clean_wait = clean_single_line(&item.waiting_summary);
            let wait_w = width.saturating_sub(2).max(1);
            for seg in wrap_text_to_width(&clean_wait, wait_w, wait_w, theme) {
                lines.push(MetricLine::single(
                    format!("  {seg}"),
                    theme.style(ThemeRole::Quiet),
                ));
            }
        }
    }

    lines
}

fn build_desktop_right_lines(wk: &WeekSnapshot, width: usize, theme: &Theme) -> Vec<MetricLine> {
    let g = theme.glyphs();
    let mut lines = vec![
        build_section_heading_line("Your reviews", width, theme),
        MetricLine::blank(),
        build_metric_series_line("Given", 10, &wk.reviews_given_series, theme),
        build_metric_series_line("Response", 10, &wk.review_response_series, theme),
        MetricLine::blank(),
        MetricLine::blank(),
    ];

    let share_title = format!("Agents{} share", g.apostrophe);
    lines.push(build_section_heading_line(&share_title, width, theme));
    lines.push(MetricLine::blank());

    let rounds_ratio = format!("{}/{}", wk.handled_rounds, wk.total_rounds);
    let rounds_pct = format!("{}%", percent_rounded(wk.handled_rounds, wk.total_rounds));
    lines.push(MetricLine {
        runs: vec![
            StyledRun {
                text: format!("  {:<12}", "Rounds"),
                style: theme.style(ThemeRole::Quiet),
            },
            StyledRun {
                text: format!("{rounds_ratio:>7}"),
                style: theme.bold(ThemeRole::Text),
            },
            StyledRun {
                text: format!("   {rounds_pct}"),
                style: theme.style(ThemeRole::Quiet),
            },
        ],
    });

    let prs_ratio = format!("{}/{}", wk.handled_prs, wk.total_prs);
    let prs_pct = format!("{}%", percent_rounded(wk.handled_prs, wk.total_prs));
    lines.push(MetricLine {
        runs: vec![
            StyledRun {
                text: format!("  {:<12}", "PRs"),
                style: theme.style(ThemeRole::Quiet),
            },
            StyledRun {
                text: format!("{prs_ratio:>7}"),
                style: theme.bold(ThemeRole::Text),
            },
            StyledRun {
                text: format!("   {prs_pct}"),
                style: theme.style(ThemeRole::Quiet),
            },
        ],
    });

    lines.push(MetricLine {
        runs: vec![
            StyledRun {
                text: format!("  {:<15}", "Called you in"),
                style: theme.style(ThemeRole::Quiet),
            },
            StyledRun {
                text: format!("{:>4}", wk.interventions),
                style: theme.bold(ThemeRole::Text),
            },
        ],
    });

    lines.push(MetricLine::blank());
    lines.push(MetricLine::single(
        format!("  {:<15} {:>6} {:>7}", "Agent", "Rounds", "PRs"),
        theme.style(ThemeRole::Quiet),
    ));

    // Per-provider rows strictly in canonical picker order (`Claude`, `Antigravity`, `Codex`, `Grok`),
    // coloring ONLY the provider name in `ThemeRole::Agent` (`docs/design.md#theme-and-contrast`).
    for share in &wk.provider_shares {
        let name = share.provider.display_name();
        lines.push(MetricLine {
            runs: vec![
                StyledRun {
                    text: "  ".to_owned(),
                    style: theme.style(ThemeRole::Text),
                },
                StyledRun {
                    text: format!("{name:<15}"),
                    style: theme.style(ThemeRole::Agent),
                },
                StyledRun {
                    text: format!(" {:>6} {:>7}", share.rounds, share.distinct_prs),
                    style: theme.style(ThemeRole::Text),
                },
            ],
        });
    }

    lines
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn draw_desktop_report_band(
    buf: &mut Buffer,
    report_area: Rect,
    is_wide: bool,
    divider_x: u16,
    snapshot: &DashboardSnapshot,
    keymap: &Keymap,
    theme: &Theme,
    hit_map: &mut HitMap,
) {
    let g = theme.glyphs();
    let line_style = theme.style(ThemeRole::Lines);
    let rep = &snapshot.report;

    // Row 0: horizontal divider (`├───...┴...───┤` on wide, `├───...───┤` on medium).
    draw_horizontal_border(
        buf,
        report_area.x,
        report_area.y,
        report_area.width,
        g.tee_left,
        g.h_rule,
        g.tee_right,
        line_style,
        theme,
    );
    if is_wide {
        put_str_clipped(
            buf,
            divider_x,
            report_area.y,
            report_area.right(),
            g.tee_bottom,
            line_style,
            theme,
        );
    }

    // Side rails for rows 1..4.
    for row_off in 1..report_area.height {
        let y = report_area.y + row_off;
        put_str_clipped(
            buf,
            report_area.x,
            y,
            report_area.right(),
            g.v_rule,
            line_style,
            theme,
        );
        put_str_clipped(
            buf,
            report_area.right().saturating_sub(1),
            y,
            report_area.right(),
            g.v_rule,
            line_style,
            theme,
        );
    }

    let left_x = report_area.x + 2;
    let max_x = report_area.right().saturating_sub(2);
    let y1 = report_area.y + 1;

    // Row 1: `Report   <status>   [ r Write report ]   [ o Open report ]   <Provider> · local only`
    let (status_text, status_role, status_bold) = report_status_label_and_role(&rep.status);
    let status_style = if status_bold {
        theme.bold(status_role)
    } else {
        theme.style(status_role)
    };

    let gap_label = if is_wide { "   " } else { " " };
    let gap_btn = if is_wide { "    " } else { "  " };
    let gap_open = if is_wide { "   " } else { " " };

    let mut cx = left_x;
    cx = put_str_clipped(
        buf,
        cx,
        y1,
        max_x,
        &format!("Report{gap_label}"),
        theme.bold(ThemeRole::Text),
        theme,
    );
    cx = put_str_clipped(buf, cx, y1, max_x, &status_text, status_style, theme);
    cx = put_str_clipped(
        buf,
        cx,
        y1,
        max_x,
        gap_btn,
        theme.style(ThemeRole::Text),
        theme,
    );

    let write_key = format_primary_key(keymap, KeyAction::WriteReport);
    let write_cap = if write_key == "Enter" {
        "r"
    } else {
        &write_key
    };
    let is_writing = matches!(rep.status, ReportStatus::Writing);
    let write_btn = format!("[ {write_cap} Write report ]");
    let write_w = theme.display_width(&write_btn);
    let write_x = cx;
    let write_style = if is_writing {
        theme.style(ThemeRole::Quiet)
    } else {
        theme.bold(ThemeRole::Text)
    };
    cx = put_str_clipped(buf, cx, y1, max_x, &write_btn, write_style, theme);
    if !is_writing && write_x < max_x {
        hit_map.push_clipped(
            HitLayer::Overlay,
            Rect::new(write_x, y1, u16::try_from(write_w).unwrap_or(0), 1),
            report_area,
            HitTarget::WeekWriteReport,
        );
    }

    let mut open_placed_on_row1 = false;
    if rep.can_open {
        let open_key = format_primary_key(keymap, KeyAction::OpenReport);
        let open_btn = format!("[ {open_key} Open report ]");
        let open_w = theme.display_width(&open_btn);
        let open_needed = theme.display_width(gap_open) + open_w;
        if usize::from(max_x.saturating_sub(cx)) >= open_needed {
            cx = put_str_clipped(
                buf,
                cx,
                y1,
                max_x,
                gap_open,
                theme.style(ThemeRole::Text),
                theme,
            );
            let open_x = cx;
            cx = put_str_clipped(
                buf,
                cx,
                y1,
                max_x,
                &open_btn,
                theme.style(ThemeRole::Text),
                theme,
            );
            if open_x < max_x {
                hit_map.push_clipped(
                    HitLayer::Overlay,
                    Rect::new(open_x, y1, u16::try_from(open_w).unwrap_or(0), 1),
                    report_area,
                    HitTarget::WeekOpenReport,
                );
                open_placed_on_row1 = true;
            }
        }
    }

    // Provider tag: `<Provider> · local only`
    let prov_name = rep.provider.display_name();
    let local_suffix = format!(" {} local only", g.mid_dot);
    let prov_total_w = theme.display_width(prov_name) + theme.display_width(&local_suffix);
    if usize::from(max_x.saturating_sub(cx)) >= prov_total_w + 3 {
        cx = put_str_clipped(
            buf,
            cx,
            y1,
            max_x,
            "    ",
            theme.style(ThemeRole::Text),
            theme,
        );
        cx = put_str_clipped(
            buf,
            cx,
            y1,
            max_x,
            prov_name,
            theme.style(ThemeRole::Agent),
            theme,
        );
        let _ = put_str_clipped(
            buf,
            cx,
            y1,
            max_x,
            &local_suffix,
            theme.style(ThemeRole::Quiet),
            theme,
        );
    }

    // Row 2: `Shipped      Reviewed      Stuck      Next` (plus saved filename and overflow Open button).
    if report_area.height >= 3 {
        let y2 = report_area.y + 2;
        let mut row2_max_x = max_x;
        if rep.can_open && !open_placed_on_row1 {
            let open_key = format_primary_key(keymap, KeyAction::OpenReport);
            let open_btn = format!("[ {open_key} Open report ]");
            let open_w = u16::try_from(theme.display_width(&open_btn)).unwrap_or(0);
            if max_x.saturating_sub(left_x) > open_w + 2 {
                let open_x = max_x.saturating_sub(open_w);
                let _ = put_str_clipped(
                    buf,
                    open_x,
                    y2,
                    max_x,
                    &open_btn,
                    theme.style(ThemeRole::Text),
                    theme,
                );
                hit_map.push_clipped(
                    HitLayer::Overlay,
                    Rect::new(open_x, y2, open_w, 1),
                    report_area,
                    HitTarget::WeekOpenReport,
                );
                row2_max_x = open_x.saturating_sub(2);
            }
        }
        let sections = "Shipped      Reviewed      Stuck      Next";
        let mut sx = left_x;
        sx = put_str_clipped(
            buf,
            sx,
            y2,
            row2_max_x,
            sections,
            theme.style(ThemeRole::Quiet),
            theme,
        );
        if let Some(fname) = saved_filename(rep.local_path.as_deref()) {
            let sep = format!("    {}    ", g.mid_dot);
            sx = put_str_clipped(
                buf,
                sx,
                y2,
                row2_max_x,
                &sep,
                theme.style(ThemeRole::Lines),
                theme,
            );
            let _ = put_str_clipped(
                buf,
                sx,
                y2,
                row2_max_x,
                &fname,
                theme.style(ThemeRole::Text),
                theme,
            );
        }
    }

    // Row 3: review / facts-only / reminder detail note when applicable.
    if report_area.height >= 4 {
        let y3 = report_area.y + 3;
        let fname = saved_filename(rep.local_path.as_deref());
        let note = match &rep.status {
            ReportStatus::NeedsReview => Some((
                fname.map_or_else(
                    || "Review marked claims before sharing.".to_owned(),
                    |f| format!("Review marked claims in {f} before sharing."),
                ),
                theme.style(ThemeRole::Bad),
            )),
            ReportStatus::FactsOnly => Some((
                fname.map_or_else(
                    || "Clean facts saved locally.".to_owned(),
                    |f| format!("Clean facts saved locally to {f}."),
                ),
                theme.style(ThemeRole::Quiet),
            )),
            ReportStatus::Draft => fname.map(|f| {
                (
                    format!("Saved locally to {f} (never sent anywhere)."),
                    theme.style(ThemeRole::Quiet),
                )
            }),
            ReportStatus::Absent if rep.reminder_due => Some((
                "Time to draft your week.".to_owned(),
                theme.style(ThemeRole::Text),
            )),
            ReportStatus::Absent | ReportStatus::Writing | ReportStatus::Failed { .. } => None,
        };
        if let Some((text, style)) = note {
            let fitted = truncate_to_width(&text, usize::from(max_x.saturating_sub(left_x)), theme);
            let _ = put_str_clipped(buf, left_x, y3, max_x, &fitted, style, theme);
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn draw_desktop_week_footer(
    buf: &mut Buffer,
    footer_area: Rect,
    is_wide: bool,
    snapshot: &DashboardSnapshot,
    keymap: &Keymap,
    feedback_message: Option<&str>,
    theme: &Theme,
    hit_map: &mut HitMap,
) {
    let g = theme.glyphs();
    let line_style = theme.style(ThemeRole::Lines);

    // Row 0: separator rule `├────...────┤`.
    draw_horizontal_border(
        buf,
        footer_area.x,
        footer_area.y,
        footer_area.width,
        g.tee_left,
        g.h_rule,
        g.tee_right,
        line_style,
        theme,
    );

    // Row 1: bottom border corners `╰ ... ╯`.
    let y1 = footer_area.y + 1;
    put_str_clipped(
        buf,
        footer_area.x,
        y1,
        footer_area.right(),
        g.bottom_left,
        line_style,
        theme,
    );
    put_str_clipped(
        buf,
        footer_area.right().saturating_sub(1),
        y1,
        footer_area.right(),
        g.bottom_right,
        line_style,
        theme,
    );

    let left_x = footer_area.x + 2;
    let max_x = footer_area.right().saturating_sub(2);
    let avail_w = usize::from(max_x.saturating_sub(left_x));

    if let Some(fb) = feedback_message.filter(|s| !s.is_empty()) {
        let fitted = truncate_to_width(&clean_single_line(fb), avail_w, theme);
        let _ = put_str_clipped(
            buf,
            left_x,
            y1,
            max_x,
            &fitted,
            theme.bold(ThemeRole::Text),
            theme,
        );
        return;
    }

    let gap = if is_wide { "        " } else { "  " };
    let gap_w = theme.display_width(gap);
    let w_key = format_primary_key(keymap, KeyAction::Week);
    let open_key = format_primary_key(keymap, KeyAction::OpenReport);
    let help_key = format_primary_key(keymap, KeyAction::Help);

    let mut hints: Vec<(String, Option<HitTarget>)> = vec![
        (
            format!("{}{} Change week", g.arrow_left, g.arrow_right),
            None,
        ),
        (
            "Enter Write report".to_owned(),
            (!matches!(snapshot.report.status, ReportStatus::Writing))
                .then_some(HitTarget::WeekWriteReport),
        ),
    ];
    if snapshot.report.can_open {
        hints.push((
            format!("{open_key} Open report"),
            Some(HitTarget::WeekOpenReport),
        ));
    }
    hints.push((format!("{w_key} Back"), Some(HitTarget::ModalBack)));
    let help_hint = (
        format!("{help_key} Help"),
        Some(HitTarget::FooterAction {
            action: KeyAction::Help,
        }),
    );

    // Shed middle hints from the end if cramped, ALWAYS preserving Help (`docs/design.md`).
    let mut kept = hints;
    while !kept.is_empty() {
        let total: usize = kept
            .iter()
            .map(|(t, _)| theme.display_width(t))
            .sum::<usize>()
            + theme.display_width(&help_hint.0)
            + kept.len() * gap_w;
        if total <= avail_w {
            break;
        }
        kept.pop();
    }
    kept.push(help_hint);

    let mut cx = left_x;
    for (idx, (text, target)) in kept.into_iter().enumerate() {
        if idx > 0 {
            cx = put_str_clipped(
                buf,
                cx,
                y1,
                max_x,
                gap,
                theme.style(ThemeRole::Quiet),
                theme,
            );
        }
        let hx = cx;
        let hw = theme.display_width(&text);
        cx = put_str_clipped(
            buf,
            cx,
            y1,
            max_x,
            &text,
            theme.style(ThemeRole::Quiet),
            theme,
        );
        if let Some(t) = target
            && hx < max_x
        {
            hit_map.push_clipped(
                HitLayer::Overlay,
                Rect::new(hx, y1, u16::try_from(hw).unwrap_or(0), 1),
                footer_area,
                t,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Phone / Narrow Week renderer (`38 <= W <= 69`, e.g. `42×24` and `38×16`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum PhoneWeekBlock {
    Blank,
    Line(Vec<StyledRun>),
    Button {
        label: String,
        role: ThemeRole,
        bold: bool,
        target: Option<HitTarget>,
    },
}

impl PhoneWeekBlock {
    const fn height(&self) -> usize {
        match self {
            Self::Blank | Self::Line(_) => 1,
            Self::Button { .. } => 3,
        }
    }
}

#[allow(clippy::too_many_lines)]
fn render_phone_week(
    buf: &mut Buffer,
    area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let line_style = theme.style(ThemeRole::Lines);
    clear_rect(buf, area);

    // Narrow uses `[L(3), M(7), L(3)]` for header, scrolling metrics, and report action button
    // (`docs/design.md#layout-geometry`).
    let [header_area, body_area, action_area] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(7),
            Constraint::Length(3),
        ])
        .areas(area);

    let wk = &snapshot.week;
    let rep = &snapshot.report;
    let prose_w = usize::from(body_area.width.saturating_sub(4));
    let blocks = build_phone_week_blocks(wk, rep, prose_w, theme);

    let view_h = usize::from(body_area.height);
    let total_h: usize = blocks.iter().map(PhoneWeekBlock::height).sum();
    let overflowing = total_h > view_h;

    // Resolve block-aligned scrolling so no 3-row button inside body is ever partially clipped!
    let (start_block, end_block, max_scroll, next_page, prev_page) =
        plan_phone_week_blocks(&blocks, view_h, modal.scroll);

    // 1. Header (`L(3)`):
    // Row 0: `╭─ Week 51 · 14–20 Dec ────── 3 need you ╮`
    draw_horizontal_border(
        buf,
        header_area.x,
        header_area.y,
        header_area.width,
        g.top_left,
        g.h_rule,
        g.top_right,
        line_style,
        theme,
    );
    let title_str = format!(
        "{} {} {}",
        week_number_heading(&wk.iso_week),
        g.mid_dot,
        compact_date_range(wk, theme)
    );
    let needs_count = snapshot.alerts.needs_you_count;
    let needs_str = format!(" {needs_count} need you ");
    let needs_w = u16::try_from(theme.display_width(&needs_str)).unwrap_or(0);
    let title_max_w = usize::from(header_area.width.saturating_sub(4 + needs_w));
    let fitted_title = truncate_to_width(&title_str, title_max_w, theme);
    let mut tx = header_area.x + 2;
    tx = put_str_clipped(
        buf,
        tx,
        header_area.y,
        header_area.right() - 1,
        " ",
        theme.style(ThemeRole::Text),
        theme,
    );
    tx = put_str_clipped(
        buf,
        tx,
        header_area.y,
        header_area.right() - 1,
        &fitted_title,
        theme.underlined(ThemeRole::Text),
        theme,
    );
    let _ = put_str_clipped(
        buf,
        tx,
        header_area.y,
        header_area.right() - 1,
        " ",
        theme.style(ThemeRole::Text),
        theme,
    );

    let nx = header_area.right().saturating_sub(1 + needs_w);
    if nx > tx {
        let n_style = if needs_count > 0 {
            theme.bold(ThemeRole::NeedsYou)
        } else {
            theme.style(ThemeRole::Quiet)
        };
        let _ = put_str_clipped(
            buf,
            nx,
            header_area.y,
            header_area.right().saturating_sub(1),
            &needs_str,
            n_style,
            theme,
        );
    }

    // Row 1: Fixed header navigation zones (`Back | Older | Newer` or `Back | Older | Newer | ▲ more | ▼ more`).
    let nav_y = header_area.y + 1;
    put_str_clipped(
        buf,
        header_area.x,
        nav_y,
        header_area.right(),
        g.v_rule,
        line_style,
        theme,
    );
    put_str_clipped(
        buf,
        header_area.right().saturating_sub(1),
        nav_y,
        header_area.right(),
        g.v_rule,
        line_style,
        theme,
    );

    if overflowing {
        let can_up = start_block > 0;
        let can_down = end_block < blocks.len();
        let zones: [(&str, Style, Option<HitTarget>); 5] = [
            (
                "Back",
                theme.style(ThemeRole::Text),
                Some(HitTarget::ModalBack),
            ),
            (
                "Older",
                if wk.has_previous_week {
                    theme.style(ThemeRole::Text)
                } else {
                    theme.style(ThemeRole::Quiet)
                },
                wk.has_previous_week.then_some(HitTarget::WeekOlder),
            ),
            (
                "Newer",
                if wk.has_next_week {
                    theme.style(ThemeRole::Text)
                } else {
                    theme.style(ThemeRole::Quiet)
                },
                wk.has_next_week.then_some(HitTarget::WeekNewer),
            ),
            (
                if theme.ambiguous_wide() {
                    "^ more"
                } else {
                    "\u{25B2} more"
                },
                if can_up {
                    theme.style(ThemeRole::Text)
                } else {
                    theme.style(ThemeRole::Quiet)
                },
                can_up.then_some(HitTarget::ModalPageUp),
            ),
            (
                if theme.ambiguous_wide() {
                    "v more"
                } else {
                    "\u{25BC} more"
                },
                if can_down {
                    theme.style(ThemeRole::Text)
                } else {
                    theme.style(ThemeRole::Quiet)
                },
                can_down.then_some(HitTarget::ModalPageDown),
            ),
        ];
        draw_phone_nav_zones(buf, header_area, nav_y, &zones, theme, hit_map);
    } else if let Some(fb) = overlay.feedback_message.filter(|s| !s.is_empty()) {
        // Feedback sits in middle zone while keeping Back active (`docs/design.md#motion-and-feedback`).
        let back_lbl = format!("{} Back", g.arrow_left);
        let back_w = u16::try_from(theme.display_width(&back_lbl)).unwrap_or(6);
        let _ = put_str_clipped(
            buf,
            header_area.x + 2,
            nav_y,
            header_area.right() - 1,
            &back_lbl,
            theme.style(ThemeRole::Text),
            theme,
        );
        hit_map.push_clipped(
            HitLayer::Overlay,
            Rect::new(header_area.x, header_area.y, back_w + 3, 3),
            header_area,
            HitTarget::ModalBack,
        );
        let fb_x = header_area.x + 2 + back_w + 2;
        let fb_w = usize::from(header_area.right().saturating_sub(fb_x + 2));
        let fitted_fb = truncate_to_width(&clean_single_line(fb), fb_w, theme);
        let _ = put_str_clipped(
            buf,
            fb_x,
            nav_y,
            header_area.right().saturating_sub(2),
            &fitted_fb,
            theme.bold(ThemeRole::Text),
            theme,
        );
    } else {
        let back_lbl = format!("{} Back", g.arrow_left);
        let zones: [(&str, Style, Option<HitTarget>); 3] = [
            (
                &back_lbl,
                theme.style(ThemeRole::Text),
                Some(HitTarget::ModalBack),
            ),
            (
                "Older",
                if wk.has_previous_week {
                    theme.style(ThemeRole::Text)
                } else {
                    theme.style(ThemeRole::Quiet)
                },
                wk.has_previous_week.then_some(HitTarget::WeekOlder),
            ),
            (
                "Newer",
                if wk.has_next_week {
                    theme.style(ThemeRole::Text)
                } else {
                    theme.style(ThemeRole::Quiet)
                },
                wk.has_next_week.then_some(HitTarget::WeekNewer),
            ),
        ];
        draw_phone_nav_zones(buf, header_area, nav_y, &zones, theme, hit_map);
    }

    // Row 2: separator `├────...────┤`.
    draw_horizontal_border(
        buf,
        header_area.x,
        header_area.y + 2,
        header_area.width,
        g.tee_left,
        g.h_rule,
        g.tee_right,
        line_style,
        theme,
    );

    // 2. Body (`M(7)`): side rails + visible blocks.
    for y in body_area.y..body_area.bottom() {
        put_str_clipped(
            buf,
            body_area.x,
            y,
            body_area.right(),
            g.v_rule,
            line_style,
            theme,
        );
        put_str_clipped(
            buf,
            body_area.right().saturating_sub(1),
            y,
            body_area.right(),
            g.v_rule,
            line_style,
            theme,
        );
    }

    let mut cur_y = body_area.y;
    let left_x = body_area.x + 2;
    let max_x = body_area.right().saturating_sub(2);
    for block in &blocks[start_block..end_block] {
        let bh = u16::try_from(block.height()).unwrap_or(1);
        if cur_y.saturating_add(bh) > body_area.bottom() {
            break;
        }
        match block {
            PhoneWeekBlock::Blank => {}
            PhoneWeekBlock::Line(runs) => {
                draw_styled_runs(buf, left_x, cur_y, max_x, runs, theme);
            }
            PhoneWeekBlock::Button {
                label,
                role,
                bold,
                target,
            } => {
                let btn_rect = Rect::new(body_area.x, cur_y, body_area.width, 3);
                draw_box(buf, btn_rect, line_style, g);
                let fitted =
                    truncate_to_width(label, usize::from(body_area.width).saturating_sub(4), theme);
                let lw = u16::try_from(theme.display_width(&fitted)).unwrap_or(0);
                let bx = btn_rect.x + btn_rect.width.saturating_sub(lw) / 2;
                let style = if *bold {
                    theme.bold(*role)
                } else {
                    theme.style(*role)
                };
                let _ = put_str_clipped(
                    buf,
                    bx,
                    btn_rect.y + 1,
                    btn_rect.right().saturating_sub(1),
                    &fitted,
                    style,
                    theme,
                );
                if let Some(t) = target {
                    hit_map.push_clipped(HitLayer::Overlay, btn_rect, body_area, t.clone());
                }
            }
        }
        cur_y = cur_y.saturating_add(bh);
    }

    // 3. Dedicated bottom 3-row Report action button band (`L(3)`):
    let is_writing = matches!(rep.status, ReportStatus::Writing);
    draw_box(buf, action_area, line_style, g);
    let btn_label = if is_writing {
        "Writing locally"
    } else {
        "Write report"
    };
    let fitted_btn = truncate_to_width(
        btn_label,
        usize::from(action_area.width).saturating_sub(4),
        theme,
    );
    let bw = u16::try_from(theme.display_width(&fitted_btn)).unwrap_or(0);
    let bx = action_area.x + action_area.width.saturating_sub(bw) / 2;
    let btn_style = if is_writing {
        theme.style(ThemeRole::Quiet)
    } else {
        theme.bold(ThemeRole::Text)
    };
    let _ = put_str_clipped(
        buf,
        bx,
        action_area.y + 1,
        action_area.right().saturating_sub(1),
        &fitted_btn,
        btn_style,
        theme,
    );
    if !is_writing {
        hit_map.push_clipped(
            HitLayer::Overlay,
            action_area,
            action_area,
            HitTarget::WeekWriteReport,
        );
    }

    ModalRenderOutput {
        panel_rect: area,
        scroll: ModalScrollUpdate {
            scroll: start_block,
            max_scroll,
            page_step: 1,
            next_page,
            prev_page,
            reached_end: end_block >= blocks.len(),
            auto_scopes_reached_end: false,
        },
        cursor: None,
    }
}

fn draw_phone_nav_zones(
    buf: &mut Buffer,
    header_area: Rect,
    nav_y: u16,
    zones: &[(&str, Style, Option<HitTarget>)],
    theme: &Theme,
    hit_map: &mut HitMap,
) {
    let inner_x = header_area.x + 1;
    let inner_w = header_area.width.saturating_sub(2);
    let count = u16::try_from(zones.len()).unwrap_or(1).max(1);

    for (idx, (label, style, target)) in zones.iter().enumerate() {
        let i = u16::try_from(idx).unwrap_or(0);
        let zx = inner_x + (inner_w * i) / count;
        let next_x = inner_x + (inner_w * (i + 1)) / count;
        let zw = next_x.saturating_sub(zx);
        if zw == 0 {
            continue;
        }
        let fitted = truncate_to_width(label, usize::from(zw), theme);
        let lw = u16::try_from(theme.display_width(&fitted)).unwrap_or(0);
        let tx = if idx == 0 {
            zx + 1
        } else if idx + 1 == zones.len() {
            next_x.saturating_sub(lw + 1).max(zx)
        } else {
            zx + zw.saturating_sub(lw) / 2
        };
        let _ = put_str_clipped(buf, tx, nav_y, next_x, &fitted, *style, theme);
        if let Some(t) = target {
            hit_map.push_clipped(
                HitLayer::Overlay,
                Rect::new(zx, header_area.y, zw, header_area.height),
                header_area,
                t.clone(),
            );
        }
    }
}

#[allow(clippy::too_many_lines)]
fn build_phone_week_blocks(
    wk: &WeekSnapshot,
    rep: &riposte_app::backend::ReportSnapshot,
    prose_w: usize,
    theme: &Theme,
) -> Vec<PhoneWeekBlock> {
    let g = theme.glyphs();
    let mut blocks = Vec::new();

    match wk.backfill_state {
        BackfillState::Loading { .. } => {
            let msg = if week_is_empty(wk) {
                g.sanitize_chrome_text("Loading eight weeks. First run takes about 15\u{2013}20 s.")
            } else {
                "Refreshing eight weeks.".to_owned()
            };
            for seg in wrap_text_to_width(&msg, prose_w, prose_w, theme) {
                blocks.push(PhoneWeekBlock::Line(vec![StyledRun {
                    text: seg,
                    style: theme.style(ThemeRole::Quiet),
                }]));
            }
        }
        BackfillState::DeferredLowQuota => {
            for seg in wrap_text_to_width(
                "Backfill paused while quota is low.",
                prose_w,
                prose_w,
                theme,
            ) {
                blocks.push(PhoneWeekBlock::Line(vec![StyledRun {
                    text: seg,
                    style: theme.style(ThemeRole::Quiet),
                }]));
            }
        }
        BackfillState::Idle | BackfillState::Complete => {}
    }

    if rep.reminder_due {
        blocks.push(PhoneWeekBlock::Line(vec![StyledRun {
            text: "Time to draft your week.".to_owned(),
            style: theme.bold(ThemeRole::Text),
        }]));
    }

    // `Your PRs       WEB 3   API 2   KIT 1`
    let mut header_runs = vec![StyledRun {
        text: "Your PRs".to_owned(),
        style: theme.bold(ThemeRole::Text),
    }];
    if !wk.team_merged_counts.is_empty() {
        let teams_str: String = wk
            .team_merged_counts
            .iter()
            .map(|(k, c)| format!("{} {c}", clean_single_line(k)))
            .collect::<Vec<_>>()
            .join("   ");
        let gap = prose_w
            .saturating_sub(theme.display_width("Your PRs") + theme.display_width(&teams_str))
            .max(2);
        header_runs.push(StyledRun {
            text: " ".repeat(gap),
            style: theme.style(ThemeRole::Text),
        });
        header_runs.push(StyledRun {
            text: teams_str,
            style: theme.style(ThemeRole::Quiet),
        });
    }
    blocks.push(PhoneWeekBlock::Line(header_runs));

    // Compact metric lines matching `docs/design.md#week`:
    for (label, series) in [
        ("Merged", &wk.merged_series),
        ("To merge", &wk.ready_to_merged_series),
        ("First review", &wk.first_human_review_series),
        ("Rounds", &wk.rounds_series),
    ] {
        blocks.push(build_phone_metric_line(label, series, prose_w, theme));
    }

    blocks.push(PhoneWeekBlock::Blank);
    blocks.push(build_phone_metric_line(
        "Your reviews",
        &wk.reviews_given_series,
        prose_w,
        theme,
    ));
    blocks.push(build_phone_metric_line(
        "Response",
        &wk.review_response_series,
        prose_w,
        theme,
    ));

    blocks.push(PhoneWeekBlock::Blank);
    let share_hdr = format!(
        "Agents{} share {} {}/{} rounds {} {}/{} PRs",
        g.apostrophe,
        g.mid_dot,
        wk.handled_rounds,
        wk.total_rounds,
        g.mid_dot,
        wk.handled_prs,
        wk.total_prs
    );
    for seg in wrap_text_to_width(&share_hdr, prose_w, prose_w, theme) {
        blocks.push(PhoneWeekBlock::Line(vec![StyledRun {
            text: seg,
            style: theme.bold(ThemeRole::Text),
        }]));
    }

    // Two providers per compact phone line in canonical picker order, keeping the right column
    // cleanly aligned and never clipping even at width 38 (`prose_w == 34`).
    let max_right_w = wk
        .provider_shares
        .chunks(2)
        .filter_map(|pair| pair.get(1))
        .map(|p| {
            theme.display_width(p.provider.display_name())
                + theme.display_width(&format!(" {}", p.rounds))
        })
        .max()
        .unwrap_or(0);
    let right_col = 22usize.min(prose_w.saturating_sub(max_right_w));
    let pairs = wk.provider_shares.chunks(2);
    for (pair_idx, pair) in pairs.enumerate() {
        let mut runs = Vec::new();
        let left_p = &pair[0];
        let left_suffix = if pair_idx == 0 {
            format!(" {} rounds", left_p.rounds)
        } else {
            format!(" {}", left_p.rounds)
        };
        let left_name = left_p.provider.display_name();
        let left_w = theme.display_width(left_name) + theme.display_width(&left_suffix);
        runs.push(StyledRun {
            text: left_name.to_owned(),
            style: theme.style(ThemeRole::Agent),
        });
        runs.push(StyledRun {
            text: left_suffix,
            style: theme.style(ThemeRole::Text),
        });
        if let Some(right_p) = pair.get(1) {
            let right_name = right_p.provider.display_name();
            let right_suffix = format!(" {}", right_p.rounds);
            let pad = right_col.saturating_sub(left_w).max(2);
            runs.push(StyledRun {
                text: " ".repeat(pad),
                style: theme.style(ThemeRole::Text),
            });
            runs.push(StyledRun {
                text: right_name.to_owned(),
                style: theme.style(ThemeRole::Agent),
            });
            runs.push(StyledRun {
                text: right_suffix,
                style: theme.style(ThemeRole::Text),
            });
        }
        blocks.push(PhoneWeekBlock::Line(runs));
    }

    blocks.push(PhoneWeekBlock::Line(vec![StyledRun {
        text: format_called_you_in_phone(wk.interventions),
        style: theme.style(ThemeRole::Quiet),
    }]));

    blocks.push(PhoneWeekBlock::Blank);
    blocks.push(PhoneWeekBlock::Line(vec![StyledRun {
        text: format!("{}Stuck", theme.emoji_prefix(EMOJI_STUCK)),
        style: theme.bold(ThemeRole::Text),
    }]));
    if wk.stuck.is_empty() {
        blocks.push(PhoneWeekBlock::Line(vec![StyledRun {
            text: "None.".to_owned(),
            style: theme.style(ThemeRole::Quiet),
        }]));
    } else {
        for item in &wk.stuck {
            let short_title = clean_single_line(&item.title);
            let lead = short_title
                .split_whitespace()
                .next()
                .unwrap_or(&short_title);
            let age = format_compact_age(item.idle_secs);
            let wait = clean_single_line(&item.waiting_summary);
            let row_text = format!("{lead:<9} {age:>3}   {wait}");
            let fitted = truncate_to_width(&row_text, prose_w, theme);
            blocks.push(PhoneWeekBlock::Line(vec![StyledRun {
                text: fitted,
                style: theme.style(ThemeRole::Text),
            }]));
        }
    }

    // Report status & optional saved filename + `Open report` button inside scroll body.
    let (status_label, status_role, status_bold) = report_status_label_and_role(&rep.status);
    let status_style = if status_bold {
        theme.bold(status_role)
    } else {
        theme.style(status_role)
    };
    blocks.push(PhoneWeekBlock::Line(vec![
        StyledRun {
            text: format!("Report {} ", g.mid_dot),
            style: theme.bold(ThemeRole::Text),
        },
        StyledRun {
            text: status_label,
            style: status_style,
        },
    ]));
    if let Some(fname) = saved_filename(rep.local_path.as_deref()) {
        blocks.push(PhoneWeekBlock::Line(vec![StyledRun {
            text: truncate_to_width(&fname, prose_w, theme),
            style: theme.style(ThemeRole::Quiet),
        }]));
    }
    if rep.can_open {
        blocks.push(PhoneWeekBlock::Button {
            label: "Open report".to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::WeekOpenReport),
        });
    }

    blocks
}

fn build_phone_metric_line(
    label: &str,
    series: &MetricSeriesSnapshot,
    prose_w: usize,
    theme: &Theme,
) -> PhoneWeekBlock {
    let g = theme.glyphs();
    let val = series.latest_display.as_deref().unwrap_or(g.em_dash);
    let spark = render_sparkline(&series.samples, theme.ambiguous_wide());
    let gap = if prose_w < 36 { " " } else { "  " };
    let mut runs = vec![
        StyledRun {
            text: format!("{label:<12}"),
            style: theme.style(ThemeRole::Quiet),
        },
        StyledRun {
            text: format!("{val:>5}"),
            style: if series.latest_display.is_some() {
                theme.bold(ThemeRole::Text)
            } else {
                theme.style(ThemeRole::Quiet)
            },
        },
        StyledRun {
            text: format!("{gap}{spark}"),
            style: theme.style(ThemeRole::Text),
        },
    ];
    if let Some(trend) = series.trend {
        runs.push(StyledRun {
            text: format!("{gap}{}", trend.label()),
            style: theme.style(trend_role(trend)),
        });
    }
    PhoneWeekBlock::Line(runs)
}

fn plan_phone_week_blocks(
    blocks: &[PhoneWeekBlock],
    view_h: usize,
    scroll_req: usize,
) -> (usize, usize, usize, Option<usize>, Option<usize>) {
    if blocks.is_empty() || view_h == 0 {
        return (0, 0, 0, None, None);
    }

    // Compute maximum starting block index from which all remaining blocks fit within `view_h`.
    let mut suffix_h = 0usize;
    let mut max_start = blocks.len().saturating_sub(1);
    for idx in (0..blocks.len()).rev() {
        let bh = blocks[idx].height();
        if suffix_h + bh > view_h {
            max_start = (idx + 1).min(blocks.len().saturating_sub(1));
            break;
        }
        suffix_h += bh;
        max_start = idx;
    }

    let start = scroll_req.min(max_start);
    let mut used = 0usize;
    let mut end = start;
    while end < blocks.len() {
        let bh = blocks[end].height();
        if used + bh > view_h {
            if end == start {
                end += 1;
            }
            break;
        }
        used += bh;
        end += 1;
    }

    let next_page = (end < blocks.len()).then_some(end.min(max_start));
    let prev_page = if start == 0 {
        None
    } else {
        let mut back_h = 0usize;
        let mut prev = start;
        while prev > 0 {
            let bh = blocks[prev - 1].height();
            if back_h + bh > view_h {
                break;
            }
            back_h += bh;
            prev -= 1;
        }
        Some(prev.min(start.saturating_sub(1)))
    };

    (start, end, max_start, next_page, prev_page)
}

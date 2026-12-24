//! Structured `insta` golden snapshot matrix and automated behavioral verification for Riposte's
//! Week & Reports screen (`#17`, `#18`, `docs/design.md#week` & `#golden-snapshots`).
//!
//! Captures rendered rows, compact style runs, cursor, and half-open hit rectangles across wide
//! (`120×36`), medium (`80×28`), phone (`42×24`, `38×16`), and constrained pinned-auto (`70×16`,
//! `110×16`) viewports using strictly invented names (`acme/web-app`, `acme/api`,
//! `acme/design-kit`, teams `WEB`/`API`/`KIT`, people Mina, Jonas, Aiko).

#![allow(clippy::expect_used)]

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use crossterm::event::{
    KeyCode as CtKeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MouseButton,
    MouseEvent, MouseEventKind,
};
use jiff::tz::TimeZone;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use riposte_app::backend::{
    ActionOutcome, AutoExposureSnapshot, BackfillState, DashboardSnapshot, MetricSeriesSnapshot,
    ReportStatus, StuckPrSnapshot, TrendDirection, UiBackend, UserAction,
};
use riposte_app::demo::{DEMO_ISO_WEEK, DemoBackend};
use riposte_app::host::{ColorDepth, HostCapabilities, RgbColor, TerminalAppearance};
use riposte_core::pull::PrKey;
use riposte_tui::app::{PendingEffect, UiState};
use riposte_tui::interaction::{ModalKind, POINTER_STABILITY_GUARD, WeekModalState};
use riposte_tui::theme::{REFERENCE_ANSI16_PALETTE, Theme, ThemeInput, ThemeRole};
use riposte_tui::views::{HitMap, HitTarget, LayoutBreakpoint};
use tokio::time::Instant;

// ---------------------------------------------------------------------------
// Structured golden snapshot serializer & global invariants
// ---------------------------------------------------------------------------

fn format_color(color: Option<Color>) -> String {
    match color {
        None | Some(Color::Reset) => "-".to_owned(),
        Some(Color::Rgb(r, g, b)) => format!("#{r:02X}{g:02X}{b:02X}"),
        Some(Color::Indexed(idx)) => format!("i{idx}"),
        Some(other) => format!("{other:?}"),
    }
}

fn format_modifiers(mods: Modifier) -> String {
    let mut parts = Vec::new();
    if mods.contains(Modifier::BOLD) {
        parts.push("B");
    }
    if mods.contains(Modifier::DIM) {
        parts.push("D");
    }
    if mods.contains(Modifier::UNDERLINED) {
        parts.push("U");
    }
    if mods.contains(Modifier::REVERSED) {
        parts.push("R");
    }
    if mods.contains(Modifier::ITALIC) {
        parts.push("I");
    }
    if parts.is_empty() {
        "-".to_owned()
    } else {
        parts.join("+")
    }
}

fn format_style_compact(style: Style) -> String {
    format!(
        "fg={} bg={} mod={}",
        format_color(style.fg),
        format_color(style.bg),
        format_modifiers(style.add_modifier)
    )
}

const fn is_plain_default_style(style: Style) -> bool {
    matches!(style.fg, None | Some(Color::Reset))
        && matches!(style.bg, None | Some(Color::Reset))
        && style.add_modifier.is_empty()
}

fn serialize_frame(
    buf: &Buffer,
    theme: &Theme,
    breakpoint: LayoutBreakpoint,
    cursor: Option<(u16, u16)>,
    hit_map: &HitMap,
) -> String {
    let w = buf.area.width;
    let h = buf.area.height;
    let mut out = String::with_capacity(usize::from(w) * usize::from(h) * 2);

    let _ = writeln!(
        out,
        "meta: size={w}x{h} breakpoint={breakpoint:?} mode={:?} selected_bg={} cursor_reversed={} emoji={} ambiguous_wide={}",
        theme.mode(),
        format_color(theme.selected_bg()),
        theme.uses_cursor_reversed(),
        theme.emoji_enabled(),
        theme.ambiguous_wide(),
    );
    match cursor {
        Some((cx, cy)) => {
            let _ = writeln!(out, "cursor: ({cx}, {cy})");
        }
        None => {
            let _ = writeln!(out, "cursor: none");
        }
    }

    let _ = writeln!(out, "rows:");
    for y in 0..h {
        let mut line = String::with_capacity(usize::from(w));
        for x in 0..w {
            let cell = &buf[(x, y)];
            if cell.diff_option != CellDiffOption::Skip {
                line.push_str(cell.symbol());
            }
        }
        let _ = writeln!(out, "{y:02} |{line}|");
    }

    let _ = writeln!(out, "style_runs:");
    for y in 0..h {
        let mut runs: Vec<(u16, u16, Style)> = Vec::new();
        let mut x = 0u16;
        while x < w {
            let style = buf[(x, y)].style();
            let start = x;
            while x < w && buf[(x, y)].style() == style {
                x += 1;
            }
            if !is_plain_default_style(style) {
                runs.push((start, x, style));
            }
        }
        if !runs.is_empty() {
            let _ = write!(out, "{y:02}:");
            for (s, e, st) in runs {
                let _ = write!(out, " [{s}..{e}:{}]", format_style_compact(st));
            }
            let _ = writeln!(out);
        }
    }

    let _ = writeln!(out, "hit_rects:");
    for hit in hit_map.entries() {
        let r = hit.rect;
        let _ = writeln!(
            out,
            "[{}, {}) x [{}, {}) {:?} -> {:?}",
            r.x,
            r.x + r.width,
            r.y,
            r.y + r.height,
            hit.layer,
            hit.target
        );
    }

    out
}

fn assert_named_snapshot(name: &str, content: &str) {
    insta::with_settings!({
        snapshot_path => "snapshots",
        prepend_module_to_snapshot => false,
    }, {
        insta::assert_snapshot!(name, content);
    });
}

// ---------------------------------------------------------------------------
// Theme presets matching `docs/design.md#golden-snapshots`
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
fn theme_input_preset(name: &str, emoji: bool) -> ThemeInput {
    match name {
        "dark_rgb" => ThemeInput {
            capabilities: HostCapabilities {
                appearance: TerminalAppearance::Dark {
                    background: RgbColor::new(0x1E, 0x1E, 0x2E),
                },
                color_depth: ColorDepth::TrueColor,
                interactive_tty: true,
                ..HostCapabilities::default()
            },
            bold_brightens_ansi: Some(false),
            ansi16_palette: None,
            ambiguous_wide: false,
            emoji,
        },
        "light_rgb" => ThemeInput {
            capabilities: HostCapabilities {
                appearance: TerminalAppearance::Light {
                    background: RgbColor::new(0xEF, 0xF1, 0xF5),
                },
                color_depth: ColorDepth::TrueColor,
                interactive_tty: true,
                ..HostCapabilities::default()
            },
            bold_brightens_ansi: Some(false),
            ansi16_palette: None,
            ambiguous_wide: false,
            emoji,
        },
        "no_color" => ThemeInput {
            capabilities: HostCapabilities {
                appearance: TerminalAppearance::Dark {
                    background: RgbColor::new(0x00, 0x00, 0x00),
                },
                color_depth: ColorDepth::NoColor,
                no_color: true,
                interactive_tty: true,
                ..HostCapabilities::default()
            },
            bold_brightens_ansi: Some(false),
            ansi16_palette: None,
            ambiguous_wide: false,
            emoji,
        },
        "dark_256" => ThemeInput {
            capabilities: HostCapabilities {
                appearance: TerminalAppearance::Dark {
                    background: RgbColor::new(0x1E, 0x1E, 0x2E),
                },
                color_depth: ColorDepth::Ansi256,
                interactive_tty: true,
                ..HostCapabilities::default()
            },
            bold_brightens_ansi: Some(false),
            ansi16_palette: None,
            ambiguous_wide: false,
            emoji,
        },
        "light_256" => ThemeInput {
            capabilities: HostCapabilities {
                appearance: TerminalAppearance::Light {
                    background: RgbColor::new(0xEF, 0xF1, 0xF5),
                },
                color_depth: ColorDepth::Ansi256,
                interactive_tty: true,
                ..HostCapabilities::default()
            },
            bold_brightens_ansi: Some(false),
            ansi16_palette: None,
            ambiguous_wide: false,
            emoji,
        },
        "dark_ansi16" => ThemeInput {
            capabilities: HostCapabilities {
                appearance: TerminalAppearance::Dark {
                    background: RgbColor::new(0x00, 0x00, 0x00),
                },
                color_depth: ColorDepth::Ansi16,
                interactive_tty: true,
                ..HostCapabilities::default()
            },
            bold_brightens_ansi: Some(true),
            ansi16_palette: Some(REFERENCE_ANSI16_PALETTE),
            ambiguous_wide: false,
            emoji,
        },
        "light_ansi16" => ThemeInput {
            capabilities: HostCapabilities {
                appearance: TerminalAppearance::Light {
                    background: RgbColor::new(0xFF, 0xFF, 0xFF),
                },
                color_depth: ColorDepth::Ansi16,
                interactive_tty: true,
                ..HostCapabilities::default()
            },
            bold_brightens_ansi: Some(true),
            ansi16_palette: Some(REFERENCE_ANSI16_PALETTE),
            ambiguous_wide: false,
            emoji,
        },
        "plain_ascii_wide" => ThemeInput {
            capabilities: HostCapabilities {
                appearance: TerminalAppearance::Unknown,
                color_depth: ColorDepth::NoColor,
                no_color: true,
                interactive_tty: true,
                ..HostCapabilities::default()
            },
            bold_brightens_ansi: None,
            ansi16_palette: None,
            ambiguous_wide: true,
            emoji: false,
        },
        _ => ThemeInput {
            capabilities: HostCapabilities::default(),
            bold_brightens_ansi: None,
            ansi16_palette: None,
            ambiguous_wide: false,
            emoji,
        },
    }
}

fn make_week_state(theme_name: &str, emoji: bool, snapshot: &DashboardSnapshot) -> UiState {
    let mut state = UiState::new(theme_input_preset(theme_name, emoji), TimeZone::UTC);
    state.sync_with_snapshot_at(snapshot, Instant::now());
    state.push_modal(ModalKind::Week(WeekModalState));
    state
}

fn render_week_frame(
    state: &mut UiState,
    snapshot: &DashboardSnapshot,
    width: u16,
    height: u16,
    now: Instant,
) -> (Buffer, String, Rect) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    let mut captured_buf = Buffer::empty(Rect::new(0, 0, width, height));
    let mut breakpoint = LayoutBreakpoint::TooSmall;
    let mut cursor = None;
    let mut frame_rect = Rect::default();

    terminal
        .draw(|frame| {
            let res = state.render_at(frame, snapshot, now);
            breakpoint = res.board.breakpoint;
            cursor = res.cursor;
            frame_rect = res.board.frame;
            captured_buf = frame.buffer_mut().clone();
        })
        .expect("render succeeds");
    state.dirty = false;

    for hit in state.hit_map.entries() {
        assert!(hit.rect.width > 0 && hit.rect.height > 0);
        assert!(hit.rect.x + hit.rect.width <= width);
        assert!(hit.rect.y + hit.rect.height <= height);
    }

    for y in 0..height {
        for x in 0..width {
            let cell = &captured_buf[(x, y)];
            let sym = cell.symbol();
            assert!(
                !sym.chars().any(char::is_control),
                "control character leaked at ({x},{y}): {sym:?}"
            );
            if cell.modifier.contains(Modifier::DIM) {
                assert!(
                    !sym.chars()
                        .any(|c| c.is_alphanumeric() || matches!(c, '▸' | '>' | '✓' | '✗' | '○')),
                    "DIM illegally applied to text/readiness/cursor {sym:?} at ({x},{y})"
                );
            }
            if state.theme.avoids_bold_on_ansi_low() && matches!(cell.fg, Color::Indexed(0..=7)) {
                assert!(
                    !cell.modifier.contains(Modifier::BOLD),
                    "BOLD illegally applied to low ANSI color {:?} at ({x},{y})",
                    cell.fg
                );
            }
        }
    }

    let serialized = serialize_frame(
        &captured_buf,
        &state.theme,
        breakpoint,
        cursor,
        &state.hit_map,
    );
    (captured_buf, serialized, frame_rect)
}

fn buffer_row_text(buf: &Buffer, y: u16) -> String {
    let mut line = String::with_capacity(usize::from(buf.area.width));
    for x in 0..buf.area.width {
        let cell = &buf[(x, y)];
        if cell.diff_option != CellDiffOption::Skip {
            line.push_str(cell.symbol());
        }
    }
    line
}

const fn key_press(code: CtKeyCode) -> KeyEvent {
    KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    }
}

const fn mouse_event(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn find_hit_rect<F>(hit_map: &HitMap, pred: F) -> Option<Rect>
where
    F: Fn(&HitTarget) -> bool,
{
    hit_map
        .entries()
        .iter()
        .rev()
        .find(|e| pred(&e.target))
        .map(|e| e.rect)
}

const fn rect_center(rect: Rect) -> (u16, u16) {
    (rect.x + rect.width / 2, rect.y + rect.height / 2)
}

// ---------------------------------------------------------------------------
// Fixture builders (strictly invented names)
// ---------------------------------------------------------------------------

fn demo_snapshot() -> DashboardSnapshot {
    (*DemoBackend::new().current_snapshot()).clone()
}

fn missing_samples_snapshot() -> DashboardSnapshot {
    let mut snap = demo_snapshot();
    snap.week.team_merged_counts = vec![
        ("WEB".to_owned(), 1),
        ("API".to_owned(), 1),
        ("KIT".to_owned(), 0),
    ];
    snap.week.merged_series = MetricSeriesSnapshot {
        samples: [None, Some(1), None, Some(2), None, None, Some(1), Some(2)],
        sample_size: 2,
        latest_display: Some("2".to_owned()),
        median_display: Some("1".to_owned()),
        trend: None,
    };
    snap.week.ready_to_merged_series = MetricSeriesSnapshot {
        samples: [
            None,
            Some(180),
            None,
            Some(240),
            None,
            None,
            Some(150),
            Some(195),
        ],
        sample_size: 2,
        latest_display: Some("3.3h".to_owned()),
        median_display: Some("3.3h".to_owned()),
        trend: None,
    };
    snap.week.first_human_review_series = MetricSeriesSnapshot {
        samples: [None, None, None, Some(60), None, None, None, None],
        sample_size: 0,
        latest_display: None,
        median_display: None,
        trend: None,
    };
    snap.week.rounds_series = MetricSeriesSnapshot {
        samples: [
            None,
            Some(10),
            None,
            Some(20),
            None,
            None,
            Some(10),
            Some(15),
        ],
        sample_size: 2,
        latest_display: Some("1.5".to_owned()),
        median_display: Some("1.5".to_owned()),
        trend: None,
    };
    snap.week.reviews_given_series = MetricSeriesSnapshot {
        samples: [None, None, Some(2), None, Some(1), None, Some(2), Some(2)],
        sample_size: 2,
        latest_display: Some("2".to_owned()),
        median_display: Some("2".to_owned()),
        trend: None,
    };
    snap.week.review_response_series = MetricSeriesSnapshot {
        samples: [None, None, None, None, None, None, None, None],
        sample_size: 0,
        latest_display: None,
        median_display: None,
        trend: None,
    };
    snap.week.handled_rounds = 2;
    snap.week.total_rounds = 3;
    snap.week.handled_prs = 1;
    snap.week.total_prs = 2;
    snap.week.interventions = 1;
    snap.week.stuck.clear();
    snap
}

fn first_backfill_snapshot() -> DashboardSnapshot {
    let mut snap = demo_snapshot();
    snap.week.backfill_state = BackfillState::Loading { estimated_secs: 18 };
    snap.week.team_merged_counts = vec![
        ("WEB".to_owned(), 0),
        ("API".to_owned(), 0),
        ("KIT".to_owned(), 0),
    ];
    let empty_series = MetricSeriesSnapshot {
        samples: [None; 8],
        sample_size: 0,
        latest_display: None,
        median_display: None,
        trend: None,
    };
    snap.week.merged_series = empty_series.clone();
    snap.week.ready_to_merged_series = empty_series.clone();
    snap.week.first_human_review_series = empty_series.clone();
    snap.week.rounds_series = empty_series.clone();
    snap.week.reviews_given_series = empty_series.clone();
    snap.week.review_response_series = empty_series;
    snap.week.handled_rounds = 0;
    snap.week.total_rounds = 0;
    snap.week.handled_prs = 0;
    snap.week.total_prs = 0;
    snap.week.interventions = 0;
    for share in &mut snap.week.provider_shares {
        share.rounds = 0;
        share.distinct_prs = 0;
    }
    snap.week.stuck.clear();
    snap
}

fn stuck_low_quota_snapshot() -> DashboardSnapshot {
    let mut snap = demo_snapshot();
    snap.week.backfill_state = BackfillState::DeferredLowQuota;
    snap.week.ready_to_merged_series.trend = Some(TrendDirection::Slower);
    snap.week.stuck.push(StuckPrSnapshot {
        pr_key: PrKey::new("acme", "design-kit", 88).expect("valid key"),
        title: "KIT-88  Unify button spacing tokens".to_owned(),
        idle_secs: 3 * 8 * 3600,
        waiting_summary: "Waiting for Aiko to re-review".to_owned(),
    });
    snap
}

fn reminder_snapshot() -> DashboardSnapshot {
    let mut snap = demo_snapshot();
    snap.report.reminder_due = true;
    snap
}

fn writing_snapshot() -> DashboardSnapshot {
    let mut snap = demo_snapshot();
    snap.report.status = ReportStatus::Writing;
    snap.report.can_open = false;
    snap.report.local_path = None;
    snap
}

fn saved_draft_snapshot() -> DashboardSnapshot {
    let mut snap = demo_snapshot();
    snap.report.status = ReportStatus::Draft;
    snap.report.local_path = Some(PathBuf::from("/demo/reports/2026-W51.md"));
    snap.report.can_open = true;
    snap
}

fn facts_fallback_snapshot() -> DashboardSnapshot {
    let mut snap = demo_snapshot();
    snap.report.status = ReportStatus::FactsOnly;
    snap.report.local_path = Some(PathBuf::from("/demo/reports/2026-W51.md"));
    snap.report.can_open = true;
    snap
}

fn review_required_snapshot() -> DashboardSnapshot {
    let mut snap = demo_snapshot();
    snap.report.status = ReportStatus::NeedsReview;
    snap.report.local_path = Some(PathBuf::from("/demo/reports/2026-W51-2.md"));
    snap.report.can_open = true;
    snap
}

fn pinned_auto_snapshot() -> DashboardSnapshot {
    let mut snap = demo_snapshot();
    snap.config.auto_exposure = Some(AutoExposureSnapshot {
        exposure_id: 7,
        newly_exposed_teams: vec!["WEB".to_owned(), "API".to_owned()],
        newly_exposed_repos: Vec::new(),
    });
    snap
}

// ---------------------------------------------------------------------------
// 1. Populated Week matrix: 4 sizes × Base (emoji on/off) + Indexed + Ambiguous-wide
// ---------------------------------------------------------------------------

#[test]
fn golden_week_populated_matrix() {
    let snap = demo_snapshot();
    let now = Instant::now();
    let sizes = [(120u16, 36u16), (80, 28), (42, 24), (38, 16)];

    for (w, h) in sizes {
        for theme_name in ["dark_rgb", "light_rgb", "no_color"] {
            for (emoji, emoji_tag) in [(true, "emoji_on"), (false, "emoji_off")] {
                let mut s = snap.clone();
                s.config.emoji = emoji;
                let mut st = make_week_state(theme_name, emoji, &s);
                let (_, rendered, _) = render_week_frame(&mut st, &s, w, h, now);
                let name = format!("week__populated__{w}x{h}__{theme_name}__{emoji_tag}");
                assert_named_snapshot(&name, &rendered);
            }
        }

        for theme_name in ["dark_256", "light_256", "dark_ansi16", "light_ansi16"] {
            let mut st = make_week_state(theme_name, true, &snap);
            let (_, rendered, _) = render_week_frame(&mut st, &snap, w, h, now);
            let name = format!("week__populated__{w}x{h}__{theme_name}__emoji_on");
            assert_named_snapshot(&name, &rendered);
        }

        // Ambiguous-wide ASCII mode: verify sparklines use `12345678` and arrows use `< >`.
        let mut ascii_snap = snap.clone();
        ascii_snap.config.emoji = false;
        let mut st = make_week_state("plain_ascii_wide", false, &ascii_snap);
        let (buf, rendered, _) = render_week_frame(&mut st, &ascii_snap, w, h, now);
        let full_text: String = (0..h)
            .map(|y| buffer_row_text(&buf, y))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !full_text.contains('\u{2581}')
                && !full_text.contains('\u{2588}')
                && !full_text.contains('\u{2019}')
                && !full_text.contains('\u{2190}'),
            "ambiguous_wide ASCII frame at {w}x{h} must substitute Unicode sparklines/apostrophes/arrows"
        );
        let name = format!("week__populated__{w}x{h}__plain_ascii_wide__emoji_off");
        assert_named_snapshot(&name, &rendered);
    }
}

// ---------------------------------------------------------------------------
// 2. All Week fixture states across 120×36, 80×28, 42×24, 38×16 + theme checks
// ---------------------------------------------------------------------------

#[test]
fn golden_week_all_states_matrix() {
    let now = Instant::now();
    let sizes = [(120u16, 36u16), (80, 28), (42, 24), (38, 16)];
    let states: Vec<(&str, DashboardSnapshot)> = vec![
        ("missing_samples", missing_samples_snapshot()),
        ("first_backfill", first_backfill_snapshot()),
        ("stuck", stuck_low_quota_snapshot()),
        ("reminder", reminder_snapshot()),
        ("writing", writing_snapshot()),
        ("saved_draft", saved_draft_snapshot()),
        ("facts_fallback", facts_fallback_snapshot()),
        ("review_required", review_required_snapshot()),
    ];

    for (state_name, snap) in &states {
        for (w, h) in sizes {
            let mut st = make_week_state("dark_rgb", true, snap);
            let (_, rendered, _) = render_week_frame(&mut st, snap, w, h, now);
            let name = format!("week__{state_name}__{w}x{h}__dark_rgb__emoji_on");
            assert_named_snapshot(&name, &rendered);
        }
    }

    // Extra Base + Indexed + Ambiguous-wide coverage on key states.
    for (state_name, snap) in [
        ("reminder", reminder_snapshot()),
        ("saved_draft", saved_draft_snapshot()),
        ("facts_fallback", facts_fallback_snapshot()),
        ("review_required", review_required_snapshot()),
    ] {
        for (w, h) in [(120u16, 36u16), (42, 24)] {
            for theme_name in ["light_rgb", "dark_ansi16"] {
                let mut st = make_week_state(theme_name, true, &snap);
                let (_, rendered, _) = render_week_frame(&mut st, &snap, w, h, now);
                let name = format!("week__{state_name}__{w}x{h}__{theme_name}__emoji_on");
                assert_named_snapshot(&name, &rendered);
            }
        }
    }

    // Missing samples in ambiguous-wide ASCII mode verifies `.` missing sparkline cells & `-` dash.
    let mut missing_ascii = missing_samples_snapshot();
    missing_ascii.config.emoji = false;
    for (w, h) in [(120u16, 36u16), (42, 24)] {
        let mut st = make_week_state("plain_ascii_wide", false, &missing_ascii);
        let (buf, rendered, _) = render_week_frame(&mut st, &missing_ascii, w, h, now);
        let text: String = (0..h)
            .map(|y| buffer_row_text(&buf, y))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains('.'),
            "missing samples ASCII sparkline must render '.' for None cells"
        );
        let name = format!("week__missing_samples__{w}x{h}__plain_ascii_wide__emoji_off");
        assert_named_snapshot(&name, &rendered);
    }
}

// ---------------------------------------------------------------------------
// 3. Pinned `finish = "auto"` warning above Week + both phone paging directions
// ---------------------------------------------------------------------------

#[test]
fn golden_week_pinned_auto_and_phone_paging() {
    let now = Instant::now();
    let snap = pinned_auto_snapshot();

    for (w, h) in [
        (120u16, 36u16),
        (80, 28),
        (42, 24),
        (38, 16),
        (70, 16),
        (110, 16),
    ] {
        let mut st = make_week_state("dark_rgb", true, &snap);
        let (buf, rendered, frame_rect) = render_week_frame(&mut st, &snap, w, h, now);
        // Pinned auto warning MUST remain strictly visible ABOVE the Week view (`y < frame_rect.y`).
        assert!(
            frame_rect.y > 0,
            "pinned finish=auto notice must reserve top rows above Week at {w}x{h}"
        );
        let notice_text: String = (0..frame_rect.y)
            .map(|y| buffer_row_text(&buf, y))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            notice_text.to_lowercase().contains("auto"),
            "pinned notice rows above Week at {w}x{h} must display finish=auto warning: {notice_text:?}"
        );
        let name = format!("week__pinned_auto__{w}x{h}__dark_rgb__emoji_on");
        assert_named_snapshot(&name, &rendered);
    }

    // Mid-scroll phone Week under pinned auto warning shows BOTH `▲ more` and `▼ more` active!
    // Use a multi-stuck saved-draft snapshot so even 42×24 (body height 15) spans 3 pages cleanly.
    let mut tall_pinned = pinned_auto_snapshot();
    tall_pinned.report.reminder_due = true;
    tall_pinned.report.status = ReportStatus::Draft;
    tall_pinned.report.local_path = Some(PathBuf::from("/demo/reports/2026-W51.md"));
    tall_pinned.report.can_open = true;
    for (num, code, waiting) in [
        (88, "KIT-88", "Waiting for Aiko to re-review"),
        (91, "KIT-91", "Waiting for Mina on design tokens"),
        (94, "KIT-94", "Checks waiting on build runner"),
        (96, "KIT-96", "Waiting for Jonas on dark palette"),
        (97, "KIT-97", "Waiting for Aiko on focus ring"),
        (98, "KIT-98", "Waiting for Mina on font scale"),
        (99, "KIT-99", "Checks retrying flaky lint"),
        (101, "KIT-101", "Waiting for Jonas on snapshot diff"),
        (102, "KIT-102", "Waiting for Mina to review spacing"),
    ] {
        tall_pinned.week.stuck.push(StuckPrSnapshot {
            pr_key: PrKey::new("acme", "design-kit", num).expect("valid key"),
            title: format!("{code}  Refine token grid"),
            idle_secs: 3 * 8 * 3600,
            waiting_summary: waiting.to_owned(),
        });
    }
    for (w, h) in [(38u16, 16u16), (42, 24)] {
        for (theme_name, emoji, emoji_tag) in [
            ("dark_rgb", true, "emoji_on"),
            ("no_color", false, "emoji_off"),
        ] {
            let mut s = tall_pinned.clone();
            s.config.emoji = emoji;
            let mut st = make_week_state(theme_name, emoji, &s);
            let _ = render_week_frame(&mut st, &s, w, h, now);
            let _ = st.handle_key_event_at(key_press(CtKeyCode::PageDown), &s, now);
            let (_, rendered, _) = render_week_frame(&mut st, &s, w, h, now);
            assert!(
                find_hit_rect(&st.hit_map, |t| matches!(t, HitTarget::ModalPageUp)).is_some(),
                "mid-scrolled phone Week at {w}x{h} must expose active ModalPageUp hit target"
            );
            assert!(
                find_hit_rect(&st.hit_map, |t| matches!(t, HitTarget::ModalPageDown)).is_some(),
                "mid-scrolled phone Week at {w}x{h} must expose active ModalPageDown hit target"
            );
            let name = format!("week__pinned_auto_paged_mid__{w}x{h}__{theme_name}__{emoji_tag}");
            assert_named_snapshot(&name, &rendered);
        }
    }
}

// ---------------------------------------------------------------------------
// 4. Semantic styling invariants: Good ONLY on Faster; reminder NEVER yellow
// ---------------------------------------------------------------------------

fn find_cell_x(buf: &Buffer, y: u16, needle: &str) -> Option<u16> {
    let mut text = String::new();
    let mut cell_xs = Vec::new();
    for x in 0..buf.area.width {
        let cell = &buf[(x, y)];
        if cell.diff_option != CellDiffOption::Skip {
            let byte_start = text.len();
            text.push_str(cell.symbol());
            cell_xs.push((byte_start, x));
        }
    }
    let byte_idx = text.find(needle)?;
    cell_xs
        .into_iter()
        .find(|(b, _)| *b == byte_idx)
        .map(|(_, x)| x)
}

#[test]
fn week_semantic_color_invariants_good_only_on_faster_and_reminder_never_yellow() {
    let now = Instant::now();
    let mut snap = stuck_low_quota_snapshot();
    snap.report.reminder_due = true;
    // `ready_to_merged` is Slower, `first_human_review` is Steady, `review_response` is Faster.
    let mut st = make_week_state("dark_rgb", true, &snap);
    let (buf, _, _) = render_week_frame(&mut st, &snap, 120, 36, now);

    let good_fg = st.theme.style(ThemeRole::Good).fg;
    let bad_fg = st.theme.style(ThemeRole::Bad).fg;
    let quiet_fg = st.theme.style(ThemeRole::Quiet).fg;
    let needs_you_fg = st.theme.style(ThemeRole::NeedsYou).fg;

    let mut checked_faster = false;
    let mut checked_steady = false;
    let mut checked_slower = false;
    let mut checked_reminder = false;

    for y in 0..36u16 {
        if let Some(x) = find_cell_x(&buf, y, "faster") {
            assert_eq!(
                buf[(x, y)].fg,
                good_fg.expect("good fg"),
                "faster must use Good"
            );
            checked_faster = true;
        }
        if let Some(x) = find_cell_x(&buf, y, "steady") {
            assert_eq!(
                buf[(x, y)].fg,
                quiet_fg.expect("quiet fg"),
                "steady must use Quiet, never Good"
            );
            assert_ne!(buf[(x, y)].fg, good_fg.expect("good fg"));
            checked_steady = true;
        }
        if let Some(x) = find_cell_x(&buf, y, "slower") {
            assert_eq!(
                buf[(x, y)].fg,
                bad_fg.expect("bad fg"),
                "slower must use Bad, never Good"
            );
            assert_ne!(buf[(x, y)].fg, good_fg.expect("good fg"));
            checked_slower = true;
        }
        if let Some(start) = find_cell_x(&buf, y, "Time to draft your weekly report.") {
            assert!(!checked_reminder, "show the report reminder only once");
            for dx in 0..33u16 {
                assert_ne!(
                    buf[(start + dx, y)].fg,
                    needs_you_fg.expect("needs you fg"),
                    "weekly report reminder text must NEVER use yellow/NeedsYou"
                );
            }
            checked_reminder = true;
        }
    }

    assert!(checked_faster, "expected at least one 'faster' trend label");
    assert!(checked_steady, "expected at least one 'steady' trend label");
    assert!(checked_slower, "expected at least one 'slower' trend label");
    assert!(checked_reminder, "expected weekly report reminder line");
}

// ---------------------------------------------------------------------------
// 5. Behavioral tests: Week open, navigation, report actions, hits, & DemoBackend
// ---------------------------------------------------------------------------

#[tokio::test]
async fn demo_backend_week_navigation_reminder_clearance_and_report_lifecycle() {
    let backend = DemoBackend::new();
    backend.set_report_reminder_due(true);
    assert!(backend.current_snapshot().report.reminder_due);
    assert_eq!(backend.current_snapshot().week.iso_week, DEMO_ISO_WEEK);
    assert!(!backend.current_snapshot().week.has_next_week);
    assert!(backend.current_snapshot().week.has_previous_week);

    // 1. Visiting Week via `LoadWeek { iso_week: None }` clears the weekly report reminder.
    let outcome = backend
        .dispatch(UserAction::LoadWeek { iso_week: None })
        .await
        .expect("LoadWeek succeeds");
    assert!(matches!(outcome, ActionOutcome::Accepted { .. }));
    assert!(!backend.current_snapshot().report.reminder_due);

    // 2. Switching to an older week (`2026-W50`) updates metrics and enables `has_next_week`.
    let outcome = backend
        .dispatch(UserAction::LoadWeek {
            iso_week: Some("2026-W50".to_owned()),
        })
        .await
        .expect("LoadWeek W50 succeeds");
    assert!(matches!(outcome, ActionOutcome::Accepted { .. }));
    let w50 = backend.current_snapshot();
    assert_eq!(w50.week.iso_week, "2026-W50");
    assert!(w50.week.has_next_week);
    assert!(w50.week.has_previous_week);
    assert_eq!(w50.week.merged_series.latest_display.as_deref(), Some("3"));

    // 3. Switching to a future week (`2026-W52`) is refused cleanly.
    let future = backend
        .dispatch(UserAction::LoadWeek {
            iso_week: Some("2026-W52".to_owned()),
        })
        .await
        .expect("LoadWeek future returns refused");
    assert!(matches!(future, ActionOutcome::Refused { .. }));

    // 4. Return to current week (`2026-W51`) and write report -> updates snapshot & opens cleanly.
    let _ = backend
        .dispatch(UserAction::LoadWeek {
            iso_week: Some(DEMO_ISO_WEEK.to_owned()),
        })
        .await
        .expect("return to W51");
    backend.set_report_reminder_due(true);
    let written = backend
        .dispatch(UserAction::WriteReport {
            iso_week: DEMO_ISO_WEEK.to_owned(),
        })
        .await
        .expect("WriteReport succeeds");
    assert!(matches!(written, ActionOutcome::Accepted { .. }));
    let after_write = backend.current_snapshot();
    assert_eq!(after_write.report.status, ReportStatus::FactsOnly);
    assert!(after_write.report.can_open);
    assert!(!after_write.report.reminder_due);
    assert!(
        after_write.report.local_path.is_none(),
        "in-memory DemoBackend must never fabricate a nonexistent filesystem path"
    );

    let opened = backend
        .dispatch(UserAction::OpenReport {
            iso_week: DEMO_ISO_WEEK.to_owned(),
            path: PathBuf::new(),
        })
        .await
        .expect("OpenReport succeeds");
    assert!(matches!(
        opened,
        ActionOutcome::Accepted { .. } | ActionOutcome::FocusedExternal { .. }
    ));
}

#[test]
#[allow(clippy::too_many_lines)]
fn week_keyboard_and_pointer_interactions_desktop_and_phone() {
    let t0 = Instant::now();
    let snap = saved_draft_snapshot();

    // 1. Entering Week from board via `w` opens Week modal AND dispatches `LoadWeek { None }`.
    let mut st = UiState::new(theme_input_preset("dark_rgb", true), TimeZone::UTC);
    st.sync_with_snapshot_at(&snap, t0);
    let open_eff = st.handle_key_event_at(key_press(CtKeyCode::Char('w')), &snap, t0);
    assert_eq!(
        open_eff,
        Some(PendingEffect::Dispatch(UserAction::LoadWeek {
            iso_week: None,
        }))
    );
    assert!(matches!(
        st.modal_stack.last().map(|f| &f.kind),
        Some(ModalKind::Week(_))
    ));

    // 2. Render desktop 120×36 and verify `←`, `r`, `Enter`, `o`, `?`, and pointer hits.
    let _ = render_week_frame(&mut st, &snap, 120, 36, t0);
    assert_eq!(
        st.handle_key_event_at(key_press(CtKeyCode::Left), &snap, t0),
        Some(PendingEffect::Dispatch(UserAction::LoadWeek {
            iso_week: Some("2026-W50".to_owned()),
        }))
    );
    assert_eq!(
        st.handle_key_event_at(key_press(CtKeyCode::Char('r')), &snap, t0),
        Some(PendingEffect::Dispatch(UserAction::WriteReport {
            iso_week: DEMO_ISO_WEEK.to_owned(),
        }))
    );
    assert_eq!(
        st.handle_key_event_at(key_press(CtKeyCode::Enter), &snap, t0),
        Some(PendingEffect::Dispatch(UserAction::WriteReport {
            iso_week: DEMO_ISO_WEEK.to_owned(),
        }))
    );
    assert_eq!(
        st.handle_key_event_at(key_press(CtKeyCode::Char('o')), &snap, t0),
        Some(PendingEffect::Dispatch(UserAction::OpenReport {
            iso_week: DEMO_ISO_WEEK.to_owned(),
            path: PathBuf::from("/demo/reports/2026-W51.md"),
        }))
    );

    // 3. Pressing `?` inside Week opens `Help · week`, and `Esc` returns cleanly to Week.
    let _ = st.handle_key_event_at(key_press(CtKeyCode::Char('?')), &snap, t0);
    assert!(matches!(
        st.modal_stack.last().map(|f| &f.kind),
        Some(ModalKind::Help(h)) if h.origin_label.eq_ignore_ascii_case("week")
    ));
    let _ = st.handle_key_event_at(key_press(CtKeyCode::Esc), &snap, t0);
    assert!(matches!(
        st.modal_stack.last().map(|f| &f.kind),
        Some(ModalKind::Week(_))
    ));

    // 4. Click `WeekOlder`, `WeekWriteReport`, and `WeekOpenReport` after stability guard.
    let t_ready = t0 + POINTER_STABILITY_GUARD + Duration::from_millis(50);
    let older_rect = find_hit_rect(&st.hit_map, |t| matches!(t, HitTarget::WeekOlder))
        .expect("WeekOlder hit rect on desktop");
    let (ox, oy) = rect_center(older_rect);
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Down(MouseButton::Left), ox, oy),
        &snap,
        t_ready,
    );
    assert_eq!(
        st.handle_mouse_event_at(
            mouse_event(MouseEventKind::Up(MouseButton::Left), ox, oy),
            &snap,
            t_ready
        ),
        Some(PendingEffect::Dispatch(UserAction::LoadWeek {
            iso_week: Some("2026-W50".to_owned()),
        }))
    );

    let write_rect = find_hit_rect(&st.hit_map, |t| matches!(t, HitTarget::WeekWriteReport))
        .expect("WeekWriteReport hit rect on desktop");
    let (wx, wy) = rect_center(write_rect);
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Down(MouseButton::Left), wx, wy),
        &snap,
        t_ready,
    );
    assert_eq!(
        st.handle_mouse_event_at(
            mouse_event(MouseEventKind::Up(MouseButton::Left), wx, wy),
            &snap,
            t_ready
        ),
        Some(PendingEffect::Dispatch(UserAction::WriteReport {
            iso_week: DEMO_ISO_WEEK.to_owned(),
        }))
    );

    let open_rect = find_hit_rect(&st.hit_map, |t| matches!(t, HitTarget::WeekOpenReport))
        .expect("WeekOpenReport hit rect on desktop");
    let (px, py) = rect_center(open_rect);
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Down(MouseButton::Left), px, py),
        &snap,
        t_ready,
    );
    assert_eq!(
        st.handle_mouse_event_at(
            mouse_event(MouseEventKind::Up(MouseButton::Left), px, py),
            &snap,
            t_ready
        ),
        Some(PendingEffect::Dispatch(UserAction::OpenReport {
            iso_week: DEMO_ISO_WEEK.to_owned(),
            path: PathBuf::from("/demo/reports/2026-W51.md"),
        }))
    );

    // 5. While `ReportStatus::Writing`, `r`/`Enter` must NOT dispatch duplicate `WriteReport`
    //    and `WeekWriteReport` hit target is absent.
    let writing = writing_snapshot();
    let _ = render_week_frame(&mut st, &writing, 120, 36, t_ready);
    assert!(
        find_hit_rect(&st.hit_map, |t| matches!(t, HitTarget::WeekWriteReport)).is_none(),
        "WeekWriteReport must be disabled while Writing"
    );
    assert!(
        st.handle_key_event_at(key_press(CtKeyCode::Char('r')), &writing, t_ready)
            .is_none()
    );
    assert!(
        st.handle_key_event_at(key_press(CtKeyCode::Char('o')), &writing, t_ready)
            .is_none(),
        "OpenReport must not dispatch when can_open is false"
    );

    // 6. Phone 38×16 tap paging (`ModalPageDown` -> `ModalPageUp`) and `ModalBack`.
    let mut phone_st = make_week_state("dark_rgb", true, &snap);
    let _ = render_week_frame(&mut phone_st, &snap, 38, 16, t0);
    let down_rect = find_hit_rect(&phone_st.hit_map, |t| matches!(t, HitTarget::ModalPageDown))
        .expect("ModalPageDown hit rect on overflowing 38x16 phone Week");
    let (dx, dy) = rect_center(down_rect);
    let _ = phone_st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Down(MouseButton::Left), dx, dy),
        &snap,
        t_ready,
    );
    let _ = phone_st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Up(MouseButton::Left), dx, dy),
        &snap,
        t_ready,
    );
    let _ = render_week_frame(&mut phone_st, &snap, 38, 16, t_ready);
    assert!(
        find_hit_rect(&phone_st.hit_map, |t| matches!(t, HitTarget::ModalPageUp)).is_some(),
        "tapping ModalPageDown must reveal ModalPageUp on phone Week"
    );

    // Tapping `ModalBack` pops Week and returns to the board.
    let t_back = t_ready + POINTER_STABILITY_GUARD + Duration::from_millis(50);
    let back_rect = find_hit_rect(&phone_st.hit_map, |t| matches!(t, HitTarget::ModalBack))
        .expect("ModalBack hit rect on phone Week");
    let (bx, by) = rect_center(back_rect);
    let _ = phone_st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Down(MouseButton::Left), bx, by),
        &snap,
        t_back,
    );
    let _ = phone_st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Up(MouseButton::Left), bx, by),
        &snap,
        t_back,
    );
    assert!(phone_st.modal_stack.is_empty(), "ModalBack must close Week");
}

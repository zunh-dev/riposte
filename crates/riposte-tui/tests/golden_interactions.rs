//! Golden snapshot matrix and automated input-effect verification for interactive dialogs,
//! no-accidents invariants, full phone sheets, motion/feedback timers, and verified-host `OSC 8`
//! links (`#15`, `docs/design.md`).
//!
//! Uses strictly invented names (`acme/web-app`, `acme/api`, `acme/design-kit`, teams `WEB`,
//! `API`, `KIT`, people Mina, Jonas, Aiko) and deterministic paused Tokio clocks.

#![allow(clippy::expect_used)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::event::{
    Event, KeyCode as CtKeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MouseButton,
    MouseEvent, MouseEventKind,
};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use riposte_app::agent::{
    AgentCapabilities, AttachOutcome, ProviderReadiness, ProviderReadinessState, SessionTarget,
};
use riposte_app::backend::{
    ActionOutcome, AutoExposureSnapshot, BackendError, ConfigReloadErrorSnapshot,
    DashboardSnapshot, UiBackend, UserAction,
};
use riposte_app::config::{KeyAction, KeyCode, Keymap};
use riposte_app::demo::{DEMO_FROZEN_EPOCH_SECS, DEMO_HOLD_SHA, DemoBackend};
use riposte_app::host::{
    ColorDepth, HostCapabilities, RecordingHost, RgbColor, TerminalAppearance,
};
use riposte_app::program::{
    BoxFuture, ProgramError, ProgramOutput, ProgramRunner, ProgramSpec, ProgramStream,
};
use riposte_app::store::HoldDecision;
use riposte_core::agent::{
    AgentProvider, HoldActionKind, HoldVerification, MergeMethod, MergePlan, QuestionAnswer,
    QuestionOption, QuestionRecord, QuestionState, SessionSignal, StaleReason, WorkflowKind,
};
use riposte_core::board::AttentionGroup;
use riposte_core::pull::PrKey;
use riposte_tui::app::{EventSource, PendingEffect, TuiApp, UiState};
use riposte_tui::interaction::{
    FEEDBACK_BANNER_DURATION, MOTION_HIGHLIGHT_DURATION, ModalKind, POINTER_STABILITY_GUARD,
    QUIT_FLUSH_TIMEOUT,
};
use riposte_tui::terminal::{TerminalGuard, TerminalOps};
use riposte_tui::theme::{Theme, ThemeInput};
use riposte_tui::views::{HitMap, HitTarget, LayoutBreakpoint, PhoneSurface};
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const ALT_SHA: &str = "9a4e1c07d2f8b651c3094a2e7810f3c5b4d2e891";

// ---------------------------------------------------------------------------
// Structured golden snapshot serializer & global style/bounds invariants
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

fn dark_caps() -> HostCapabilities {
    HostCapabilities {
        appearance: TerminalAppearance::Dark {
            background: RgbColor::new(0x1E, 0x1E, 0x2E),
        },
        color_depth: ColorDepth::TrueColor,
        interactive_tty: true,
        ..HostCapabilities::default()
    }
}

fn light_caps() -> HostCapabilities {
    HostCapabilities {
        appearance: TerminalAppearance::Light {
            background: RgbColor::new(0xEF, 0xF1, 0xF5),
        },
        color_depth: ColorDepth::TrueColor,
        interactive_tty: true,
        ..HostCapabilities::default()
    }
}

fn no_color_caps() -> HostCapabilities {
    HostCapabilities {
        appearance: TerminalAppearance::Dark {
            background: RgbColor::new(0x00, 0x00, 0x00),
        },
        color_depth: ColorDepth::NoColor,
        no_color: true,
        interactive_tty: true,
        ..HostCapabilities::default()
    }
}

fn make_state(caps: HostCapabilities, emoji: bool) -> UiState {
    UiState::new(ThemeInput::from_capabilities(caps, emoji), TimeZone::UTC)
}

fn render_state_frame(
    state: &mut UiState,
    snapshot: &DashboardSnapshot,
    width: u16,
    height: u16,
    now: Instant,
) -> (Buffer, String) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    let mut captured_buf = Buffer::empty(Rect::new(0, 0, width, height));
    let mut breakpoint = LayoutBreakpoint::TooSmall;
    let mut cursor = None;

    terminal
        .draw(|frame| {
            let res = state.render_at(frame, snapshot, now);
            breakpoint = res.board.breakpoint;
            cursor = res.cursor;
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
    (captured_buf, serialized)
}

fn buffer_text(buf: &Buffer) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            if cell.diff_option != CellDiffOption::Skip {
                out.push_str(cell.symbol());
            }
        }
        out.push('\n');
    }
    out
}

const fn key_press(code: CtKeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

const fn key_repeat(code: CtKeyCode) -> KeyEvent {
    KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Repeat,
        state: KeyEventState::NONE,
    }
}

const fn key_release(code: CtKeyCode) -> KeyEvent {
    KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Release,
        state: KeyEventState::NONE,
    }
}

const fn mouse_event(kind: MouseEventKind, col: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn demo_snapshot() -> DashboardSnapshot {
    (*DemoBackend::new().current_snapshot()).clone()
}

fn pr_key(owner: &str, repo: &str, number: u64) -> PrKey {
    PrKey::new(owner, repo, number).expect("valid invented PrKey")
}

fn find_hit_rect<F>(hit_map: &HitMap, pred: F) -> Option<Rect>
where
    F: Fn(&HitTarget) -> bool,
{
    hit_map
        .entries()
        .iter()
        .rev()
        .find(|h| pred(&h.target))
        .map(|h| h.rect)
}

const fn rect_center(rect: Rect) -> (u16, u16) {
    (rect.x + rect.width / 2, rect.y + rect.height / 2)
}

fn type_str(state: &mut UiState, snap: &DashboardSnapshot, text: &str, now: Instant) {
    for ch in text.chars() {
        let _ = state.handle_key_event_at(key_press(CtKeyCode::Char(ch)), snap, now);
    }
}

fn make_demo_question_with_options(option_count: usize) -> (DashboardSnapshot, PrKey) {
    let mut snap = demo_snapshot();
    let k = pr_key("acme", "api", 121);
    let detail = snap.pr_details.get_mut(&k).expect("acme/api#121 detail");
    let session_id = detail.session.as_ref().map_or_else(
        || "demo-sess-api121".to_owned(),
        |s| s.session.session_id.clone(),
    );
    let mut options = vec![
        QuestionOption {
            id: "opt-keep".to_owned(),
            label: "Keep the existing retry header".to_owned(),
            explanation: Some("Matches current mobile client expectations.".to_owned()),
            recommended: true,
        },
        QuestionOption {
            id: "opt-drop".to_owned(),
            label: "Drop header and bump version".to_owned(),
            explanation: Some("Cleaner API, needs follow-up in acme/web-app.".to_owned()),
            recommended: false,
        },
        QuestionOption {
            id: "opt-dual".to_owned(),
            label: "Send both headers during rollout".to_owned(),
            explanation: Some("Safe migration window until next sprint.".to_owned()),
            recommended: false,
        },
        QuestionOption {
            id: "opt-defer".to_owned(),
            label: "Split header cleanup into a separate PR".to_owned(),
            explanation: Some("Keeps this diff focused on rate-limit recovery.".to_owned()),
            recommended: false,
        },
    ];
    options.truncate(option_count);
    detail.open_question = Some(QuestionRecord {
        id: "q-api121-1".to_owned(),
        revision: 1,
        session_id,
        pr_key: k.clone(),
        prompt: "Keep the legacy Retry-After header for mobile clients?".to_owned(),
        context: Some(
            "Mina asked whether older acme/web-app clients still parse Retry-After on 429 responses."
                .to_owned(),
        ),
        options,
        independent_work: Some("Codex is testing backoff jitter while waiting.".to_owned()),
        state: QuestionState::Open,
        answer: None,
        created_at: Timestamp::from_second(DEMO_FROZEN_EPOCH_SECS - 300).expect("ts"),
    });
    (snap, k)
}

fn make_long_auto_exposure(exposure_id: u64) -> AutoExposureSnapshot {
    AutoExposureSnapshot {
        exposure_id,
        newly_exposed_teams: vec![
            "WEB".to_owned(),
            "API".to_owned(),
            "KIT".to_owned(),
            "CORE".to_owned(),
            "DOCS".to_owned(),
            "MOBILE".to_owned(),
            "DATA".to_owned(),
            "INFRA".to_owned(),
        ],
        newly_exposed_repos: vec![
            "acme/web-app".to_owned(),
            "acme/api".to_owned(),
            "acme/design-kit".to_owned(),
            "acme/web-worker".to_owned(),
            "acme/api-gateway".to_owned(),
            "acme/design-tokens".to_owned(),
            "acme/mobile-shell".to_owned(),
            "acme/docs-site".to_owned(),
            "acme/data-sync".to_owned(),
            "acme/infra-charts".to_owned(),
            "acme/cli-tools".to_owned(),
            "acme/sdk-rust".to_owned(),
        ],
    }
}

// ---------------------------------------------------------------------------
// 1. Golden Snapshot Matrix — Question (2-opt, 4-opt, reply, settled, prompts)
// ---------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
#[allow(clippy::too_many_lines)]
async fn golden_question_dialog_matrix() {
    let now = Instant::now();

    // 2-option Question across desktop 120x36 (dark_rgb, light_rgb, no_color), 80x28, phone 42x24.
    let (snap2, k) = make_demo_question_with_options(2);
    for (theme_name, caps, w, h) in [
        ("120x36__dark_rgb", dark_caps(), 120u16, 36u16),
        ("120x36__light_rgb", light_caps(), 120, 36),
        ("120x36__no_color", no_color_caps(), 120, 36),
        ("80x28__dark_rgb", dark_caps(), 80, 28),
        ("42x24__dark_rgb", dark_caps(), 42, 24),
    ] {
        let mut st = make_state(caps, true);
        st.sync_with_snapshot_at(&snap2, now);
        st.selected_pr = Some(k.clone());
        st.open_question_for_selected(&snap2, now);
        let (_, frame) = render_state_frame(&mut st, &snap2, w, h, now);
        assert_named_snapshot(&format!("question__2opt__{theme_name}"), &frame);
    }

    // 4-option Question (desktop 120x36 + phone 42x24).
    let (snap4, k4) = make_demo_question_with_options(4);
    for (label, w, h) in [("120x36", 120u16, 36u16), ("42x24", 42, 24)] {
        let mut st = make_state(dark_caps(), true);
        st.sync_with_snapshot_at(&snap4, now);
        st.selected_pr = Some(k4.clone());
        st.open_question_for_selected(&snap4, now);
        let (_, frame) = render_state_frame(&mut st, &snap4, w, h, now);
        assert_named_snapshot(&format!("question__4opt__{label}__dark_rgb"), &frame);
    }

    // Editing reply (inline desktop 120x36 + dedicated Write reply phone sheet 42x24).
    for (label, w, h) in [("120x36", 120u16, 36u16), ("42x24", 42, 24)] {
        let mut st = make_state(dark_caps(), true);
        st.sync_with_snapshot_at(&snap2, now);
        st.selected_pr = Some(k.clone());
        let _ = render_state_frame(&mut st, &snap2, w, h, now);
        st.open_question_for_selected(&snap2, now);
        let _ = st.handle_key_event_at(key_press(CtKeyCode::Char('r')), &snap2, now);
        type_str(&mut st, &snap2, "Keep header for this sprint", now);
        let (buf, frame) = render_state_frame(&mut st, &snap2, w, h, now);
        assert!(
            st.last_cursor.is_some(),
            "editor must report active caret position"
        );
        assert!(buffer_text(&buf).contains("Keep header for this sprint"));
        assert_named_snapshot(
            &format!("question__editing_reply__{label}__dark_rgb"),
            &frame,
        );
    }

    // Settled question (answered while modal stays open!).
    let mut st = make_state(dark_caps(), true);
    st.sync_with_snapshot_at(&snap2, now);
    st.selected_pr = Some(k.clone());
    st.open_question_for_selected(&snap2, now);
    let mut settled_snap = snap2.clone();
    if let Some(q) = settled_snap
        .pr_details
        .get_mut(&k)
        .and_then(|d| d.open_question.as_mut())
    {
        q.state = QuestionState::Answered;
        q.answer = Some(QuestionAnswer::Delegated);
    }
    st.sync_with_snapshot_at(&settled_snap, now);
    let (buf, frame) = render_state_frame(&mut st, &settled_snap, 120, 36, now);
    assert!(buffer_text(&buf).contains("Already answered. Close to return."));
    assert_named_snapshot("question__settled__120x36__dark_rgb", &frame);

    // Permission prompt, Sign-in prompt, and Stopped session (Open agent ONLY).
    let signal_ts = Timestamp::from_second(DEMO_FROZEN_EPOCH_SECS - 120).expect("ts");
    for (variant, signal, sizes) in [
        (
            "permission",
            SessionSignal::PermissionRequired {
                provider: AgentProvider::Codex,
                since: signal_ts,
            },
            vec![("120x36", 120u16, 36u16), ("42x24", 42, 24)],
        ),
        (
            "signin",
            SessionSignal::SignInRequired {
                provider: AgentProvider::Codex,
                since: signal_ts,
            },
            vec![("120x36", 120u16, 36u16)],
        ),
        (
            "stopped",
            SessionSignal::Stopped {
                provider: AgentProvider::Codex,
                since: signal_ts,
            },
            vec![("120x36", 120u16, 36u16)],
        ),
    ] {
        let mut psnap = snap2.clone();
        if let Some(sess) = psnap
            .pr_details
            .get_mut(&k)
            .and_then(|d| d.session.as_mut())
        {
            sess.signal = signal;
        }
        for (sz, w, h) in sizes {
            let mut pst = make_state(dark_caps(), true);
            pst.sync_with_snapshot_at(&psnap, now);
            pst.selected_pr = Some(k.clone());
            pst.open_question_for_selected(&psnap, now);
            let (_, frame) = render_state_frame(&mut pst, &psnap, w, h, now);
            assert!(
                pst.hit_map
                    .entries()
                    .iter()
                    .any(|hit| matches!(hit.target, HitTarget::ModalOpenAgent { .. })),
                "{variant} must expose Open agent"
            );
            assert!(
                !pst.hit_map.entries().iter().any(|hit| matches!(
                    hit.target,
                    HitTarget::ModalOption { .. } | HitTarget::ModalReply
                )),
                "{variant} must expose ONLY Open agent (no choices or reply)"
            );
            assert_named_snapshot(&format!("question__{variant}__{sz}__dark_rgb"), &frame);
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Golden Snapshot Matrix — Go ahead (merge, approve, flèche, stale, lag, phone)
// ---------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
#[allow(clippy::too_many_lines)]
async fn golden_go_ahead_dialog_matrix() {
    let now = Instant::now();
    let base_snap = demo_snapshot();
    let k = pr_key("acme", "web-app", 95);

    // 2a. Merge confirmation (120x36, 80x28, phone 42x24 single-line 40-char SHA, phone 38x16 wrapped SHA + scrolled).
    let mut merge_snap = base_snap.clone();
    if let Some(hold) = merge_snap
        .pr_details
        .get_mut(&k)
        .and_then(|d| d.open_hold.as_mut())
    {
        hold.action_kind = HoldActionKind::Merge;
        hold.review_lines.clear();
        hold.merge_plan = Some(MergePlan {
            method: MergeMethod::Squash,
            base_branch: "main".to_owned(),
            summary: Some("Squash 3 commits onto main and delete branch.".to_owned()),
        });
        hold.impact = Some("Squashes 3 commits into main".to_owned());
    }

    for (label, w, h) in [
        ("120x36", 120u16, 36u16),
        ("80x28", 80, 28),
        ("42x24", 42, 24),
        ("38x16", 38, 16),
    ] {
        let mut st = make_state(dark_caps(), true);
        st.sync_with_snapshot_at(&merge_snap, now);
        st.selected_pr = Some(k.clone());
        st.open_go_ahead_for_selected(&merge_snap, now);
        let (buf, frame) = render_state_frame(&mut st, &merge_snap, w, h, now);
        if w == 42 {
            // Exact 1-line full 40-char SHA at 42 columns!
            assert!(
                buffer_text(&buf).contains(DEMO_HOLD_SHA),
                "42-column phone Go ahead must fit 40-char SHA on one unbroken line"
            );
        }
        assert_named_snapshot(&format!("go_ahead__merge__{label}__dark_rgb"), &frame);

        if w == 38 && h == 16 {
            // Page down to the very end so Confirm go ahead becomes enabled!
            let mut guard = 0;
            while find_hit_rect(&st.hit_map, |t| {
                matches!(t, HitTarget::ModalConfirmGoAhead { .. })
            })
            .is_none()
                && guard < 8
            {
                let _ = st.handle_key_event_at(key_press(CtKeyCode::PageDown), &merge_snap, now);
                let _ = render_state_frame(&mut st, &merge_snap, w, h, now);
                guard += 1;
            }
            let (_, scrolled_frame) = render_state_frame(&mut st, &merge_snap, w, h, now);
            assert!(
                find_hit_rect(&st.hit_map, |t| {
                    matches!(t, HitTarget::ModalConfirmGoAhead { .. })
                })
                .is_some(),
                "38x16 scrolled phone Go ahead must enable Confirm go ahead at the bottom"
            );
            assert_named_snapshot("go_ahead__merge__38x16_scrolled__dark_rgb", &scrolled_frame);
        }
    }

    // 2b. Approval confirmation (full unellipsized Review to post).
    let mut approve_snap = base_snap.clone();
    if let Some(hold) = approve_snap
        .pr_details
        .get_mut(&k)
        .and_then(|d| d.open_hold.as_mut())
    {
        hold.action_kind = HoldActionKind::Approve;
        hold.merge_plan = None;
        hold.impact = Some("Posts your approval review without merging".to_owned());
        hold.review_lines = vec![
            "Looks great — month boundary logic handles leap years cleanly.".to_owned(),
            "Verified billing timezone fixtures in acme/web-app with Mina.".to_owned(),
        ];
    }
    let mut st = make_state(dark_caps(), true);
    st.sync_with_snapshot_at(&approve_snap, now);
    st.selected_pr = Some(k.clone());
    st.open_go_ahead_for_selected(&approve_snap, now);
    let (buf, frame) = render_state_frame(&mut st, &approve_snap, 120, 36, now);
    let approve_txt = buffer_text(&buf);
    assert!(approve_txt.contains("Review to post"));
    assert!(approve_txt.contains("leap years") && approve_txt.contains("cleanly."));
    assert_named_snapshot("go_ahead__approve__120x36__dark_rgb", &frame);

    // 2c. Flèche combined approval + merge (BOTH Review to post AND Merge plan!).
    let mut fleche_snap = base_snap;
    if let Some(hold) = fleche_snap
        .pr_details
        .get_mut(&k)
        .and_then(|d| d.open_hold.as_mut())
    {
        hold.action_kind = HoldActionKind::ApproveAndMerge;
        hold.impact = Some("Approves as you and squashes onto main".to_owned());
        hold.review_lines = vec![
            "Dependency bump passes all checks and changelog has zero breaking changes.".to_owned(),
        ];
        hold.merge_plan = Some(MergePlan {
            method: MergeMethod::Squash,
            base_branch: "main".to_owned(),
            summary: Some("Squash bot update commit and auto-delete source branch.".to_owned()),
        });
    }
    for (label, w, h) in [("120x36", 120u16, 36u16), ("42x24", 42, 24)] {
        let mut fst = make_state(dark_caps(), true);
        fst.sync_with_snapshot_at(&fleche_snap, now);
        fst.selected_pr = Some(k.clone());
        fst.open_go_ahead_for_selected(&fleche_snap, now);
        let (buf, frame) = render_state_frame(&mut fst, &fleche_snap, w, h, now);
        let txt = buffer_text(&buf);
        assert!(txt.contains("Review to post"));
        assert!(txt.contains("Squash"));
        assert_named_snapshot(
            &format!("go_ahead__fleche_combined__{label}__dark_rgb"),
            &frame,
        );
    }

    // 2d. Stale SHA, Changed Checks, Changed Reviews (frozen, no Confirm hit).
    for (variant, stale_reason, expected_phrase) in [
        (
            "stale_sha",
            StaleReason::NewCommit {
                latest_head_sha: Some(ALT_SHA.to_owned()),
            },
            "New commit. Nothing sent.",
        ),
        (
            "changed_checks",
            StaleReason::ChecksChanged,
            "Checks changed. Nothing sent.",
        ),
        (
            "changed_reviews",
            StaleReason::ReviewsChanged,
            "Reviews changed. Nothing sent.",
        ),
    ] {
        let mut ssnap = merge_snap.clone();
        if let Some(d) = ssnap.pr_details.get_mut(&k) {
            d.hold_verification = Some(HoldVerification::Superseded {
                reason: stale_reason,
            });
        }
        let mut sst = make_state(dark_caps(), true);
        sst.sync_with_snapshot_at(&ssnap, now);
        sst.selected_pr = Some(k.clone());
        sst.open_go_ahead_for_selected(&ssnap, now);
        let (buf, frame) = render_state_frame(&mut sst, &ssnap, 120, 36, now);
        let txt = buffer_text(&buf);
        assert!(txt.contains(expected_phrase));
        assert!(
            find_hit_rect(&sst.hit_map, |t| {
                matches!(t, HitTarget::ModalConfirmGoAhead { .. })
            })
            .is_none(),
            "{variant} must disable Confirm go ahead"
        );
        if variant == "stale_sha" {
            assert!(txt.contains(ALT_SHA));
            assert!(txt.contains("Evidence above applies only to the old commit."));
        }
        assert_named_snapshot(&format!("go_ahead__{variant}__120x36__dark_rgb"), &frame);
    }

    // 2e. CacheLag, Offline, MissingEvidence (confirmation disabled with clear reason).
    for (variant, verification, expected_phrase) in [
        (
            "cache_lag",
            HoldVerification::CacheLag,
            "Latest checks and approvals are still loading",
        ),
        (
            "offline",
            HoldVerification::Offline,
            "Offline. Cannot verify commit.",
        ),
        (
            "missing_evidence",
            HoldVerification::MissingEvidence,
            "Readiness evidence incomplete.",
        ),
    ] {
        let mut vsnap = merge_snap.clone();
        if let Some(d) = vsnap.pr_details.get_mut(&k) {
            d.hold_verification = Some(verification.clone());
            if let Some(h) = &mut d.open_hold {
                h.verification = verification;
            }
        }
        let mut vst = make_state(dark_caps(), true);
        vst.sync_with_snapshot_at(&vsnap, now);
        vst.selected_pr = Some(k.clone());
        vst.open_go_ahead_for_selected(&vsnap, now);
        let (buf, frame) = render_state_frame(&mut vst, &vsnap, 120, 36, now);
        assert!(buffer_text(&buf).contains(expected_phrase));
        assert!(
            find_hit_rect(&vst.hit_map, |t| {
                matches!(t, HitTarget::ModalConfirmGoAhead { .. })
            })
            .is_none(),
            "{variant} must disable Confirm go ahead"
        );
        assert_named_snapshot(&format!("go_ahead__{variant}__120x36__dark_rgb"), &frame);
    }
}

// ---------------------------------------------------------------------------
// 3. Golden Snapshot Matrix — Not yet, Picker, Find, Help, Stop, Notices, Menu
// ---------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
#[allow(clippy::too_many_lines)]
async fn golden_not_yet_picker_find_help_stop_notices_menu() {
    let now = Instant::now();
    let snap = demo_snapshot();
    let k_web95 = pr_key("acme", "web-app", 95);
    let k_api121 = pr_key("acme", "api", 121);
    let k_kit72 = pr_key("acme", "design-kit", 72);

    // 3a. Not yet: presets & custom note editor (desktop 120x36 + phone 42x24).
    for (label, w, h) in [("120x36", 120u16, 36u16), ("42x24", 42, 24)] {
        let mut st = make_state(dark_caps(), true);
        st.sync_with_snapshot_at(&snap, now);
        st.selected_pr = Some(k_web95.clone());
        st.open_not_yet_for_selected(&snap, now);
        let (_, preset_frame) = render_state_frame(&mut st, &snap, w, h, now);
        assert_named_snapshot(
            &format!("not_yet__presets__{label}__dark_rgb"),
            &preset_frame,
        );

        let _ = st.handle_key_event_at(key_press(CtKeyCode::Char('r')), &snap, now);
        type_str(&mut st, &snap, "Wait until Aiko checks deploy", now);
        let (_, note_frame) = render_state_frame(&mut st, &snap, w, h, now);
        assert_named_snapshot(
            &format!("not_yet__custom_note__{label}__dark_rgb"),
            &note_frame,
        );
    }

    // 3b. Agent picker: winning sources (repo, team, default, picker override) + missing CLI & skills.
    for (source_tag, target_pr) in [
        ("source_repo", k_api121.clone()),
        ("source_team", k_kit72),
        ("source_default", k_web95.clone()),
    ] {
        let mut st = make_state(dark_caps(), true);
        st.sync_with_snapshot_at(&snap, now);
        st.selected_pr = Some(target_pr);
        st.open_picker_for_selected(None, &snap, now);
        let (_, frame) = render_state_frame(&mut st, &snap, 120, 36, now);
        assert_named_snapshot(&format!("picker__{source_tag}__120x36__dark_rgb"), &frame);
    }

    // Picker with ad-hoc override active!
    {
        let mut st = make_state(dark_caps(), true);
        st.sync_with_snapshot_at(&snap, now);
        st.selected_pr = Some(k_web95.clone());
        st.picker_override = Some((k_web95.clone(), AgentProvider::Codex));
        st.open_picker_for_selected(None, &snap, now);
        let (buf, frame) = render_state_frame(&mut st, &snap, 120, 36, now);
        assert!(buffer_text(&buf).contains("picker"));
        assert!(find_hit_rect(&st.hit_map, |t| matches!(t, HitTarget::PickerReset)).is_some());
        assert_named_snapshot("picker__source_override__120x36__dark_rgb", &frame);
    }

    // Picker with Missing CLI (`Missing grok`) + Missing skills (`Install skills`) + remedy notice.
    {
        let mut readiness_snap = demo_snapshot();
        let test_caps = || AgentCapabilities {
            has_native_status_json: false,
            has_native_background: false,
            supports_session_id_flag: false,
            supports_print_report: false,
        };
        readiness_snap.provider_readiness = vec![
            ProviderReadiness {
                provider: AgentProvider::Claude,
                binary: "claude".to_owned(),
                capabilities: test_caps(),
                state: ProviderReadinessState::Ready,
                reason: "Ready".to_owned(),
                remedy: String::new(),
            },
            ProviderReadiness {
                provider: AgentProvider::Antigravity,
                binary: "agy".to_owned(),
                capabilities: test_caps(),
                state: ProviderReadinessState::SkillsMissing,
                reason: "Install skills".to_owned(),
                remedy: "Run riposte setup to install Riposte skills for Antigravity.".to_owned(),
            },
            ProviderReadiness {
                provider: AgentProvider::Codex,
                binary: "codex".to_owned(),
                capabilities: test_caps(),
                state: ProviderReadinessState::NotSignedIn,
                reason: "Sign in".to_owned(),
                remedy: "Run codex login to sign in.".to_owned(),
            },
            ProviderReadiness {
                provider: AgentProvider::Grok,
                binary: "grok".to_owned(),
                capabilities: test_caps(),
                state: ProviderReadinessState::MissingBinary,
                reason: "Missing grok".to_owned(),
                remedy: "Install grok CLI and ensure it is on PATH.".to_owned(),
            },
        ];
        for (label, w, h) in [("120x36", 120u16, 36u16), ("42x24", 42, 24)] {
            let mut st = make_state(dark_caps(), true);
            st.sync_with_snapshot_at(&readiness_snap, now);
            st.selected_pr = Some(k_web95.clone());
            st.open_picker_for_selected(None, &readiness_snap, now);
            // Select Grok (option 4, index 3) -> shows exact remedy in place without closing!
            let _ = st.handle_key_event_at(key_press(CtKeyCode::Char('4')), &readiness_snap, now);
            let (buf, frame) = render_state_frame(&mut st, &readiness_snap, w, h, now);
            let txt = buffer_text(&buf);
            assert!(txt.contains("Missing grok"));
            assert!(txt.contains("Install skills"));
            assert!(txt.contains("Install grok CLI"));
            assert_named_snapshot(
                &format!("picker__missing_cli_and_skills__{label}__dark_rgb"),
                &frame,
            );
        }
    }

    // 3c. Find: matches with underlined subsequence spans (including Done today) & no matches!
    for (label, w, h) in [("120x36", 120u16, 36u16), ("42x24", 42, 24)] {
        let mut st = make_state(dark_caps(), true);
        st.sync_with_snapshot_at(&snap, now);
        st.open_search(&snap);
        type_str(&mut st, &snap, "web", now);
        let (_, frame) = render_state_frame(&mut st, &snap, w, h, now);
        let apply_rect = find_hit_rect(&st.hit_map, |t| matches!(t, HitTarget::SearchApply))
            .expect("SearchApply hit rect");
        let clear_rect = find_hit_rect(&st.hit_map, |t| matches!(t, HitTarget::SearchClear))
            .expect("SearchClear hit rect");
        assert_ne!(
            apply_rect, clear_rect,
            "Clear and Apply must be distinct hit targets"
        );
        assert_named_snapshot(&format!("find__matches__{label}__dark_rgb"), &frame);
    }

    // Find with no matches (both inside Search and applied on Board).
    {
        let mut st = make_state(dark_caps(), true);
        st.sync_with_snapshot_at(&snap, now);
        st.open_search(&snap);
        type_str(&mut st, &snap, "zzzz-no-match", now);
        let (buf, frame) = render_state_frame(&mut st, &snap, 120, 36, now);
        assert!(buffer_text(&buf).contains("No matches. Clear filter."));
        assert_named_snapshot("find__no_matches__120x36__dark_rgb", &frame);

        let _ = st.handle_key_event_at(key_press(CtKeyCode::Enter), &snap, now);
        let (board_buf, board_frame) = render_state_frame(&mut st, &snap, 120, 36, now);
        assert!(buffer_text(&board_buf).contains("No matches. Clear filter."));
        assert!(find_hit_rect(&st.hit_map, |t| matches!(t, HitTarget::FilterClear)).is_some());
        assert_named_snapshot(
            "find__applied_no_matches_board__120x36__dark_rgb",
            &board_frame,
        );
    }

    // 3d. Help: default bindings (120x36 & 42x24) + custom rebound bindings (120x36).
    for (label, w, h) in [("120x36", 120u16, 36u16), ("42x24", 42, 24)] {
        let mut st = make_state(dark_caps(), true);
        st.sync_with_snapshot_at(&snap, now);
        st.open_help("board");
        let (_, frame) = render_state_frame(&mut st, &snap, w, h, now);
        assert_named_snapshot(&format!("help__default__{label}__dark_rgb"), &frame);
    }
    {
        let mut rebound_snap = demo_snapshot();
        let mut overrides = BTreeMap::new();
        overrides.insert(KeyAction::GoAhead, (vec![KeyCode::Char('G')], 10));
        overrides.insert(KeyAction::Find, (vec![KeyCode::Char('s')], 11));
        overrides.insert(KeyAction::Quit, (vec![KeyCode::Char('Q')], 12));
        rebound_snap.config.keymap =
            Keymap::from_overrides(&overrides, Path::new("config.toml")).expect("valid keymap");
        let mut st = make_state(dark_caps(), true);
        st.sync_with_snapshot_at(&rebound_snap, now);
        // Select a PR with no hold so Help also lists unavailable reasons cleanly.
        st.selected_pr = Some(k_api121);
        st.open_help("board");
        let (buf, frame) = render_state_frame(&mut st, &rebound_snap, 120, 36, now);
        assert!(buffer_text(&buf).contains("No hold on this PR."));
        assert_named_snapshot("help__rebound__120x36__dark_rgb", &frame);
    }

    // 3e. Stop confirmation: active (120x36 & 42x24) & session ended (120x36).
    for (label, w, h) in [("120x36", 120u16, 36u16), ("42x24", 42, 24)] {
        let mut st = make_state(dark_caps(), true);
        st.sync_with_snapshot_at(&snap, now);
        st.selected_pr = Some(k_web95.clone());
        st.open_stop_for_selected(&snap, now);
        let (_, frame) = render_state_frame(&mut st, &snap, w, h, now);
        assert_named_snapshot(&format!("stop__active__{label}__dark_rgb"), &frame);
    }
    {
        let mut st = make_state(dark_caps(), true);
        st.sync_with_snapshot_at(&snap, now);
        st.selected_pr = Some(k_web95.clone());
        st.open_stop_for_selected(&snap, now);
        let mut ended_snap = snap.clone();
        if let Some(d) = ended_snap.pr_details.get_mut(&k_web95) {
            d.session = None;
        }
        st.sync_with_snapshot_at(&ended_snap, now);
        let (buf, frame) = render_state_frame(&mut st, &ended_snap, 120, 36, now);
        assert!(buffer_text(&buf).contains("Session ended. Nothing stopped."));
        assert!(
            find_hit_rect(&st.hit_map, |t| matches!(
                t,
                HitTarget::ModalConfirmStop { .. }
            ))
            .is_none()
        );
        assert_named_snapshot("stop__session_ended__120x36__dark_rgb", &frame);
    }

    // 3f. Pinned finish = "auto" warning over board AND over open Go-ahead dialog + Notices sheet.
    {
        let mut auto_snap = demo_snapshot();
        auto_snap.config.auto_exposure = Some(make_long_auto_exposure(42));
        auto_snap.config.reload_error = Some(ConfigReloadErrorSnapshot {
            file: PathBuf::from("config.toml"),
            line: 14,
            message: "Unknown agent provider 'typo-agent'.".to_owned(),
            suggestion: Some("Use claude, antigravity, codex, or grok.".to_owned()),
        });
        auto_snap.refresh.offline_since =
            Some(Timestamp::from_second(DEMO_FROZEN_EPOCH_SECS - 900).expect("ts"));
        auto_snap.report.reminder_due = true;

        // Pinned warning over board.
        let mut st = make_state(dark_caps(), true);
        st.sync_with_snapshot_at(&auto_snap, now);
        let (_, board_frame) = render_state_frame(&mut st, &auto_snap, 120, 36, now);
        assert_named_snapshot(
            "notices__pinned_auto_over_board__120x36__dark_rgb",
            &board_frame,
        );

        // Pinned warning stays visible ABOVE an open Go-ahead dialog!
        st.selected_pr = Some(k_web95);
        st.open_go_ahead_for_selected(&auto_snap, now);
        let (dlg_buf, dlg_frame) = render_state_frame(&mut st, &auto_snap, 120, 36, now);
        let top_rows = buffer_text(&dlg_buf)
            .lines()
            .take(3)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            top_rows.contains("Auto enabled"),
            "pinned finish=auto warning must stay visible above open dialogs:\n{top_rows}"
        );
        assert_named_snapshot(
            "notices__pinned_auto_over_dialog__120x36__dark_rgb",
            &dlg_frame,
        );

        // Multi-scope Notices sheet (desktop 120x20 so scopes overflow before scroll, then after scroll!).
        let mut nst = make_state(dark_caps(), true);
        nst.sync_with_snapshot_at(&auto_snap, now);
        nst.open_notices(&auto_snap, None);
        let (_, before_scroll) = render_state_frame(&mut nst, &auto_snap, 120, 20, now);
        assert!(
            find_hit_rect(&nst.hit_map, |t| matches!(
                t,
                HitTarget::NoticeAcknowledge { .. }
            ))
            .is_none(),
            "Acknowledge must stay disabled until all affected scopes have been viewed"
        );
        assert_named_snapshot(
            "notices__sheet_before_scroll__120x20__dark_rgb",
            &before_scroll,
        );

        let _ = nst.handle_key_event_at(key_press(CtKeyCode::PageDown), &auto_snap, now);
        let _ = render_state_frame(&mut nst, &auto_snap, 120, 20, now);
        let _ = nst.handle_key_event_at(key_press(CtKeyCode::PageDown), &auto_snap, now);
        let (_, after_scroll) = render_state_frame(&mut nst, &auto_snap, 120, 20, now);
        assert!(
            find_hit_rect(&nst.hit_map, |t| matches!(
                t,
                HitTarget::NoticeAcknowledge { .. }
            ))
            .is_some(),
            "Acknowledge must enable once all affected scopes have been viewed"
        );
        assert_named_snapshot(
            "notices__sheet_after_scroll__120x20__dark_rgb",
            &after_scroll,
        );

        // Phone Notices sheet (42x24).
        let mut pnst = make_state(dark_caps(), true);
        pnst.sync_with_snapshot_at(&auto_snap, now);
        pnst.open_notices(&auto_snap, None);
        let (_, phone_notices) = render_state_frame(&mut pnst, &auto_snap, 42, 24, now);
        assert_named_snapshot("notices__sheet__42x24__dark_rgb", &phone_notices);
    }

    // 3g. Phone Menu sheet (42x24 and 38x16).
    for (label, w, h) in [("42x24", 42u16, 24u16), ("38x16", 38, 16)] {
        let mut st = make_state(dark_caps(), true);
        st.sync_with_snapshot_at(&snap, now);
        let _ = render_state_frame(&mut st, &snap, w, h, now);
        st.push_modal(ModalKind::PhoneMenu);
        let (_, frame) = render_state_frame(&mut st, &snap, w, h, now);
        assert_named_snapshot(&format!("phone_menu__{label}__dark_rgb"), &frame);
    }
}

// ---------------------------------------------------------------------------
// 4. Automated Input-Effect Tests — Exact Boundary Guards & No-Accidents Rules
// ---------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
#[allow(clippy::too_many_lines)]
async fn pointer_layout_shift_499_500_501_ms_and_cross_layer_double_tap_guard() {
    let t0 = Instant::now();
    let snap = demo_snapshot();
    let k_web95 = pr_key("acme", "web-app", 95);
    let mut st = make_state(dark_caps(), true);
    st.sync_with_snapshot_at(&snap, t0);
    let _ = render_state_frame(&mut st, &snap, 120, 36, t0);

    // Wait > 500 ms so initial board layout is settled.
    let t_settled = t0 + POINTER_STABILITY_GUARD + Duration::from_millis(10);
    let row_rect = find_hit_rect(
        &st.hit_map,
        |t| matches!(t, HitTarget::PrRow { pr_key } if pr_key == &k_web95),
    )
    .expect("web-app#95 row rect");
    let (rx, ry) = rect_center(row_rect);

    // Unchanged target across a fresh snapshot render activates immediately at 0 ms!
    let _ = render_state_frame(&mut st, &snap, 120, 36, t_settled);
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Down(MouseButton::Left), rx, ry),
        &snap,
        t_settled,
    );
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Up(MouseButton::Left), rx, ry),
        &snap,
        t_settled,
    );
    assert!(st.feedback.current(t_settled).is_none());

    // Now cause a real layout shift by inserting a pinned auto-exposure notice at top (shifting
    // all board rows downward!).
    let t_shift = t_settled + Duration::from_millis(600);
    let mut shifted_snap = snap.clone();
    shifted_snap.config.auto_exposure = Some(AutoExposureSnapshot {
        exposure_id: 7,
        newly_exposed_teams: vec!["WEB".to_owned()],
        newly_exposed_repos: Vec::new(),
    });
    st.sync_with_snapshot_at(&shifted_snap, t_shift);
    let _ = render_state_frame(&mut st, &shifted_snap, 120, 36, t_shift);

    let shifted_row = find_hit_rect(
        &st.hit_map,
        |t| matches!(t, HitTarget::PrRow { pr_key } if pr_key == &k_web95),
    )
    .expect("shifted row rect");
    assert_ne!(shifted_row, row_rect, "pinned notice must shift row rect");
    let (sx, sy) = rect_center(shifted_row);

    // At 499 ms after layout shift -> BLOCKED with "Layout changed. Tap again."!
    let t_499 = t_shift + Duration::from_millis(499);
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Down(MouseButton::Left), sx, sy),
        &shifted_snap,
        t_499,
    );
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Up(MouseButton::Left), sx, sy),
        &shifted_snap,
        t_499,
    );
    assert_eq!(
        st.feedback.current(t_499),
        Some("Layout changed. Tap again.")
    );

    // At exactly 500 ms -> ALLOWED!
    let t_500 = t_shift + Duration::from_millis(500);
    st.feedback.expire(t_499 + FEEDBACK_BANNER_DURATION);
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Down(MouseButton::Left), sx, sy),
        &shifted_snap,
        t_500,
    );
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Up(MouseButton::Left), sx, sy),
        &shifted_snap,
        t_500,
    );
    assert!(
        st.feedback.current(t_500).is_none(),
        "exact 500 ms must pass stability guard"
    );

    // At 501 ms (using another target outside double-tap rect) -> ALLOWED!
    let t_501 = t_shift + Duration::from_millis(501);
    let tab_rect = find_hit_rect(&st.hit_map, |t| {
        matches!(t, HitTarget::TeamTab { index: 1 })
    })
    .expect("team tab 1");
    let (tx, ty) = rect_center(tab_rect);
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Down(MouseButton::Left), tx, ty),
        &shifted_snap,
        t_501,
    );
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Up(MouseButton::Left), tx, ty),
        &shifted_snap,
        t_501,
    );
    assert_eq!(st.active_team_index, 1, "501 ms tap must activate team tab");

    // Cross-layer double-tap guard (< 500 ms across modal dismissal = ZERO click-through!).
    let t_modal = t_501 + Duration::from_millis(600);
    st.active_team_index = 0;
    st.sync_with_snapshot_at(&snap, t_modal);
    st.selected_pr = Some(k_web95);
    st.open_go_ahead_for_selected(&snap, t_modal);
    let _ = render_state_frame(&mut st, &snap, 120, 36, t_modal);

    let cancel_rect =
        find_hit_rect(&st.hit_map, |t| matches!(t, HitTarget::ModalBack)).expect("Cancel button");
    let (cx, cy) = rect_center(cancel_rect);

    // Wait 500 ms for modal to settle, then click Cancel to dismiss modal.
    let t_dismiss = t_modal + Duration::from_millis(500);
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Down(MouseButton::Left), cx, cy),
        &snap,
        t_dismiss,
    );
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Up(MouseButton::Left), cx, cy),
        &snap,
        t_dismiss,
    );
    assert!(st.modal_stack.is_empty(), "Cancel must close modal");

    // Re-render underlying board (even if a target sits right at (cx, cy)!).
    let _ = render_state_frame(&mut st, &snap, 120, 36, t_dismiss);
    let prev_focus = st.focused_pane;
    let prev_pr = st.selected_pr.clone();

    // Tap the EXACT same coordinate 499 ms later -> suppressed by cross-layer double-tap guard!
    let t_dbl_499 = t_dismiss + Duration::from_millis(499);
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Down(MouseButton::Left), cx, cy),
        &snap,
        t_dbl_499,
    );
    let eff = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Up(MouseButton::Left), cx, cy),
        &snap,
        t_dbl_499,
    );
    assert!(
        eff.is_none(),
        "double-tap < 500 ms across modal close must not click through"
    );
    assert_eq!(st.focused_pane, prev_focus);
    assert_eq!(st.selected_pr, prev_pr);

    // Press + drag outside target rect cancels capture; wheel scroll (3 lines) cancels capture!
    let t_drag = t_dismiss + Duration::from_millis(600);
    let tab2 = find_hit_rect(&st.hit_map, |t| {
        matches!(t, HitTarget::TeamTab { index: 2 })
    })
    .expect("team tab 2");
    let (t2x, t2y) = rect_center(tab2);
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Down(MouseButton::Left), t2x, t2y),
        &snap,
        t_drag,
    );
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Drag(MouseButton::Left), t2x, t2y + 5),
        &snap,
        t_drag,
    );
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Up(MouseButton::Left), t2x, t2y),
        &snap,
        t_drag,
    );
    assert_eq!(
        st.active_team_index, 0,
        "drag outside rect must cancel pointer capture"
    );

    // Wheel scroll inside Details pane cancels capture and scrolls by 3 lines!
    let details_rect = st.last_layout.details;
    let (dx, dy) = rect_center(details_rect);
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Down(MouseButton::Left), t2x, t2y),
        &snap,
        t_drag,
    );
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::ScrollDown, dx, dy),
        &snap,
        t_drag,
    );
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Up(MouseButton::Left), t2x, t2y),
        &snap,
        t_drag,
    );
    assert_eq!(
        st.active_team_index, 0,
        "wheel scroll must cancel pending capture"
    );
    if st.max_details_scroll >= 3 {
        assert_eq!(st.details_scroll, 3, "wheel scroll must advance by 3 lines");
    }
}

#[tokio::test(start_paused = true)]
async fn keyboard_only_long_auto_warning_scroll_to_ack_and_new_exposure_reset() {
    let now = Instant::now();
    let mut snap = demo_snapshot();
    snap.config.auto_exposure = Some(make_long_auto_exposure(100));

    let mut st = make_state(dark_caps(), true);
    st.sync_with_snapshot_at(&snap, now);
    let _ = render_state_frame(&mut st, &snap, 120, 20, now);

    // Open Notices sheet purely by keyboard (`!`).
    let _ = st.handle_key_event_at(key_press(CtKeyCode::Char('!')), &snap, now);
    let _ = render_state_frame(&mut st, &snap, 120, 20, now);

    // Before scrolling through all scopes: `y` MUST NOT dispatch Acknowledge!
    let eff = st.handle_key_event_at(key_press(CtKeyCode::Char('y')), &snap, now);
    assert!(
        eff.is_none(),
        "y must be blocked before scrolling through all affected auto scopes"
    );

    // Scroll down purely by keyboard until all scopes have been seen.
    for _ in 0..4 {
        let _ = st.handle_key_event_at(key_press(CtKeyCode::PageDown), &snap, now);
        let _ = render_state_frame(&mut st, &snap, 120, 20, now);
    }

    // Now `y` dispatches exact AcknowledgeAutoExposure { exposure_id: 100 }!
    let eff = st.handle_key_event_at(key_press(CtKeyCode::Char('y')), &snap, now);
    assert!(matches!(
        eff,
        Some(PendingEffect::Dispatch(
            UserAction::AcknowledgeAutoExposure { exposure_id: 100 }
        ))
    ));

    // A newer exposure_id (101) arrives while Notices is open -> resets scroll to 0 and re-blocks `y`!
    let mut newer_snap = snap.clone();
    newer_snap.config.auto_exposure = Some(make_long_auto_exposure(101));
    st.sync_with_snapshot_at(&newer_snap, now);
    let _ = render_state_frame(&mut st, &newer_snap, 120, 20, now);
    assert_eq!(st.modal_stack.last().map(|m| m.scroll), Some(0));

    let eff_blocked = st.handle_key_event_at(key_press(CtKeyCode::Char('y')), &newer_snap, now);
    assert!(
        eff_blocked.is_none(),
        "newer exposure_id must reset scroll and require fresh viewing before acknowledgement"
    );
}

#[tokio::test(start_paused = true)]
async fn scroll_to_confirm_long_go_ahead_and_freeze_on_mid_scroll_replacement() {
    let now = Instant::now();
    let mut snap = demo_snapshot();
    let k = pr_key("acme", "web-app", 95);
    if let Some(hold) = snap
        .pr_details
        .get_mut(&k)
        .and_then(|d| d.open_hold.as_mut())
    {
        hold.action_kind = HoldActionKind::ApproveAndMerge;
        hold.review_lines = (1..=18)
            .map(|i| format!("Line {i}: Verified billing invariant #{i} with Mina and Aiko."))
            .collect();
        hold.merge_plan = Some(MergePlan {
            method: MergeMethod::Squash,
            base_branch: "main".to_owned(),
            summary: Some("Squash commit and delete branch.".to_owned()),
        });
    }

    let mut st = make_state(dark_caps(), true);
    st.sync_with_snapshot_at(&snap, now);
    st.selected_pr = Some(k.clone());
    st.open_go_ahead_for_selected(&snap, now);
    let _ = render_state_frame(&mut st, &snap, 120, 20, now);

    // Before scrolling to bottom: `y` MUST NOT confirm!
    assert!(
        st.handle_key_event_at(key_press(CtKeyCode::Char('y')), &snap, now)
            .is_none(),
        "Go ahead must require scrolling to bottom of overflowing plan"
    );

    // Scroll to bottom and confirm -> dispatches exact pinned hold!
    for _ in 0..6 {
        let _ = st.handle_key_event_at(key_press(CtKeyCode::PageDown), &snap, now);
        let _ = render_state_frame(&mut st, &snap, 120, 20, now);
    }
    let eff = st.handle_key_event_at(key_press(CtKeyCode::Char('y')), &snap, now);
    assert!(matches!(
        eff,
        Some(PendingEffect::Dispatch(UserAction::DecideHold { ref request }))
            if request.head_sha == DEMO_HOLD_SHA && matches!(request.decision, HoldDecision::Go)
    ));

    // Now test mid-scroll replacement with a newer SHA: MUST freeze without auto-closing or retargeting!
    let mut st2 = make_state(dark_caps(), true);
    st2.sync_with_snapshot_at(&snap, now);
    st2.selected_pr = Some(k.clone());
    st2.open_go_ahead_for_selected(&snap, now);
    let _ = render_state_frame(&mut st2, &snap, 120, 20, now);
    let _ = st2.handle_key_event_at(key_press(CtKeyCode::PageDown), &snap, now);

    let mut replaced_snap = snap.clone();
    if let Some(d) = replaced_snap.pr_details.get_mut(&k) {
        d.pull_request.head_sha = ALT_SHA.to_owned();
        if let Some(h) = &mut d.open_hold {
            h.revision += 1;
            h.head_sha = ALT_SHA.to_owned();
        }
    }
    st2.sync_with_snapshot_at(&replaced_snap, now);
    assert_eq!(
        st2.modal_stack.len(),
        1,
        "modal MUST NOT auto-close on hold replacement"
    );

    // Even after scrolling to bottom, confirmation MUST stay permanently disabled!
    for _ in 0..6 {
        let _ = st2.handle_key_event_at(key_press(CtKeyCode::PageDown), &replaced_snap, now);
        let _ = render_state_frame(&mut st2, &replaced_snap, 120, 20, now);
    }
    assert!(
        st2.handle_key_event_at(key_press(CtKeyCode::Char('y')), &replaced_snap, now)
            .is_none(),
        "frozen hold must never confirm or retarget to newer SHA"
    );
    let (buf, _) = render_state_frame(&mut st2, &replaced_snap, 120, 20, now);
    let txt = buffer_text(&buf);
    assert!(txt.contains("New commit. Nothing sent."));
    assert!(txt.contains(ALT_SHA));
}

#[tokio::test(start_paused = true)]
#[allow(clippy::too_many_lines)]
async fn enter_inert_repeat_release_ignored_paste_isolated_and_stale_preserves_draft() {
    let now = Instant::now();
    let (qsnap, k_api121) = make_demo_question_with_options(3);
    let k_web95 = pr_key("acme", "web-app", 95);

    // 1. Enter is strictly inert in Go ahead, Question, Picker, Stop, and Not yet!
    let mut st = make_state(dark_caps(), true);
    st.sync_with_snapshot_at(&qsnap, now);
    let _ = render_state_frame(&mut st, &qsnap, 120, 36, now);

    // Board Enter on active hold -> inspects Details (NEVER opens Go ahead!).
    st.selected_pr = Some(k_web95.clone());
    assert!(
        st.handle_key_event_at(key_press(CtKeyCode::Enter), &qsnap, now)
            .is_none()
    );
    assert!(
        st.modal_stack.is_empty(),
        "Enter on active hold must inspect, not open Go ahead"
    );

    // Go ahead: Enter inert; Repeat/Release `y` ignored!
    st.open_go_ahead_for_selected(&qsnap, now);
    let _ = render_state_frame(&mut st, &qsnap, 120, 36, now);
    assert!(
        st.handle_key_event_at(key_press(CtKeyCode::Enter), &qsnap, now)
            .is_none()
    );
    assert!(
        st.handle_key_event_at(key_repeat(CtKeyCode::Char('y')), &qsnap, now)
            .is_none()
    );
    assert!(
        st.handle_key_event_at(key_release(CtKeyCode::Char('y')), &qsnap, now)
            .is_none()
    );
    // Bracketed paste ignored outside text entry!
    assert!(
        st.handle_event_at(&Event::Paste("y\n".to_owned()), &qsnap, now)
            .is_none()
    );
    assert_eq!(st.modal_stack.len(), 1);
    st.pop_modal(&qsnap, now);

    // Stop: Enter inert; Repeat/Release `y` ignored!
    st.open_stop_for_selected(&qsnap, now);
    let _ = render_state_frame(&mut st, &qsnap, 120, 36, now);
    assert!(
        st.handle_key_event_at(key_press(CtKeyCode::Enter), &qsnap, now)
            .is_none()
    );
    assert!(
        st.handle_key_event_at(key_repeat(CtKeyCode::Char('y')), &qsnap, now)
            .is_none()
    );
    assert!(
        st.handle_key_event_at(key_release(CtKeyCode::Char('y')), &qsnap, now)
            .is_none()
    );
    st.pop_modal(&qsnap, now);

    // Not yet: Enter inert; custom note Editor isolates paste & preserves draft if hold goes stale!
    st.open_not_yet_for_selected(&qsnap, now);
    let _ = render_state_frame(&mut st, &qsnap, 120, 36, now);
    assert!(
        st.handle_key_event_at(key_press(CtKeyCode::Enter), &qsnap, now)
            .is_none()
    );
    let _ = st.handle_key_event_at(key_press(CtKeyCode::Char('r')), &qsnap, now);
    assert!(
        st.handle_event_at(
            &Event::Paste("hold\ny\x1b[31mnow\x1b[0m".to_owned()),
            &qsnap,
            now
        )
        .is_none()
    );
    assert!(matches!(
        st.modal_stack.last().map(|m| &m.kind),
        Some(ModalKind::NotYet(ny))
            if ny.editor.as_ref().map(riposte_tui::TextEditorState::text) == Some("hold ynow")
    ));
    // Hold vanishes while drafting -> stays open, preserves draft, blocks Send!
    let mut stale_hold_snap = qsnap.clone();
    if let Some(d) = stale_hold_snap.pr_details.get_mut(&k_web95) {
        d.open_hold = None;
    }
    st.sync_with_snapshot_at(&stale_hold_snap, now);
    assert_eq!(
        st.modal_stack.len(),
        1,
        "NotYet must not auto-close on stale hold"
    );
    assert!(
        st.handle_key_event_at(key_press(CtKeyCode::Enter), &stale_hold_snap, now)
            .is_none()
    );
    if let Some(ModalKind::NotYet(ny)) = st.modal_stack.last().map(|m| &m.kind) {
        assert!(ny.frozen_reason.is_some());
        assert_eq!(
            ny.editor.as_ref().map(riposte_tui::TextEditorState::text),
            Some("hold ynow")
        );
    }
    st.pop_modal(&qsnap, now);

    // Picker: Enter inert!
    st.open_picker_for_selected(None, &qsnap, now);
    assert!(
        st.handle_key_event_at(key_press(CtKeyCode::Enter), &qsnap, now)
            .is_none()
    );
    assert_eq!(st.modal_stack.len(), 1);
    st.pop_modal(&qsnap, now);

    // Question: Enter inert; Repeat `1`/`l` ignored; Editor accepts paste as data AND works
    // simultaneously with an active feedback banner, and preserves draft on resize & settle!
    st.selected_pr = Some(k_api121.clone());
    st.open_question_for_selected(&qsnap, now);
    assert!(
        st.handle_key_event_at(key_press(CtKeyCode::Enter), &qsnap, now)
            .is_none()
    );
    assert!(
        st.handle_key_event_at(key_repeat(CtKeyCode::Char('1')), &qsnap, now)
            .is_none()
    );
    assert!(
        st.handle_key_event_at(key_repeat(CtKeyCode::Char('l')), &qsnap, now)
            .is_none()
    );

    // Open Editor + show simultaneous feedback banner.
    let _ = st.handle_key_event_at(key_press(CtKeyCode::Char('r')), &qsnap, now);
    st.show_feedback("Simultaneous status banner", now);
    let _ = st.handle_event_at(
        &Event::Paste("Use\x1b]8;;https://evil.example\x1b\\ safe\nheader".to_owned()),
        &qsnap,
        now,
    );
    // Simulate terminal resize while Editor + draft + pointer capture are active.
    let _ = st.handle_mouse_event_at(
        mouse_event(MouseEventKind::Down(MouseButton::Left), 5, 5),
        &qsnap,
        now,
    );
    let _ = st.handle_event_at(&Event::Resize(96, 30), &qsnap, now);
    assert!(
        st.pointer.active_capture().is_none(),
        "resize must discard active pointer capture"
    );
    let (buf, _) = render_state_frame(&mut st, &qsnap, 96, 30, now);
    let txt = buffer_text(&buf);
    assert!(txt.contains("Simultaneous status banner"));
    assert!(txt.contains("Use safe header"));

    // Send custom reply while feedback banner is active -> dispatches cleaned AnswerQuestion!
    let eff = st.handle_key_event_at(key_press(CtKeyCode::Enter), &qsnap, now);
    assert!(matches!(
        eff,
        Some(PendingEffect::Dispatch(UserAction::AnswerQuestion { ref request }))
            if matches!(
                request.answer,
                QuestionAnswer::CustomReply { ref text } if text == "Use safe header"
            )
    ));

    // Question answered externally while editor draft is open -> freezes without closing & preserves draft!
    let mut answered_snap = qsnap.clone();
    if let Some(q) = answered_snap
        .pr_details
        .get_mut(&k_api121)
        .and_then(|d| d.open_question.as_mut())
    {
        q.state = QuestionState::Answered;
        q.answer = Some(QuestionAnswer::Delegated);
    }
    st.sync_with_snapshot_at(&answered_snap, now);
    assert_eq!(st.modal_stack.len(), 1);
    if let Some(ModalKind::Question(q)) = st.modal_stack.last().map(|m| &m.kind) {
        assert_eq!(
            q.frozen_reason.as_deref(),
            Some("Already answered. Close to return.")
        );
        assert_eq!(
            q.editor.as_ref().map(riposte_tui::TextEditorState::text),
            Some("Use safe header")
        );
    }
}

#[tokio::test(start_paused = true)]
#[allow(clippy::too_many_lines)]
async fn unavailable_shortcuts_feedback_and_transient_picker_override_lifecycle() {
    let now = Instant::now();
    let snap = demo_snapshot();
    let k_web95 = pr_key("acme", "web-app", 95); // viewer (jonas) is author, has hold & session
    let k_api121 = pr_key("acme", "api", 121); // teammate PR (mina), no hold

    let mut st = make_state(dark_caps(), true);
    st.sync_with_snapshot_at(&snap, now);
    let _ = render_state_frame(&mut st, &snap, 120, 36, now);

    // On own PR (jonas): `a` (Attack) gives exact reason; `f` (Flèche) on non-bot PR gives exact reason.
    st.selected_pr = Some(k_web95);
    assert!(
        st.handle_key_event_at(key_press(CtKeyCode::Char('a')), &snap, now)
            .is_none()
    );
    assert_eq!(
        st.feedback.current(now),
        Some("Attack is for teammates' PRs.")
    );

    assert!(
        st.handle_key_event_at(key_press(CtKeyCode::Char('f')), &snap, now)
            .is_none()
    );
    assert_eq!(
        st.feedback.current(now),
        Some("Fl\u{00E8}che is for bot updates.")
    );

    // Repeat workflow start (`d`) ignored!
    assert!(
        st.handle_key_event_at(key_repeat(CtKeyCode::Char('d')), &snap, now)
            .is_none()
    );

    // On teammate PR with no hold: `g`/`n` -> "No hold on this PR.", `d` -> "Defend is for your own PRs."
    st.selected_pr = Some(k_api121);
    assert!(
        st.handle_key_event_at(key_press(CtKeyCode::Char('g')), &snap, now)
            .is_none()
    );
    assert_eq!(st.feedback.current(now), Some("No hold on this PR."));
    assert!(
        st.handle_key_event_at(key_press(CtKeyCode::Char('n')), &snap, now)
            .is_none()
    );
    assert_eq!(st.feedback.current(now), Some("No hold on this PR."));
    assert!(
        st.handle_key_event_at(key_press(CtKeyCode::Char('d')), &snap, now)
            .is_none()
    );
    assert_eq!(
        st.feedback.current(now),
        Some("Defend is for your own PRs.")
    );

    // On PR with no session: `x` -> "No session to stop."
    let no_sess_pr = snap
        .board
        .items
        .iter()
        .find(|it| {
            it.group != AttentionGroup::DoneToday
                && snap
                    .pr_details
                    .get(&it.key)
                    .and_then(|d| d.session.as_ref())
                    .is_none()
        })
        .expect("demo must have an open PR without session")
        .key
        .clone();
    st.selected_pr = Some(no_sess_pr.clone());
    assert!(
        st.handle_key_event_at(key_press(CtKeyCode::Char('x')), &snap, now)
            .is_none()
    );
    assert_eq!(st.feedback.current(now), Some("No session to stop."));

    // Pick ready agent (Codex = option 3) -> sets transient per-PR picker override!
    st.open_picker_for_selected(None, &snap, now);
    let _ = st.handle_key_event_at(key_press(CtKeyCode::Char('3')), &snap, now);
    assert_eq!(
        st.picker_override,
        Some((no_sess_pr.clone(), AgentProvider::Codex))
    );

    // Reset with `0` clears override cleanly!
    st.open_picker_for_selected(None, &snap, now);
    let _ = st.handle_key_event_at(key_press(CtKeyCode::Char('0')), &snap, now);
    assert!(st.picker_override.is_none());

    // Set override again, then verify StartWorkflow carries `provider_override: Some(Codex)`
    // AND changing selected PR clears the transient override!
    st.open_picker_for_selected(None, &snap, now);
    let _ = st.handle_key_event_at(key_press(CtKeyCode::Char('3')), &snap, now);
    assert_eq!(
        st.picker_override,
        Some((no_sess_pr.clone(), AgentProvider::Codex))
    );

    // Verify Details displays `(picker)` and StartWorkflow receives override!
    let (buf, _) = render_state_frame(&mut st, &snap, 120, 36, now);
    assert!(buffer_text(&buf).contains("Codex"));
    let start_key = if snap
        .board
        .items
        .iter()
        .find(|i| i.key == no_sess_pr)
        .is_some_and(|i| i.eligible_workflows.contains(&WorkflowKind::Fleche))
    {
        'f'
    } else if snap
        .board
        .items
        .iter()
        .find(|i| i.key == no_sess_pr)
        .is_some_and(|i| i.role == riposte_core::agent::Role::Author)
    {
        'd'
    } else {
        'a'
    };
    let eff = st.handle_key_event_at(key_press(CtKeyCode::Char(start_key)), &snap, now);
    assert!(matches!(
        eff,
        Some(PendingEffect::Dispatch(UserAction::StartWorkflow {
            provider_override: Some(AgentProvider::Codex),
            ..
        }))
    ));

    // Changing selection clears transient picker override!
    let _ = st.handle_key_event_at(key_press(CtKeyCode::Up), &snap, now);
    assert!(
        st.picker_override.is_none(),
        "changing selected PR must clear transient picker override"
    );
}

// ---------------------------------------------------------------------------
// 5. Async Event-Loop Tests — 2 s Quit Flush, Motion/Feedback Timers, 0 Idle Redraws, OSC 8
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct NoopRunner;

impl ProgramRunner for NoopRunner {
    fn run<'a>(
        &'a self,
        _spec: &'a ProgramSpec,
    ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
        Box::pin(async {
            Ok(ProgramOutput {
                status_code: 0,
                stdout: Vec::new(),
                stderr: Vec::new(),
            })
        })
    }
    fn run_cancellable<'a>(
        &'a self,
        spec: &'a ProgramSpec,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
        self.run(spec)
    }
    fn spawn_stream(&self, spec: &ProgramSpec) -> Result<ProgramStream, ProgramError> {
        Err(ProgramError::BinaryNotFound {
            program: spec.program.clone(),
        })
    }
    fn run_interactive_handoff<'a>(
        &'a self,
        _spec: &'a ProgramSpec,
    ) -> BoxFuture<'a, Result<i32, ProgramError>> {
        Box::pin(async { Ok(0) })
    }
}

struct ChannelEvents {
    rx: mpsc::UnboundedReceiver<Event>,
}

impl EventSource for ChannelEvents {
    fn next_event(&mut self) -> BoxFuture<'_, Option<io::Result<Event>>> {
        Box::pin(async move { self.rx.recv().await.map(Ok) })
    }
}

type RecordedOsc8Links = Arc<Mutex<Vec<(u16, u16, String, String)>>>;

#[derive(Debug, Default, Clone)]
struct RecordingOsc8Ops {
    links: RecordedOsc8Links,
}

impl TerminalOps for RecordingOsc8Ops {
    fn enter_raw_mode(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn leave_raw_mode(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn enter_alt_screen(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn leave_alt_screen(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn enable_mouse_capture(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn disable_mouse_capture(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn enable_bracketed_paste(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn disable_bracketed_paste(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn hide_cursor(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn show_cursor(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn emit_osc8_link(
        &mut self,
        col: u16,
        row: u16,
        pr_key: &PrKey,
        label: &str,
        _style: Style,
    ) -> io::Result<()> {
        self.links
            .lock()
            .expect("lock")
            .push((col, row, pr_key.github_url(), label.to_owned()));
        Ok(())
    }
}

/// Test backend whose `dispatch` waits on a manual `Notify` gate so tests control exact completion
/// timing relative to the 2 s Quit flush deadline.
#[derive(Debug)]
struct StallingBackend {
    tx: watch::Sender<Arc<DashboardSnapshot>>,
    dispatches: Arc<Mutex<Vec<UserAction>>>,
    release: Arc<Notify>,
}

impl StallingBackend {
    fn new(snap: DashboardSnapshot) -> Self {
        let (tx, _rx) = watch::channel(Arc::new(snap));
        Self {
            tx,
            dispatches: Arc::new(Mutex::new(Vec::new())),
            release: Arc::new(Notify::new()),
        }
    }

    fn publish(&self, snap: DashboardSnapshot) {
        let _ = self.tx.send(Arc::new(snap));
    }
}

impl UiBackend for StallingBackend {
    fn subscribe(&self) -> watch::Receiver<Arc<DashboardSnapshot>> {
        self.tx.subscribe()
    }
    fn dispatch(&self, action: UserAction) -> BoxFuture<'_, Result<ActionOutcome, BackendError>> {
        let dispatches = self.dispatches.clone();
        let release = self.release.clone();
        Box::pin(async move {
            dispatches.lock().expect("lock").push(action);
            release.notified().await;
            Ok(ActionOutcome::Accepted {
                message: "Confirmed.".to_owned(),
            })
        })
    }
    fn attach_handoff<'a>(
        &'a self,
        _target: &'a SessionTarget,
    ) -> BoxFuture<'a, Result<AttachOutcome, BackendError>> {
        Box::pin(async { Err(BackendError::ActorClosed) })
    }
    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

#[tokio::test(start_paused = true)]
async fn quit_during_pending_decision_waits_2s_keeps_open_and_never_resends() {
    let snap = demo_snapshot();
    let backend = Arc::new(StallingBackend::new(snap));
    let host = Arc::new(RecordingHost::new(dark_caps()));
    let runner: Arc<dyn ProgramRunner> = Arc::new(NoopRunner);
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let cancel = CancellationToken::new();

    let mut app = TuiApp::new(backend.clone(), host, runner, dark_caps(), TimeZone::UTC);
    let mut guard = TerminalGuard::enter(RecordingOsc8Ops::default()).expect("guard");
    let mut terminal = Terminal::new(TestBackend::new(120, 36)).expect("terminal");

    let cancel_driver = cancel.clone();
    let driver = tokio::spawn(async move {
        // Yield once so initial frame renders.
        tokio::task::yield_now().await;
        // Open Go ahead on acme/web-app#95 (`g`), confirm (`y`), try duplicate `y` (must be ignored!),
        // close modal (`Esc`), then press `q` to quit while decision is still in flight!
        let _ = ev_tx.send(Event::Key(key_press(CtKeyCode::Char('g'))));
        tokio::task::yield_now().await;
        let _ = ev_tx.send(Event::Key(key_press(CtKeyCode::Char('y'))));
        tokio::task::yield_now().await;
        let _ = ev_tx.send(Event::Key(key_press(CtKeyCode::Char('y'))));
        tokio::task::yield_now().await;
        let _ = ev_tx.send(Event::Key(key_press(CtKeyCode::Esc)));
        tokio::task::yield_now().await;
        let _ = ev_tx.send(Event::Key(key_press(CtKeyCode::Char('q'))));
        tokio::task::yield_now().await;

        // Advance 1,999 ms -> still waiting for local ack!
        tokio::time::advance(
            QUIT_FLUSH_TIMEOUT
                .checked_sub(Duration::from_millis(1))
                .expect("non-zero timeout"),
        )
        .await;
        tokio::task::yield_now().await;
        // Advance 2 ms past 2,000 ms -> timeout fires, keeps UI open with warning!
        tokio::time::advance(Duration::from_millis(2)).await;
        tokio::task::yield_now().await;

        // Wait a little longer to confirm it stayed open instead of exiting, then cancel cleanly.
        tokio::time::advance(Duration::from_millis(50)).await;
        cancel_driver.cancel();
        drop(ev_tx);
    });

    app.run_loop(
        &mut guard,
        &mut terminal,
        Some(ChannelEvents { rx: ev_rx }),
        || {
            let (_tx, rx2) = mpsc::unbounded_channel();
            ChannelEvents { rx: rx2 }
        },
        cancel,
    )
    .await
    .expect("run_loop exits on cancel");
    driver.await.expect("driver finishes");

    assert_eq!(
        backend.dispatches.lock().expect("lock").len(),
        1,
        "in-flight guard and 2 s timeout MUST NEVER duplicate or auto-resend the decision"
    );
    assert_eq!(
        app.state.feedback.current(Instant::now()),
        Some("Decision not confirmed. Check the session.")
    );
    let buf_txt = buffer_text(terminal.backend().buffer());
    assert!(
        buf_txt.contains("Decision not confirmed. Check the session."),
        "warning banner must render on screen when 2 s Quit wait times out"
    );
}

#[tokio::test(start_paused = true)]
async fn quit_during_pending_decision_exits_cleanly_when_acknowledged_before_2s() {
    let snap = demo_snapshot();
    let backend = Arc::new(StallingBackend::new(snap));
    let host = Arc::new(RecordingHost::new(dark_caps()));
    let runner: Arc<dyn ProgramRunner> = Arc::new(NoopRunner);
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let cancel = CancellationToken::new();

    let mut app = TuiApp::new(backend.clone(), host, runner, dark_caps(), TimeZone::UTC);
    let mut guard = TerminalGuard::enter(RecordingOsc8Ops::default()).expect("guard");
    let mut terminal = Terminal::new(TestBackend::new(120, 36)).expect("terminal");

    let release = backend.release.clone();
    let driver = tokio::spawn(async move {
        tokio::task::yield_now().await;
        let _ = ev_tx.send(Event::Key(key_press(CtKeyCode::Char('g'))));
        tokio::task::yield_now().await;
        let _ = ev_tx.send(Event::Key(key_press(CtKeyCode::Char('y'))));
        tokio::task::yield_now().await;
        let _ = ev_tx.send(Event::Key(key_press(CtKeyCode::Esc)));
        tokio::task::yield_now().await;
        let _ = ev_tx.send(Event::Key(key_press(CtKeyCode::Char('q'))));
        tokio::task::yield_now().await;

        // Backend acknowledges at 250 ms (< 2 s) -> TuiApp exits cleanly without cancel!
        tokio::time::advance(Duration::from_millis(250)).await;
        release.notify_one();
        tokio::task::yield_now().await;
        // Keep sender alive so channel EOF cannot prematurely terminate run_loop.
        tokio::time::sleep(Duration::from_secs(10)).await;
        drop(ev_tx);
    });

    app.run_loop(
        &mut guard,
        &mut terminal,
        Some(ChannelEvents { rx: ev_rx }),
        || {
            let (_tx, rx2) = mpsc::unbounded_channel();
            ChannelEvents { rx: rx2 }
        },
        cancel,
    )
    .await
    .expect("run_loop exits cleanly after fast ack");
    driver.abort();
    assert!(app.state.should_quit);
    assert_eq!(backend.dispatches.lock().expect("lock").len(), 1);
}

#[tokio::test(start_paused = true)]
#[allow(clippy::too_many_lines)]
async fn motion_highlight_999_vs_1000_ms_feedback_2999_vs_3000_ms_and_zero_idle_redraws() {
    let snap = demo_snapshot();
    let k_move = pr_key("acme", "api", 121);
    let mut st = make_state(dark_caps(), true);
    let t0 = Instant::now();
    st.sync_with_snapshot_at(&snap, t0);
    let _ = render_state_frame(&mut st, &snap, 120, 36, t0);
    assert!(
        st.motion.active_keys(t0).is_empty(),
        "initial load never highlights"
    );

    // Move an already-visible PR from NeedsYou -> WithAgent!
    let mut moved_snap = snap.clone();
    for item in &mut moved_snap.board.items {
        if item.key == k_move {
            item.group = AttentionGroup::WithAgent;
        }
    }
    st.sync_with_snapshot_at(&moved_snap, t0);
    assert!(
        st.motion
            .active_keys(t0 + MOTION_HIGHLIGHT_DURATION - Duration::from_millis(1))
            .contains(&k_move),
        "motion highlight must remain active at 999 ms"
    );
    let (buf_999, _) = render_state_frame(
        &mut st,
        &moved_snap,
        120,
        36,
        t0 + MOTION_HIGHLIGHT_DURATION - Duration::from_millis(1),
    );
    // Title row at 999 ms carries BOLD | UNDERLINED!
    let has_bold_underline = (0..buf_999.area.height).any(|y| {
        (0..buf_999.area.width).any(|x| {
            let c = &buf_999[(x, y)];
            c.modifier.contains(Modifier::BOLD) && c.modifier.contains(Modifier::UNDERLINED)
        })
    });
    assert!(
        has_bold_underline,
        "visible group move must highlight title BOLD | UNDERLINED at 999 ms"
    );

    // At exactly 1,000 ms -> cleared!
    st.expire_timers(t0 + MOTION_HIGHLIGHT_DURATION);
    assert!(
        st.motion
            .active_keys(t0 + MOTION_HIGHLIGHT_DURATION)
            .is_empty(),
        "motion highlight must clear at exactly 1,000 ms"
    );

    // motion = false suppresses and clears immediately!
    let mut no_motion_snap = moved_snap.clone();
    no_motion_snap.config.motion = false;
    for item in &mut no_motion_snap.board.items {
        if item.key == k_move {
            item.group = AttentionGroup::NeedsYou;
        }
    }
    st.sync_with_snapshot_at(&no_motion_snap, t0 + Duration::from_secs(2));
    assert!(
        st.motion
            .active_keys(t0 + Duration::from_secs(2))
            .is_empty()
    );

    // Feedback banner at 2,999 ms (active, footer hints disabled, keyboard active) vs 3,000 ms (cleared)!
    let tf = t0 + Duration::from_secs(5);
    st.show_feedback("No hold on this PR.", tf);
    let (fbuf, _) = render_state_frame(
        &mut st,
        &snap,
        120,
        36,
        tf + FEEDBACK_BANNER_DURATION - Duration::from_millis(1),
    );
    assert!(buffer_text(&fbuf).contains("No hold on this PR."));
    assert!(
        !st.hit_map
            .entries()
            .iter()
            .any(|h| matches!(h.target, HitTarget::FooterAction { .. })),
        "covered desktop footer hint pointer targets must be disabled while feedback banner is shown"
    );
    // Phone feedback banner keeps Back and paging targets active!
    st.phone_surface = PhoneSurface::Details;
    let (pbuf, _) = render_state_frame(
        &mut st,
        &snap,
        42,
        24,
        tf + FEEDBACK_BANNER_DURATION - Duration::from_millis(1),
    );
    assert!(buffer_text(&pbuf).contains("No hold on this PR."));
    assert!(
        find_hit_rect(&st.hit_map, |t| matches!(t, HitTarget::PhoneBack)).is_some(),
        "phone feedback banner must keep Back active"
    );

    st.expire_timers(tf + FEEDBACK_BANNER_DURATION);
    assert!(
        st.feedback.current(tf + FEEDBACK_BANNER_DURATION).is_none(),
        "feedback banner must clear at exactly 3,000 ms"
    );

    // Full TuiApp event loop: trigger a feedback banner + motion highlight, let both expire,
    // then advance 1 full virtual hour and prove ZERO extra idle redraws!
    let backend = Arc::new(StallingBackend::new(snap.clone()));
    let host = Arc::new(RecordingHost::new(dark_caps()));
    let runner: Arc<dyn ProgramRunner> = Arc::new(NoopRunner);
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let cancel = CancellationToken::new();

    let mut app = TuiApp::new(backend.clone(), host, runner, dark_caps(), TimeZone::UTC);
    let mut guard = TerminalGuard::enter(RecordingOsc8Ops::default()).expect("guard");
    let mut terminal = Terminal::new(TestBackend::new(120, 36)).expect("terminal");

    let cancel_driver = cancel.clone();
    let backend_driver = backend.clone();
    let moved_for_loop = moved_snap.clone();
    let driver = tokio::spawn(async move {
        tokio::task::yield_now().await; // render 1 (initial)
        // Trigger feedback banner via unavailable `a` on own PR, plus publish group move!
        let _ = ev_tx.send(Event::Key(key_press(CtKeyCode::Char('a'))));
        backend_driver.publish(moved_for_loop);
        tokio::task::yield_now().await;
        // Advance past both 1,000 ms motion and 3,000 ms feedback expiry!
        tokio::time::sleep(Duration::from_millis(1_000)).await;
        tokio::time::sleep(Duration::from_millis(2_500)).await;
        // Now completely idle for 1 virtual hour -> MUST trigger 0 extra renders!
        tokio::time::sleep(Duration::from_secs(3_600)).await;
        cancel_driver.cancel();
        drop(ev_tx);
    });

    app.run_loop(
        &mut guard,
        &mut terminal,
        Some(ChannelEvents { rx: ev_rx }),
        || {
            let (_tx, rx2) = mpsc::unbounded_channel();
            ChannelEvents { rx: rx2 }
        },
        cancel,
    )
    .await
    .expect("run_loop exits cleanly");
    driver.await.expect("driver done");

    assert!(
        app.state.render_count <= 5,
        "expected <= 5 bounded renders (initial + event + snapshot + 2 timer expirations) and 0 idle redraws across 1h, got {}",
        app.state.render_count
    );
    assert!(
        app.state.next_timer_deadline().is_none(),
        "no timers may remain armed once motion and feedback expire"
    );
}

#[tokio::test(start_paused = true)]
async fn osc8_hyperlinks_emitted_strictly_on_verified_hosts_using_pr_key_github_url() {
    let snap = demo_snapshot();
    let expected_url = pr_key("acme", "web-app", 95).github_url();

    for verified in [false, true] {
        let caps = HostCapabilities {
            osc8_hyperlinks: verified,
            ..dark_caps()
        };
        let backend = Arc::new(StallingBackend::new(snap.clone()));
        let host = Arc::new(RecordingHost::new(caps.clone()));
        let runner: Arc<dyn ProgramRunner> = Arc::new(NoopRunner);
        let ops = RecordingOsc8Ops::default();
        let links_handle = ops.links.clone();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();

        let mut app = TuiApp::new(backend, host, runner, caps, TimeZone::UTC);
        let mut guard = TerminalGuard::enter(ops).expect("guard");
        let mut terminal = Terminal::new(TestBackend::new(120, 36)).expect("terminal");

        let cancel_driver = cancel.clone();
        let driver = tokio::spawn(async move {
            tokio::task::yield_now().await;
            cancel_driver.cancel();
            drop(ev_tx);
        });

        app.run_loop(
            &mut guard,
            &mut terminal,
            Some(ChannelEvents { rx: ev_rx }),
            || {
                let (_tx, rx2) = mpsc::unbounded_channel();
                ChannelEvents { rx: rx2 }
            },
            cancel,
        )
        .await
        .expect("run_loop exits cleanly");
        driver.await.expect("driver finishes");

        let recorded = links_handle.lock().expect("lock").clone();
        if verified {
            assert!(
                !recorded.is_empty(),
                "verified OSC 8 host must emit clickable PR link"
            );
            assert!(
                recorded.iter().all(|(_, _, url, _)| url == &expected_url),
                "OSC 8 links must exclusively use PrKey::github_url(), got {recorded:?}"
            );
        } else {
            assert!(
                recorded.is_empty(),
                "unverified host MUST NEVER emit OSC 8 escape sequences, got {recorded:?}"
            );
        }
    }
}

//! Structured `insta` golden snapshot matrix for Riposte's baseline Ratatui dashboard (`#14`).
//!
//! Captures rendered text rows, compact per-row style runs (`fg`, `bg`, `modifiers`), cursor
//! position, and half-open hit rectangles (`[x, x+w) x [y, y+h) -> target`) against a frozen
//! `DemoBackend` using strictly invented names (`acme/*`, teams `WEB`/`API`/`KIT`, people Mina,
//! Jonas, and Aiko).

use std::fmt::Write as _;
use std::path::PathBuf;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::style::{Color, Modifier, Style};
use riposte_app::backend::{AutoExposureSnapshot, ConfigReloadErrorSnapshot, DashboardSnapshot};
use riposte_app::demo::{DEMO_FROZEN_EPOCH_SECS, DemoBackend};
use riposte_app::host::{ColorDepth, HostCapabilities, RgbColor, TerminalAppearance};
use riposte_core::board::{AttentionGroup, TeamAttentionCount};
use riposte_core::pull::PrKey;
use riposte_tui::theme::{
    BORDERLINE_DARK_BG, BORDERLINE_LIGHT_BG, REFERENCE_ANSI16_PALETTE, Theme, ThemeInput,
};
use riposte_tui::views::{
    DetailsActionKind, FocusedPane, HitMap, HitTarget, LayoutBreakpoint, PhoneSurface, ViewContext,
    render_dashboard,
};

// ---------------------------------------------------------------------------
// Structured golden snapshot serializer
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
            // Continuation cell of a 2-cell glyph is marked `Skip`; omit so visual columns match.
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

#[derive(Clone)]
struct RenderSpec<'a> {
    width: u16,
    height: u16,
    theme: Theme,
    phone_surface: PhoneSurface,
    focused_pane: FocusedPane,
    active_team_index: usize,
    selected_pr: Option<&'a PrKey>,
    list_scroll: usize,
    details_scroll: usize,
    done_today_expanded: bool,
}

fn render_and_serialize(snapshot: &DashboardSnapshot, spec: &RenderSpec<'_>) -> (String, HitMap) {
    let backend = TestBackend::new(spec.width, spec.height);
    let mut terminal = Terminal::new(backend).expect("test terminal initializes");
    let mut hit_map = HitMap::default();
    let mut breakpoint = LayoutBreakpoint::TooSmall;
    let mut rendered_buf = Buffer::empty(ratatui::layout::Rect::new(0, 0, spec.width, spec.height));

    let default_selected = snapshot.board.items.first().map(|i| &i.key);
    let selected = spec.selected_pr.or(default_selected);

    terminal
        .draw(|frame| {
            let ctx = ViewContext {
                active_team_index: spec.active_team_index,
                selected_pr: selected,
                focused_pane: spec.focused_pane,
                phone_surface: spec.phone_surface,
                list_scroll: spec.list_scroll,
                details_scroll: spec.details_scroll,
                done_today_expanded: spec.done_today_expanded,
                theme: &spec.theme,
                time_zone: &TimeZone::UTC,
            };
            let layout = render_dashboard(frame, snapshot, &ctx, &mut hit_map);
            breakpoint = layout.breakpoint;
            rendered_buf = frame.buffer_mut().clone();
        })
        .expect("render succeeds");

    // Invariant: every hit rectangle stays strictly within viewport bounds and has non-zero area.
    for hit in hit_map.entries() {
        assert!(hit.rect.width > 0 && hit.rect.height > 0);
        assert!(hit.rect.x + hit.rect.width <= spec.width);
        assert!(hit.rect.y + hit.rect.height <= spec.height);
    }

    let buf = &rendered_buf;
    // Global style & safety invariants verified on EVERY rendered golden frame:
    for y in 0..spec.height {
        for x in 0..spec.width {
            let cell = &buf[(x, y)];
            let sym = cell.symbol();
            assert!(
                !sym.chars().any(char::is_control),
                "control character leaked at ({x},{y}): {sym:?}"
            );
            // DIM is ONLY permitted on decorative rules, NEVER on words, readiness, or cursor!
            if cell.modifier.contains(Modifier::DIM) {
                assert!(
                    !sym.chars()
                        .any(|c| c.is_alphanumeric() || matches!(c, '▸' | '>' | '✓' | '✗' | '○')),
                    "DIM illegally applied to text/readiness/cursor {sym:?} at ({x},{y}) in mode {:?}",
                    spec.theme.mode()
                );
            }
            // When ANSI bold-to-bright mitigation is active, BOLD must NEVER appear on indices 0..=7!
            if spec.theme.avoids_bold_on_ansi_low() && matches!(cell.fg, Color::Indexed(0..=7)) {
                assert!(
                    !cell.modifier.contains(Modifier::BOLD),
                    "BOLD illegally applied to low ANSI color {:?} at ({x},{y})",
                    cell.fg
                );
            }
        }
    }

    let serialized = serialize_frame(buf, &spec.theme, breakpoint, None, &hit_map);
    (serialized, hit_map)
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
// Theme builders matching docs/design.md#golden-snapshots
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
fn theme_preset(name: &str, emoji: bool) -> Theme {
    let input = match name {
        "dark_rgb" => ThemeInput {
            capabilities: HostCapabilities {
                appearance: TerminalAppearance::Dark {
                    background: RgbColor::new(0x1E, 0x1E, 0x2E),
                },
                color_depth: ColorDepth::TrueColor,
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
                ..HostCapabilities::default()
            },
            bold_brightens_ansi: Some(true),
            ansi16_palette: Some(REFERENCE_ANSI16_PALETTE),
            ambiguous_wide: false,
            emoji,
        },
        "light_ansi16_nobright" => ThemeInput {
            capabilities: HostCapabilities {
                appearance: TerminalAppearance::Light {
                    background: RgbColor::new(0xFF, 0xFF, 0xFF),
                },
                color_depth: ColorDepth::Ansi16,
                ..HostCapabilities::default()
            },
            bold_brightens_ansi: Some(false),
            ansi16_palette: Some(REFERENCE_ANSI16_PALETTE),
            ambiguous_wide: false,
            emoji,
        },
        "dark_rgb_tint_rejected" => ThemeInput {
            capabilities: HostCapabilities {
                appearance: TerminalAppearance::Dark {
                    background: BORDERLINE_DARK_BG,
                },
                color_depth: ColorDepth::TrueColor,
                ..HostCapabilities::default()
            },
            bold_brightens_ansi: Some(false),
            ansi16_palette: None,
            ambiguous_wide: false,
            emoji,
        },
        "light_rgb_tint_rejected" => ThemeInput {
            capabilities: HostCapabilities {
                appearance: TerminalAppearance::Light {
                    background: BORDERLINE_LIGHT_BG,
                },
                color_depth: ColorDepth::TrueColor,
                ..HostCapabilities::default()
            },
            bold_brightens_ansi: Some(false),
            ansi16_palette: None,
            ambiguous_wide: false,
            emoji,
        },
        "native_plain" => ThemeInput {
            capabilities: HostCapabilities {
                appearance: TerminalAppearance::Unknown,
                color_depth: ColorDepth::TrueColor,
                ..HostCapabilities::default()
            },
            bold_brightens_ansi: None,
            ansi16_palette: None,
            ambiguous_wide: false,
            emoji,
        },
        "plain_ascii_wide" => ThemeInput {
            capabilities: HostCapabilities {
                appearance: TerminalAppearance::Unknown,
                color_depth: ColorDepth::NoColor,
                no_color: true,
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
    };
    Theme::resolve(&input)
}

fn demo_snapshot() -> DashboardSnapshot {
    (*DemoBackend::new().current_snapshot()).clone()
}

// ---------------------------------------------------------------------------
// 1. Populated board matrix: all sizes x Base (emoji on/off) + Indexed (emoji on)
// ---------------------------------------------------------------------------

#[test]
fn golden_board_populated_base_and_indexed_matrix() {
    let snap = demo_snapshot();
    let sizes = [(120u16, 36u16), (80, 28), (42, 24)];

    for (w, h) in sizes {
        for theme_name in ["dark_rgb", "light_rgb", "no_color"] {
            for (emoji, emoji_tag) in [(true, "emoji_on"), (false, "emoji_off")] {
                let mut s = snap.clone();
                s.config.emoji = emoji;
                let spec = RenderSpec {
                    width: w,
                    height: h,
                    theme: theme_preset(theme_name, emoji),
                    phone_surface: PhoneSurface::List,
                    focused_pane: FocusedPane::List,
                    active_team_index: 0,
                    selected_pr: None,
                    list_scroll: 0,
                    details_scroll: 0,
                    done_today_expanded: false,
                };
                let (rendered, _) = render_and_serialize(&s, &spec);
                let name = format!("board__populated__{w}x{h}__{theme_name}__{emoji_tag}");
                assert_named_snapshot(&name, &rendered);
            }
        }

        for theme_name in ["dark_256", "light_256", "dark_ansi16", "light_ansi16"] {
            let spec = RenderSpec {
                width: w,
                height: h,
                theme: theme_preset(theme_name, true),
                phone_surface: PhoneSurface::List,
                focused_pane: FocusedPane::List,
                active_team_index: 0,
                selected_pr: None,
                list_scroll: 0,
                details_scroll: 0,
                done_today_expanded: false,
            };
            let (rendered, _) = render_and_serialize(&snap, &spec);
            let name = format!("board__populated__{w}x{h}__{theme_name}__emoji_on");
            assert_named_snapshot(&name, &rendered);
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Phone details & history + expanded Done today + selected question
// ---------------------------------------------------------------------------

#[test]
fn golden_phone_details_history_and_expanded_done_today() {
    let snap = demo_snapshot();

    // Phone PR details at 42x24: verify exact button rows (9-11 through 21-23, 4 positions apart).
    let details_spec = RenderSpec {
        width: 42,
        height: 24,
        theme: theme_preset("dark_rgb", true),
        phone_surface: PhoneSurface::Details,
        focused_pane: FocusedPane::Details,
        active_team_index: 0,
        selected_pr: None,
        list_scroll: 0,
        details_scroll: 0,
        done_today_expanded: false,
    };
    let (rendered_details, hits) = render_and_serialize(&snap, &details_spec);
    let go_hit = hits
        .entries()
        .iter()
        .find(|h| {
            matches!(
                h.target,
                HitTarget::DetailsAction {
                    action: DetailsActionKind::GoAhead { .. },
                    ..
                }
            )
        })
        .expect("Go ahead button hit recorded");
    let stop_hit = hits
        .entries()
        .iter()
        .find(|h| {
            matches!(
                h.target,
                HitTarget::DetailsAction {
                    action: DetailsActionKind::StopSession { .. },
                    ..
                }
            )
        })
        .expect("Stop session button hit recorded");
    assert_eq!(go_hit.rect.y, 9);
    assert_eq!(go_hit.rect.height, 3);
    assert_eq!(stop_hit.rect.y, 21);
    assert_eq!(stop_hit.rect.height, 3);
    assert_named_snapshot(
        "phone_details__hold__42x24__dark_rgb__emoji_on",
        &rendered_details,
    );

    // Phone History surface at 42x24.
    let hist_spec = RenderSpec {
        phone_surface: PhoneSurface::History,
        ..details_spec
    };
    let (rendered_hist, _) = render_and_serialize(&snap, &hist_spec);
    assert_named_snapshot(
        "phone_history__hold__42x24__dark_rgb__emoji_on",
        &rendered_hist,
    );

    // Wide expanded Done today + selected Question PR (acme/api#121).
    let q_key = PrKey::parse("acme/api#121").expect("valid key");
    let expanded_spec = RenderSpec {
        width: 120,
        height: 36,
        theme: theme_preset("dark_rgb", true),
        phone_surface: PhoneSurface::List,
        focused_pane: FocusedPane::Details,
        active_team_index: 0,
        selected_pr: Some(&q_key),
        list_scroll: 0,
        details_scroll: 0,
        done_today_expanded: true,
    };
    let (rendered_exp, _) = render_and_serialize(&snap, &expanded_spec);
    assert_named_snapshot(
        "board__question_expanded_done__120x36__dark_rgb__emoji_on",
        &rendered_exp,
    );
}

// ---------------------------------------------------------------------------
// 3. Edge states: empty attention, no PRs, offline, signed out, auto warning, reload error
// ---------------------------------------------------------------------------

#[test]
fn golden_edge_states_across_sizes() {
    let base = demo_snapshot();
    let sizes = [(120u16, 36u16), (80, 28), (42, 24)];

    // 3a. Empty attention (0 Needs you, other groups intact).
    let mut empty_attention = base.clone();
    empty_attention
        .board
        .items
        .retain(|item| item.group != AttentionGroup::NeedsYou);
    empty_attention.board.all_needs_you_count = 0;
    for tc in &mut empty_attention.board.team_counts {
        tc.needs_you_count = 0;
    }

    // 3b. No open PRs (keeping Done today rows).
    let mut no_open_prs = base.clone();
    no_open_prs
        .board
        .items
        .retain(|item| item.group == AttentionGroup::DoneToday);
    no_open_prs.board.all_needs_you_count = 0;
    for tc in &mut no_open_prs.board.team_counts {
        tc.needs_you_count = 0;
    }

    // 3c. Offline with saved cache.
    let mut offline_cached = base.clone();
    offline_cached.refresh.offline_since =
        Timestamp::from_second(DEMO_FROZEN_EPOCH_SECS - 28 * 60).ok();

    // 3d. Signed out.
    let mut signed_out = base.clone();
    signed_out.refresh.signed_out = true;

    // 3e. Pinned finish = "auto" warning.
    let mut auto_warning = base.clone();
    auto_warning.config.auto_exposure = Some(AutoExposureSnapshot {
        exposure_id: 1,
        newly_exposed_teams: vec!["API".to_owned()],
        newly_exposed_repos: Vec::new(),
    });

    // 3f. Config reload error.
    let mut reload_error = base;
    reload_error.config.reload_error = Some(ConfigReloadErrorSnapshot {
        file: PathBuf::from("/home/user/.config/riposte/config.toml"),
        line: 8,
        message: "unknown setting \"respond_witin\"".to_owned(),
        suggestion: Some("Did you mean \"respond_within\"?".to_owned()),
    });

    let states = [
        ("empty_attention", &empty_attention),
        ("no_open_prs", &no_open_prs),
        ("offline_cached", &offline_cached),
        ("signed_out", &signed_out),
        ("pinned_auto_warning", &auto_warning),
        ("reload_error", &reload_error),
    ];

    for (state_name, snap) in states {
        for (w, h) in sizes {
            let spec = RenderSpec {
                width: w,
                height: h,
                theme: theme_preset("dark_rgb", true),
                phone_surface: PhoneSurface::List,
                focused_pane: FocusedPane::List,
                active_team_index: 0,
                selected_pr: None,
                list_scroll: 0,
                details_scroll: 0,
                done_today_expanded: false,
            };
            let (rendered, _) = render_and_serialize(snap, &spec);
            let name = format!("board__{state_name}__{w}x{h}__dark_rgb__emoji_on");
            assert_named_snapshot(&name, &rendered);
        }
    }
}

// ---------------------------------------------------------------------------
// 4. Too-small suppression & resize recovery (37x16, 38x15, 36x14, 38x16)
// ---------------------------------------------------------------------------

#[test]
fn golden_too_small_and_recovery() {
    let snap = demo_snapshot();
    for (w, h, state_tag) in [
        (37u16, 16u16, "too_small"),
        (38, 15, "too_small"),
        (36, 14, "too_small"),
        (38, 16, "recovery"),
    ] {
        let spec = RenderSpec {
            width: w,
            height: h,
            theme: theme_preset("dark_rgb", true),
            phone_surface: PhoneSurface::List,
            focused_pane: FocusedPane::List,
            active_team_index: 0,
            selected_pr: None,
            list_scroll: 0,
            details_scroll: 0,
            done_today_expanded: false,
        };
        let (rendered, hits) = render_and_serialize(&snap, &spec);
        if state_tag == "too_small" {
            assert!(
                hits.entries().is_empty(),
                "too-small viewport must suspend all hit actions"
            );
        } else {
            assert!(
                !hits.entries().is_empty(),
                "38x16 recovery must restore interactive hit targets"
            );
        }
        let name = format!("board__{state_tag}__{w}x{h}__dark_rgb__emoji_on");
        assert_named_snapshot(&name, &rendered);
    }

    // Too-small with pinned auto warning retains 1-line warning above resize box.
    let mut with_auto = snap;
    with_auto.config.auto_exposure = Some(AutoExposureSnapshot {
        exposure_id: 2,
        newly_exposed_teams: vec!["API".to_owned()],
        newly_exposed_repos: Vec::new(),
    });
    let spec = RenderSpec {
        width: 36,
        height: 14,
        theme: theme_preset("dark_rgb", true),
        phone_surface: PhoneSurface::List,
        focused_pane: FocusedPane::List,
        active_team_index: 0,
        selected_pr: None,
        list_scroll: 0,
        details_scroll: 0,
        done_today_expanded: false,
    };
    let (rendered, _) = render_and_serialize(&with_auto, &spec);
    assert_named_snapshot(
        "board__too_small_auto__36x14__dark_rgb__emoji_on",
        &rendered,
    );
}

// ---------------------------------------------------------------------------
// 5. Theme edge goldens: tint rejection, NativePlain, ANSI bold-bright, ASCII wide
// ---------------------------------------------------------------------------

#[test]
fn golden_theme_edge_cases() {
    let snap = demo_snapshot();
    let sizes = [(120u16, 36u16), (80, 28), (42, 24)];

    for (theme_name, emoji, emoji_tag) in [
        ("dark_rgb_tint_rejected", true, "emoji_on"),
        ("light_rgb_tint_rejected", true, "emoji_on"),
        ("native_plain", true, "emoji_on"),
        ("light_ansi16", true, "emoji_on"),
        ("light_ansi16_nobright", true, "emoji_on"),
        ("plain_ascii_wide", false, "emoji_off"),
    ] {
        for (w, h) in sizes {
            let mut s = snap.clone();
            s.config.emoji = emoji;
            let spec = RenderSpec {
                width: w,
                height: h,
                theme: theme_preset(theme_name, emoji),
                phone_surface: PhoneSurface::List,
                focused_pane: FocusedPane::List,
                active_team_index: 0,
                selected_pr: None,
                list_scroll: 0,
                details_scroll: 0,
                done_today_expanded: false,
            };
            let (rendered, _) = render_and_serialize(&s, &spec);
            let name = format!("board__theme_edge__{w}x{h}__{theme_name}__{emoji_tag}");
            assert_named_snapshot(&name, &rendered);
        }
    }
}

// ---------------------------------------------------------------------------
// 6. Unicode combining/wide glyphs + wrapped status + many tabs across boundary widths
// ---------------------------------------------------------------------------

#[test]
fn golden_unicode_wrapping_and_boundary_widths() {
    let mut snap = demo_snapshot();
    // Inject long combining/wide Unicode title + long wrappable status on API-408 (acme/api#121)
    // while active team is API (index 2) so both windowed tabs AND Unicode row wrapping/truncation
    // are exercised in the visible list and details across every boundary width!
    let api_key = PrKey::parse("acme/api#121").expect("valid key");
    if let Some(api_item) = snap.board.items.iter_mut().find(|i| i.key == api_key) {
        api_item.title =
            "API-408 Cafe\u{0301} 日本語タイトル multi-segment archive export review".to_owned();
        api_item.status_sentence =
            "Antigravity asks \u{2014} Include archived 日本語 records across billing exports?"
                .to_owned();
    }
    snap.config.team_keys = vec![
        "WEB".to_owned(),
        "API".to_owned(),
        "KIT".to_owned(),
        "OPS".to_owned(),
        "DATA".to_owned(),
        "AUTH".to_owned(),
    ];
    snap.board.team_counts = snap
        .config
        .team_keys
        .iter()
        .enumerate()
        .map(|(i, k)| TeamAttentionCount {
            key: k.clone(),
            needs_you_count: usize::from(i < 3),
        })
        .collect();
    snap.config.auto_exposure = Some(AutoExposureSnapshot {
        exposure_id: 9,
        newly_exposed_teams: vec!["API".to_owned(), "KIT".to_owned()],
        newly_exposed_repos: Vec::new(),
    });

    for (w, h) in [
        (38u16, 16u16),
        (69, 24),
        (70, 16),
        (109, 28),
        (110, 16),
        (120, 36),
    ] {
        let spec = RenderSpec {
            width: w,
            height: h,
            theme: theme_preset("dark_rgb", true),
            phone_surface: PhoneSurface::List,
            focused_pane: FocusedPane::List,
            active_team_index: 2,
            selected_pr: Some(&api_key),
            list_scroll: 0,
            details_scroll: 0,
            done_today_expanded: false,
        };
        let (rendered, _) = render_and_serialize(&snap, &spec);
        let name = format!("board__unicode_many_tabs__{w}x{h}__dark_rgb__emoji_on");
        assert_named_snapshot(&name, &rendered);
    }
}

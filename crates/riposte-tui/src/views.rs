//! Responsive Ratatui views (wide, medium, narrow phone, and too-small), top notice bands,
//! row-budget shedding, grapheme-safe truncation/wrapping, and unified half-open cell hit mapping.
//!
//! Implements the exact coordinates, spacing, row shedding tiers, and visual vocabulary specified
//! in `docs/design.md`.

use std::collections::BTreeSet;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use ratatui::Frame;
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use riposte_app::backend::{DashboardSnapshot, PrDetailSnapshot};
use riposte_app::config::{KeyAction, KeyCode, Keymap};
use riposte_core::agent::{
    AgentProvider, FinishMode, HoldVerification, Role, SessionSignal, WorkflowKind,
};
use riposte_core::board::{
    AttentionGroup, AttentionReason, BoardItem, DEFAULT_DONE_TODAY_CAP, OverviewFactKind,
    OverviewFactTone, format_age_label, format_compact_age,
};
use riposte_core::clean::clean_single_line;
use riposte_core::pull::{
    PendingReviewsSummary, PrEvent, PrEventKind, PrKey, ReadinessState, ReviewTarget, ReviewVerdict,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::dialogs::{ModalRenderOutput, render_top_modal};
use crate::interaction::{FindFilter, InFlightTracker, ModalFrame, PhoneMenuAction};
use crate::theme::{
    ChromeGlyphs, EMOJI_APPROVED, EMOJI_ASKS, EMOJI_CHANGES_REQUESTED, EMOJI_COMMENTED,
    EMOJI_DONE_TODAY, EMOJI_FIXED, EMOJI_MERGED, EMOJI_NEEDS_YOU, EMOJI_REVIEWED, EMOJI_RIPOSTE,
    EMOJI_WAITING, EMOJI_WITH_AGENT, Theme, ThemeRole,
};

/// Minimum supported terminal width in cells (`docs/design.md#layout-geometry`).
pub const MIN_TERMINAL_WIDTH: u16 = 38;

/// Minimum supported terminal height in cells (`docs/design.md#layout-geometry`).
pub const MIN_TERMINAL_HEIGHT: u16 = 16;

/// Minimum terminal width for the Wide two-column layout (`docs/design.md#layout-geometry`).
pub const WIDE_MIN_WIDTH: u16 = 110;

/// Minimum terminal width for the Medium stacked desktop layout (`docs/design.md#layout-geometry`).
pub const MEDIUM_MIN_WIDTH: u16 = 70;

const MIN_ROW_LEFT_WIDTH: usize = 12;
const MIN_ROW_META_GAP: usize = 2;

// ---------------------------------------------------------------------------
// Focus, phone surface, and unified half-open cell HitMap
// ---------------------------------------------------------------------------

/// Active desktop pane receiving scroll and navigation emphasis.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum FocusedPane {
    /// Pull request attention list.
    #[default]
    List,
    /// Selected pull request details pane.
    Details,
}

/// Active narrow/phone surface (one surface visible at a time).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PhoneSurface {
    /// Scrollable pull request card list.
    #[default]
    List,
    /// Single-PR details and full-width 3-row action buttons.
    Details,
    /// Scrollable newest-first PR timeline history.
    History,
}

/// Hit-testing z-order layer (topmost layer wins pointer/tap lookup).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HitLayer {
    /// Main board, details, tabs, and footer controls.
    Board = 0,
    /// Top notice band controls.
    Notice = 1,
    /// Floating modal/dialog/sheet controls (reserved for `#15`).
    Overlay = 2,
}

/// Interactive action exposed in desktop or phone Details.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DetailsActionKind {
    /// Open commit-pinned Go ahead review for a specific hold revision.
    GoAhead {
        /// Stable hold identity.
        hold_id: String,
        /// Monotonic hold revision.
        revision: u64,
        /// Owning local session identifier.
        session_id: String,
    },
    /// Open Not yet deferral sheet for a specific hold revision.
    NotYet {
        /// Stable hold identity.
        hold_id: String,
        /// Monotonic hold revision.
        revision: u64,
        /// Owning local session identifier.
        session_id: String,
    },
    /// Open calling-you-in question sheet for a specific question revision.
    AnswerQuestion {
        /// Stable question identity.
        question_id: String,
        /// Monotonic question revision.
        revision: u64,
        /// Owning local session identifier.
        session_id: String,
    },
    /// Focus or attach to an active linked session.
    OpenAgent {
        /// Owning local session identifier.
        session_id: String,
    },
    /// Open the validated canonical GitHub PR URL in the browser.
    OpenBrowser,
    /// Review stopping a specific active linked session.
    StopSession {
        /// Owning local session identifier.
        session_id: String,
    },
    /// Start an eligible workflow with explicit finish mode.
    StartWorkflow {
        /// Workflow skill.
        workflow: WorkflowKind,
        /// Finish mode (`Hold` or `Auto`).
        finish: FinishMode,
    },
    /// Open the coding agent provider picker for the next launch.
    PickAgent,
}

/// Stable identity-carrying target recorded in [`HitMap`] during rendering.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HitTarget {
    /// Notice band entry (carries `exposure_id` when it is the pinned auto warning).
    Notice {
        /// Zero-based index among active notices.
        index: usize,
        /// Monotonic auto-exposure identifier if this is the pinned auto warning.
        exposure_id: Option<u64>,
    },
    /// Team tab (`0` = `All`, `1..=N` = configured team index).
    TeamTab {
        /// Tab index.
        index: usize,
    },
    /// Windowed tab bar previous-tab control.
    TeamTabPrev,
    /// Windowed tab bar next-tab control.
    TeamTabNext,
    /// Pull request list row or phone card.
    PrRow {
        /// Stable pull request key.
        pr_key: PrKey,
    },
    /// Toggle expanding/collapsing `Done today` beyond the default 5-item cap.
    ToggleDoneToday,
    /// Focus the desktop Details pane.
    FocusDetails,
    /// Specific action inside Details targeting `pr_key` and stable session/decision identity.
    DetailsAction {
        /// Target pull request key.
        pr_key: PrKey,
        /// Action identity.
        action: DetailsActionKind,
    },
    /// Desktop footer shortcut hint.
    FooterAction {
        /// Bound key action.
        action: KeyAction,
    },
    /// Phone header `← Back` zone.
    PhoneBack,
    /// Phone Details header `History` zone.
    PhoneHistory,
    /// Phone `▲ more` paging zone.
    PhonePageUp,
    /// Phone `▼ more` paging zone.
    PhonePageDown,
    /// Phone `Find` zone.
    PhoneFind,
    /// Phone `Menu` zone.
    PhoneMenu,
    /// Clear active Find filter from board or empty search state.
    FilterClear,
    /// Phone middle feedback banner tap target for inspecting full text.
    FeedbackBanner,
    /// Back / Cancel / Close target inside the topmost modal layer.
    ModalBack,
    /// Page-up control inside an overflowing modal or phone sheet.
    ModalPageUp,
    /// Page-down control inside an overflowing modal or phone sheet.
    ModalPageDown,
    /// Selectable option row or button (`0..4`) inside Question, Not yet, or Agent picker.
    ModalOption {
        /// Zero-based displayed option index.
        index: usize,
    },
    /// Open custom reply / note editor inside Question or Not yet.
    ModalReply,
    /// Delegate decision back to the coding agent inside Question.
    ModalDelegate,
    /// Open active agent session from a terminal permission, sign-in, or stopped prompt.
    ModalOpenAgent {
        /// Owning local session identifier.
        session_id: String,
        /// Target pull request key.
        pr_key: PrKey,
    },
    /// Focus or interact with the active inline editor field.
    ModalEditorField,
    /// Submit non-empty text from the active reply/note Editor.
    ModalSend,
    /// Explicit Go-ahead confirmation targeting the exact viewed hold revision and 40-char SHA.
    ModalConfirmGoAhead {
        /// Stable hold identity.
        hold_id: String,
        /// Exact hold revision.
        revision: u64,
        /// Owning local session identifier.
        session_id: String,
        /// Target pull request key.
        pr_key: PrKey,
        /// Full 40-character lowercase hex commit SHA.
        head_sha: String,
    },
    /// Explicit Stop-session confirmation targeting the exact viewed session identity.
    ModalConfirmStop {
        /// Owning local session identifier.
        session_id: String,
        /// Target pull request key.
        pr_key: PrKey,
    },
    /// Reset transient per-PR agent override to configured provider (`0 Use configured agent`).
    PickerReset,
    /// Apply current Find query to the board (distinct from [`Self::SearchClear`]).
    SearchApply,
    /// Clear current Find query (distinct from [`Self::SearchApply`]).
    SearchClear,
    /// Select a preview row inside the Find modal.
    SearchPreviewRow {
        /// Previewed pull request key.
        pr_key: PrKey,
    },
    /// Acknowledge newly exposed `finish = "auto"` scopes after scrolling through all of them.
    NoticeAcknowledge {
        /// Monotonic auto-exposure identifier.
        exposure_id: u64,
    },
    /// Action button inside the keyboard-free Phone Menu sheet.
    PhoneMenuItem {
        /// Selected menu action.
        action: PhoneMenuAction,
    },
    /// Navigate to older ISO week on Week view.
    WeekOlder,
    /// Navigate to newer ISO week on Week view.
    WeekNewer,
    /// Write weekly report draft on Week view.
    WeekWriteReport,
    /// Open saved weekly report on Week view.
    WeekOpenReport,
}

/// Half-open cell rectangle `[x, x + width) × [y, y + height)` mapped to a [`HitTarget`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitRect {
    /// Layer owning this interactive rectangle.
    pub layer: HitLayer,
    /// Half-open cell rectangle clipped to the visible surface.
    pub rect: Rect,
    /// Target identity invoked on activation.
    pub target: HitTarget,
}

impl HitRect {
    /// Returns `true` when `(col, row)` falls inside `[x, x+width) × [y, y+height)`.
    pub const fn contains(&self, col: u16, row: u16) -> bool {
        let right = self.rect.x.saturating_add(self.rect.width);
        let bottom = self.rect.y.saturating_add(self.rect.height);
        col >= self.rect.x && col < right && row >= self.rect.y && row < bottom
    }
}

/// Unified hit map rebuilt on every render pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HitMap {
    entries: Vec<HitRect>,
}

impl HitMap {
    /// Clears all recorded rectangles before starting a new frame render.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Records a half-open cell rectangle clipped to `clip`, ignoring empty rectangles.
    pub fn push_clipped(&mut self, layer: HitLayer, rect: Rect, clip: Rect, target: HitTarget) {
        let clipped = rect.intersection(clip);
        if clipped.width == 0 || clipped.height == 0 {
            return;
        }
        self.entries.push(HitRect {
            layer,
            rect: clipped,
            target,
        });
    }

    /// Returns all recorded hit rectangles in draw order.
    pub fn entries(&self) -> &[HitRect] {
        &self.entries
    }

    /// Resolves `(col, row)` strictly against active layers (no click-through behind overlays).
    ///
    /// When an [`HitLayer::Overlay`] is present, [`HitLayer::Board`] underneath is blocked while
    /// pinned [`HitLayer::Notice`] bands above overlays remain interactive.
    pub fn hit_test(&self, col: u16, row: u16) -> Option<&HitRect> {
        let has_overlay = self.entries.iter().any(|e| e.layer == HitLayer::Overlay);
        self.entries
            .iter()
            .rev()
            .filter(|e| (!has_overlay || e.layer != HitLayer::Board) && e.contains(col, row))
            .max_by_key(|e| e.layer)
    }
}

// ---------------------------------------------------------------------------
// Breakpoint layout geometry (`docs/design.md#layout-geometry`)
// ---------------------------------------------------------------------------

/// Responsive layout mode chosen strictly in `docs/design.md` priority order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LayoutBreakpoint {
    /// Terminal smaller than `38 × 16`; actions suspended.
    TooSmall,
    /// Phone / narrow layout (`38 <= W <= 69`, `H >= 16`).
    Narrow,
    /// Stacked desktop layout (`70 <= W <= 109`, `H >= 16`).
    Medium,
    /// Side-by-side desktop layout (`W >= 110`, `H >= 16`).
    Wide,
}

/// Resolved scroll offsets and maximum valid bounds produced by the render pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScrollBounds {
    /// Clamped/adjusted list scroll offset actually rendered.
    pub list_scroll: usize,
    /// Maximum valid list scroll offset for the rendered list viewport.
    pub max_list_scroll: usize,
    /// Suggested page step when paging the list viewport (minimum 1 when scrollable).
    pub list_page_step: usize,
    /// Clamped/adjusted details or phone history scroll offset actually rendered.
    pub details_scroll: usize,
    /// Maximum valid details or phone history scroll offset for the rendered viewport.
    pub max_details_scroll: usize,
    /// Suggested page step when paging details or phone history (minimum 1 when scrollable).
    pub details_page_step: usize,
    /// Next aligned page-down offset for details/history when more content exists below.
    pub details_next_page: Option<usize>,
    /// Previous aligned page-up offset for details/history when scrolled past the top.
    pub details_prev_page: Option<usize>,
}

/// Computed cell rectangles and resolved scroll bounds for a single dashboard frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardLayout {
    /// Active responsive breakpoint.
    pub breakpoint: LayoutBreakpoint,
    /// Reserved top notice band (`height == 0` when no notices are active).
    pub notices: Rect,
    /// Header band (tabs and freshness; 2 rows desktop, 3 rows phone).
    pub header: Rect,
    /// Pull request list inner area (excluding outer desktop rails).
    pub list: Rect,
    /// Divider cell column (Wide) or row (Medium); zero-sized on Narrow/TooSmall.
    pub divider: Rect,
    /// Pull request details inner area (excluding outer desktop rails).
    pub details: Rect,
    /// Footer band (2 rows desktop, 3 rows phone list, empty on phone details/history).
    pub footer: Rect,
    /// Outer frame area below the top notice band.
    pub frame: Rect,
    /// Resolved scroll offsets and maximum scroll bounds from rendering this frame.
    pub scroll: ScrollBounds,
}

/// Resolves exact layout rectangles using widened integer percentage math (`floor(n * s / 100)`)
/// and Ratatui [`Layout`] constraints matching `docs/design.md#layout-geometry`.
#[allow(clippy::too_many_lines)]
pub fn compute_board_layout(
    area: Rect,
    notice_count: usize,
    has_pinned_auto: bool,
    phone_surface: PhoneSurface,
) -> BoardLayout {
    let w = area.width;
    let h = area.height;

    // 1. Too small (`W < 38 || H < 16`) tested first.
    if w < MIN_TERMINAL_WIDTH || h < MIN_TERMINAL_HEIGHT {
        let notice_h = u16::from(has_pinned_auto && h > 0);
        let notices = Rect::new(area.x, area.y, w, notice_h);
        let frame = Rect::new(area.x, area.y + notice_h, w, h.saturating_sub(notice_h));
        return BoardLayout {
            breakpoint: LayoutBreakpoint::TooSmall,
            notices,
            header: Rect::default(),
            list: Rect::default(),
            divider: Rect::default(),
            details: Rect::default(),
            footer: Rect::default(),
            frame,
            scroll: ScrollBounds::default(),
        };
    }

    // Reserve top notices L(B): desktop 1 line per notice up to 2; phone single 3-row band.
    let is_narrow = w < MEDIUM_MIN_WIDTH;
    let notice_h: u16 = if notice_count == 0 {
        0
    } else if is_narrow {
        3
    } else {
        u16::try_from(notice_count.min(2)).unwrap_or(2)
    };

    let [notices, frame] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(notice_h), Constraint::Min(0)])
        .areas(area);

    // 2. Wide (`W >= 110`).
    if w >= WIDE_MIN_WIDTH {
        let [header, body, footer] = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(2),
                Constraint::Min(10),
                Constraint::Length(2),
            ])
            .areas(frame);
        let inner_w = w.saturating_sub(2);
        let list_w = percent_floor(55, inner_w);
        let [_, list, divider, details, _] = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(1),
                Constraint::Length(list_w),
                Constraint::Length(1),
                Constraint::Min(47),
                Constraint::Length(1),
            ])
            .areas(body);
        return BoardLayout {
            breakpoint: LayoutBreakpoint::Wide,
            notices,
            header,
            list,
            divider,
            details,
            footer,
            frame,
            scroll: ScrollBounds::default(),
        };
    }

    // 3. Medium (`70 <= W <= 109`).
    if w >= MEDIUM_MIN_WIDTH {
        let [header, body, footer] = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(2),
                Constraint::Min(5),
                Constraint::Length(2),
            ])
            .areas(frame);
        let list_h = percent_floor(55, body.height.saturating_sub(1));
        let [list_band, divider, details_band] = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(list_h),
                Constraint::Length(1),
                Constraint::Min(4),
            ])
            .areas(body);
        let inner_w = w.saturating_sub(2);
        let list = Rect::new(list_band.x + 1, list_band.y, inner_w, list_band.height);
        let details = Rect::new(
            details_band.x + 1,
            details_band.y,
            inner_w,
            details_band.height,
        );
        return BoardLayout {
            breakpoint: LayoutBreakpoint::Medium,
            notices,
            header,
            list,
            divider,
            details,
            footer,
            frame,
            scroll: ScrollBounds::default(),
        };
    }

    // 4. Narrow / Phone (`38 <= W <= 69`).
    match phone_surface {
        PhoneSurface::List => {
            let [header, list, footer] = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(3),
                    Constraint::Min(7),
                    Constraint::Length(3),
                ])
                .areas(frame);
            BoardLayout {
                breakpoint: LayoutBreakpoint::Narrow,
                notices,
                header,
                list,
                divider: Rect::default(),
                details: Rect::default(),
                footer,
                frame,
                scroll: ScrollBounds::default(),
            }
        }
        PhoneSurface::Details | PhoneSurface::History => {
            let [header, details] = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(3), Constraint::Min(10)])
                .areas(frame);
            BoardLayout {
                breakpoint: LayoutBreakpoint::Narrow,
                notices,
                header,
                list: Rect::default(),
                divider: Rect::default(),
                details,
                footer: Rect::default(),
                frame,
                scroll: ScrollBounds::default(),
            }
        }
    }
}

fn percent_floor(percent: u16, total: u16) -> u16 {
    let val = (u32::from(percent) * u32::from(total)) / 100;
    u16::try_from(val).unwrap_or(total)
}

// ---------------------------------------------------------------------------
// View input parameters & top notices
// ---------------------------------------------------------------------------

/// Immutable local presentation state supplied to [`render_dashboard`].
#[derive(Debug, Clone)]
pub struct ViewContext<'a> {
    /// Active team tab index (`0` = `All`, `1..=N` = team `index - 1`).
    pub active_team_index: usize,
    /// Currently selected pull request key, if any.
    pub selected_pr: Option<&'a PrKey>,
    /// Active desktop focused pane (`List` or `Details`).
    pub focused_pane: FocusedPane,
    /// Active phone surface (`List`, `Details`, or `History`).
    pub phone_surface: PhoneSurface,
    /// Vertical scroll offset in the pull request list.
    pub list_scroll: usize,
    /// Vertical scroll offset in the details (or phone history) pane.
    pub details_scroll: usize,
    /// Whether `Done today` is expanded past the default 5-item cap.
    pub done_today_expanded: bool,
    /// Resolved accessible theme and chrome glyph set.
    pub theme: &'a Theme,
    /// Explicit local timezone for `HH:MM` display formatting.
    pub time_zone: &'a TimeZone,
}

/// Verified-host `OSC 8` pull request hyperlink recorded during rendering exclusively when
/// `HostCapabilities::osc8_hyperlinks == true` using [`PrKey::github_url`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Osc8Link {
    /// Starting terminal column.
    pub col: u16,
    /// Terminal row.
    pub row: u16,
    /// Exact unobstructed cell width rendered in the frame buffer.
    pub width: u16,
    /// Validated pull request key (`url = pr_key.github_url()`).
    pub pr_key: PrKey,
    /// Final unobstructed visible sanitized link text rendered at `(col, row)`.
    pub label: String,
    /// Visual style applied to the cell run.
    pub style: Style,
}

/// Resolved scroll bounds and completion visibility reported back from rendering the top modal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModalScrollUpdate {
    /// Clamped vertical scroll offset actually rendered.
    pub scroll: usize,
    /// Maximum valid scroll offset for the modal viewport.
    pub max_scroll: usize,
    /// Page step for `PgUp` / `PgDn`.
    pub page_step: usize,
    /// Next aligned page-down offset (for phone button paging).
    pub next_page: Option<usize>,
    /// Previous aligned page-up offset (for phone button paging).
    pub prev_page: Option<usize>,
    /// `true` when the very bottom of the modal content was rendered on screen.
    pub reached_end: bool,
    /// `true` when the last affected `finish = "auto"` scope line in Notices was rendered.
    pub auto_scopes_reached_end: bool,
}

/// Additional interactive state supplied to [`render_dashboard_with_state`].
#[derive(Debug, Clone, Default)]
pub struct OverlayContext<'a> {
    /// Active applied Find filter on the board, if any.
    pub applied_filter: Option<&'a FindFilter>,
    /// Transient per-PR coding agent picker override, if any.
    pub picker_override: Option<(&'a PrKey, AgentProvider)>,
    /// Pull requests currently highlighted by the 1,000 ms motion group-transition timer.
    pub highlighted_prs: Option<&'a BTreeSet<PrKey>>,
    /// Active 3,000 ms transient feedback banner message, if any.
    pub feedback_message: Option<&'a str>,
    /// Active modal layer stack (topmost entry renders over the board or replaces phone surface).
    pub modal_stack: &'a [ModalFrame],
    /// Active in-flight action tracker disabling duplicate submissions in open modals.
    pub in_flight: Option<&'a InFlightTracker>,
    /// Whether the terminal host verified `OSC 8` hyperlink support.
    pub osc8_hyperlinks: bool,
}

/// Complete output of [`render_dashboard_with_state`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InteractiveRenderResult {
    /// Resolved board/details layout rectangles and scroll bounds.
    pub board: BoardLayout,
    /// Exact pull requests and attention groups rendered on screen in the list viewport.
    pub rendered_list_prs: Vec<(PrKey, AttentionGroup)>,
    /// Scroll bounds and end-visibility update for the topmost modal, if open.
    pub modal_scroll: Option<ModalScrollUpdate>,
    /// Verified-host `OSC 8` pull request hyperlinks (empty when `osc8_hyperlinks == false`).
    pub osc8_links: Vec<Osc8Link>,
    /// Active text insertion caret coordinate when Editor or Search is focused.
    pub cursor: Option<(u16, u16)>,
    /// `true` when the top pinned `finish = "auto"` banner displayed every affected scope in full
    /// (governing last-priority Escape acknowledgement vs opening Notices).
    pub auto_banner_fully_visible: bool,
}

#[derive(Debug, Clone)]
struct BannerNotice {
    title: String,
    body: String,
    desktop_line: String,
    compact_desktop_line: String,
    role: ThemeRole,
    exposure_id: Option<u64>,
}

#[allow(clippy::too_many_lines)]
fn collect_notices(
    snapshot: &DashboardSnapshot,
    tz: &TimeZone,
    g: &ChromeGlyphs,
) -> Vec<BannerNotice> {
    let mut notices = Vec::new();
    let dot = g.mid_dot;

    // 1. Pinned finish = "auto" warning (ALWAYS first, ONLY notice using NeedsYou yellow!).
    if let Some(exp) = &snapshot.config.auto_exposure {
        let mut scopes = Vec::new();
        for team in &exp.newly_exposed_teams {
            scopes.push(clean_single_line(team));
        }
        for repo in &exp.newly_exposed_repos {
            scopes.push(clean_single_line(repo));
        }
        let scope_label = if scopes.is_empty() {
            "configured scope".to_owned()
        } else {
            scopes.join(", ")
        };
        let scope_count = scopes.len().max(1);
        let title = format!("Needs you {dot} Auto enabled for {scope_label}");
        let body = "Agents can finish without asking.".to_owned();
        let desktop_line = format!(
            "Needs you {dot} Auto enabled for {scope_label}. Agents can finish without asking."
        );
        let compact_desktop_line = format!(
            "Needs you {dot} Auto enabled for {scope_count} {}. Press ! to review.",
            if scope_count == 1 { "scope" } else { "scopes" }
        );
        notices.push(BannerNotice {
            title,
            body,
            desktop_line,
            compact_desktop_line,
            role: ThemeRole::NeedsYou,
            exposure_id: Some(exp.exposure_id),
        });
    }

    // 2. Config reload error (Bad role, never yellow).
    if let Some(err) = &snapshot.config.reload_error {
        let filename = err
            .file
            .file_name()
            .and_then(|n| n.to_str())
            .map_or_else(|| "config.toml".to_owned(), clean_single_line);
        let detail = err
            .suggestion
            .as_deref()
            .map(clean_single_line)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| clean_single_line(&err.message));
        let line = format!("Line {} in {filename}. {detail}", err.line);
        notices.push(BannerNotice {
            title: format!("Config error {dot} line {}", err.line),
            body: line.clone(),
            desktop_line: line,
            compact_desktop_line: format!("Config error on line {} in {filename}.", err.line),
            role: ThemeRole::Bad,
            exposure_id: None,
        });
    }

    // 3. Signed out (Bad role).
    if snapshot.refresh.signed_out {
        notices.push(BannerNotice {
            title: "Signed out".to_owned(),
            body: "Run gh auth login, then refresh.".to_owned(),
            desktop_line: "Signed out. Run gh auth login, then refresh.".to_owned(),
            compact_desktop_line: "Signed out. Run gh auth login.".to_owned(),
            role: ThemeRole::Bad,
            exposure_id: None,
        });
    }

    // 4. Offline (Text/Quiet role, NEVER yellow!).
    if let Some(since) = snapshot.refresh.offline_since {
        let hhmm = format_local_hhmm(since, tz);
        let body = if snapshot.refresh.has_cache {
            "Showing saved PRs. Refresh to retry.".to_owned()
        } else {
            "No saved PRs. Refresh when online.".to_owned()
        };
        let desktop_line = format!("Offline since {hhmm}. {body}");
        notices.push(BannerNotice {
            title: format!("Offline since {hhmm}"),
            body,
            desktop_line,
            compact_desktop_line: format!("Offline since {hhmm}."),
            role: ThemeRole::Text,
            exposure_id: None,
        });
    }

    // 5. Rate limited.
    if snapshot.refresh.rate_limited {
        let body = snapshot.refresh.rate_limit_retry_at.map_or_else(
            || "Rate limited. Retrying soon.".to_owned(),
            |retry| {
                format!(
                    "Rate limited. Retrying at {}.",
                    format_local_hhmm(retry, tz)
                )
            },
        );
        notices.push(BannerNotice {
            title: "Rate limited".to_owned(),
            body: body.clone(),
            desktop_line: body,
            compact_desktop_line: "Rate limited.".to_owned(),
            role: ThemeRole::Text,
            exposure_id: None,
        });
    }

    // 6. Weekly report reminder (never yellow).
    if snapshot.report.reminder_due {
        let body = "Time to draft your week.".to_owned();
        notices.push(BannerNotice {
            title: "Weekly report".to_owned(),
            body: body.clone(),
            desktop_line: body.clone(),
            compact_desktop_line: body,
            role: ThemeRole::Text,
            exposure_id: None,
        });
    }

    notices
}

// ---------------------------------------------------------------------------
// Public entry point: render_dashboard
// ---------------------------------------------------------------------------

/// Renders the responsive Riposte baseline dashboard into `frame`, rebuilding `hit_map` with exact
/// half-open cell rectangles and returning the resolved [`BoardLayout`].
pub fn render_dashboard(
    frame: &mut Frame<'_>,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    hit_map: &mut HitMap,
) -> BoardLayout {
    render_dashboard_with_state(frame, snapshot, ctx, &OverlayContext::default(), hit_map).board
}

/// Renders the complete interactive Riposte dashboard in a single pass.
///
/// Includes applied Find highlights, 1,000 ms motion highlights, 3,000 ms feedback banners,
/// modal/phone overlays, verified-host `OSC 8` hyperlink metadata, and rebuilt `hit_map`.
#[allow(clippy::too_many_lines)]
pub fn render_dashboard_with_state(
    frame: &mut Frame<'_>,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    hit_map: &mut HitMap,
) -> InteractiveRenderResult {
    hit_map.clear();
    let area = frame.area();
    let notices = collect_notices(snapshot, ctx.time_zone, ctx.theme.glyphs());
    let has_pinned_auto = snapshot.config.auto_exposure.is_some();
    let mut layout = compute_board_layout(area, notices.len(), has_pinned_auto, ctx.phone_surface);

    let buf = frame.buffer_mut();
    let mut rendered_list_prs = Vec::new();
    let mut osc8_links = Vec::new();
    let mut modal_scroll = None;
    let mut cursor = None;
    let auto_banner_fully_visible;

    match layout.breakpoint {
        LayoutBreakpoint::TooSmall => {
            render_too_small(buf, layout, &notices, ctx.theme);
            return InteractiveRenderResult {
                board: layout,
                rendered_list_prs,
                modal_scroll: None,
                osc8_links,
                cursor: None,
                auto_banner_fully_visible: false,
            };
        }
        LayoutBreakpoint::Wide => {
            auto_banner_fully_visible =
                render_desktop_notices(buf, layout.notices, &notices, ctx.theme, hit_map);
            let active_tab_span = render_desktop_header(buf, layout, snapshot, ctx, hit_map);
            render_wide_frame_borders(buf, layout, active_tab_span, ctx.theme);
            let list_state = render_desktop_list(
                buf,
                layout.list,
                snapshot,
                ctx,
                overlay,
                &mut rendered_list_prs,
                hit_map,
            );
            let details_state = render_wide_details(
                buf,
                layout.details,
                snapshot,
                ctx,
                overlay,
                &mut osc8_links,
                hit_map,
            );
            render_desktop_footer(buf, layout, snapshot, ctx, overlay, hit_map);
            layout.scroll = ScrollBounds {
                list_scroll: list_state.resolved_scroll,
                max_list_scroll: list_state.max_scroll,
                list_page_step: list_state.page_step,
                ..details_state
            };
        }
        LayoutBreakpoint::Medium => {
            auto_banner_fully_visible =
                render_desktop_notices(buf, layout.notices, &notices, ctx.theme, hit_map);
            let active_tab_span = render_desktop_header(buf, layout, snapshot, ctx, hit_map);
            render_medium_frame_borders(buf, layout, active_tab_span, ctx.theme);
            let list_state = render_desktop_list(
                buf,
                layout.list,
                snapshot,
                ctx,
                overlay,
                &mut rendered_list_prs,
                hit_map,
            );
            render_medium_divider(buf, layout.divider, ctx, list_state, hit_map);
            let details_state = render_medium_details(
                buf,
                layout.details,
                snapshot,
                ctx,
                overlay,
                &mut osc8_links,
                hit_map,
            );
            render_desktop_footer(buf, layout, snapshot, ctx, overlay, hit_map);
            layout.scroll = ScrollBounds {
                list_scroll: list_state.resolved_scroll,
                max_list_scroll: list_state.max_scroll,
                list_page_step: list_state.page_step,
                ..details_state
            };
        }
        LayoutBreakpoint::Narrow => {
            auto_banner_fully_visible =
                render_phone_notices(buf, layout.notices, &notices, ctx.theme, hit_map);
            if overlay.modal_stack.is_empty() {
                layout.scroll = match ctx.phone_surface {
                    PhoneSurface::List => render_phone_list_surface(
                        buf,
                        layout,
                        snapshot,
                        ctx,
                        overlay,
                        &mut rendered_list_prs,
                        hit_map,
                    ),
                    PhoneSurface::Details => render_phone_details_surface(
                        buf,
                        layout,
                        snapshot,
                        ctx,
                        overlay,
                        &mut osc8_links,
                        hit_map,
                    ),
                    PhoneSurface::History => {
                        render_phone_history_surface(buf, layout, snapshot, ctx, overlay, hit_map)
                    }
                };
            }
        }
    }

    if let Some(top_modal) = overlay.modal_stack.last() {
        let ModalRenderOutput {
            panel_rect,
            scroll,
            cursor: modal_cursor,
        } = render_top_modal(buf, layout, snapshot, ctx, overlay, top_modal, hit_map);
        modal_scroll = Some(scroll);
        cursor = modal_cursor;
        // Drop any underlying OSC 8 hyperlink overlapping a floating modal or replaced phone surface.
        if layout.breakpoint == LayoutBreakpoint::Narrow {
            osc8_links.clear();
        } else {
            osc8_links.retain(|link| {
                let link_end = link.col.saturating_add(link.width.max(1));
                let row_overlaps = link.row >= panel_rect.y && link.row < panel_rect.bottom();
                let col_overlaps = link.col < panel_rect.right() && link_end > panel_rect.x;
                !(row_overlaps && col_overlaps)
            });
        }
    }

    if let Some((cx, cy)) = cursor {
        frame.set_cursor_position((cx, cy));
    }

    InteractiveRenderResult {
        board: layout,
        rendered_list_prs,
        modal_scroll,
        osc8_links,
        cursor,
        auto_banner_fully_visible,
    }
}

// ---------------------------------------------------------------------------
// Too-small screen (`W < 38 || H < 16`)
// ---------------------------------------------------------------------------

fn render_too_small(
    buf: &mut Buffer,
    layout: BoardLayout,
    notices: &[BannerNotice],
    theme: &Theme,
) {
    let g = theme.glyphs();
    // Retain pinned auto warning as a single top line if active.
    if layout.notices.height > 0
        && let Some(first) = notices.first()
    {
        let fitted = truncate_to_width(
            &first.compact_desktop_line,
            usize::from(layout.notices.width),
            theme,
        );
        put_str_clipped(
            buf,
            layout.notices.x,
            layout.notices.y,
            layout.notices.right(),
            &fitted,
            theme.bold(first.role),
            theme,
        );
    }

    let rect = layout.frame;
    if rect.width == 0 || rect.height == 0 {
        return;
    }

    let msg = format!("Resize to 38 {} 16.", g.times);
    let line_style = theme.style(ThemeRole::Lines);
    let text_style = theme.style(ThemeRole::Text);

    if rect.width >= 2 && rect.height >= 2 {
        draw_box(buf, rect, line_style, g);
        let inner = Rect::new(
            rect.x + 1,
            rect.y + 1,
            rect.width.saturating_sub(2),
            rect.height.saturating_sub(2),
        );
        if inner.width > 0 && inner.height > 0 {
            let fitted = truncate_to_width(&msg, usize::from(inner.width), theme);
            let msg_w = u16::try_from(theme.display_width(&fitted)).unwrap_or(inner.width);
            let start_x = inner.x + inner.width.saturating_sub(msg_w) / 2;
            let mid_y = inner.y + inner.height / 2;
            put_str_clipped(
                buf,
                start_x,
                mid_y,
                inner.right(),
                &fitted,
                text_style,
                theme,
            );
        }
    } else {
        let fitted = truncate_to_width(&msg, usize::from(rect.width), theme);
        put_str_clipped(
            buf,
            rect.x,
            rect.y,
            rect.right(),
            &fitted,
            text_style,
            theme,
        );
    }
}

// ---------------------------------------------------------------------------
// Top notice bands (desktop & phone)
// ---------------------------------------------------------------------------

fn render_desktop_notices(
    buf: &mut Buffer,
    area: Rect,
    notices: &[BannerNotice],
    theme: &Theme,
    hit_map: &mut HitMap,
) -> bool {
    if area.height == 0 || area.width == 0 || notices.is_empty() {
        return false;
    }
    let mut auto_fully_visible = false;
    let max_rows = usize::from(area.height).min(notices.len());
    for (idx, notice) in notices.iter().take(max_rows).enumerate() {
        let row_y = area.y + u16::try_from(idx).unwrap_or(0);
        let extra = if idx + 1 == max_rows && notices.len() > max_rows {
            format!(" (+{})", notices.len() - max_rows)
        } else {
            String::new()
        };
        let avail = usize::from(area.width).saturating_sub(2);
        let candidate = format!("{}{extra}", notice.desktop_line);
        let fits_full = theme.display_width(&candidate) <= avail;
        if notice.exposure_id.is_some() {
            auto_fully_visible = fits_full;
        }
        let chosen = if fits_full {
            candidate
        } else {
            truncate_to_width(
                &format!("{}{extra}", notice.compact_desktop_line),
                avail,
                theme,
            )
        };
        let style = if notice.role == ThemeRole::NeedsYou {
            theme.bold(ThemeRole::NeedsYou)
        } else {
            theme.style(notice.role)
        };
        put_str_clipped(
            buf,
            area.x.saturating_add(1),
            row_y,
            area.right().saturating_sub(1),
            &chosen,
            style,
            theme,
        );
        hit_map.push_clipped(
            HitLayer::Notice,
            Rect::new(area.x, row_y, area.width, 1),
            area,
            HitTarget::Notice {
                index: idx,
                exposure_id: notice.exposure_id,
            },
        );
    }
    auto_fully_visible
}

fn render_phone_notices(
    buf: &mut Buffer,
    area: Rect,
    notices: &[BannerNotice],
    theme: &Theme,
    hit_map: &mut HitMap,
) -> bool {
    if area.height < 3 || area.width < 4 || notices.is_empty() {
        return false;
    }
    let g = theme.glyphs();
    let first = &notices[0];
    let border_style = if first.role == ThemeRole::NeedsYou {
        theme.style(ThemeRole::NeedsYou)
    } else {
        theme.style(ThemeRole::Lines)
    };
    draw_box(buf, area, border_style, g);

    let extra = if notices.len() > 1 {
        format!(" (+{})", notices.len() - 1)
    } else {
        String::new()
    };
    let raw_title = format!("{}{extra}", first.title);
    let title_budget = usize::from(area.width).saturating_sub(5);
    let auto_fully_visible =
        first.exposure_id.is_some() && theme.display_width(&raw_title) <= title_budget;
    let title = truncate_to_width(&raw_title, title_budget, theme);
    let title_style = if first.role == ThemeRole::NeedsYou {
        theme.bold(ThemeRole::NeedsYou)
    } else {
        theme.style(first.role)
    };
    let mut x = area.x + 2;
    x = put_str_clipped(
        buf,
        x,
        area.y,
        area.right().saturating_sub(2),
        " ",
        title_style,
        theme,
    );
    x = put_str_clipped(
        buf,
        x,
        area.y,
        area.right().saturating_sub(2),
        &title,
        title_style,
        theme,
    );
    let _ = put_str_clipped(
        buf,
        x,
        area.y,
        area.right().saturating_sub(2),
        " ",
        title_style,
        theme,
    );

    let body_fitted = truncate_to_width(
        &first.body,
        usize::from(area.width).saturating_sub(4),
        theme,
    );
    put_str_clipped(
        buf,
        area.x + 2,
        area.y + 1,
        area.right().saturating_sub(2),
        &body_fitted,
        theme.style(ThemeRole::Text),
        theme,
    );

    hit_map.push_clipped(
        HitLayer::Notice,
        area,
        area,
        HitTarget::Notice {
            index: 0,
            exposure_id: first.exposure_id,
        },
    );
    auto_fully_visible
}

// ---------------------------------------------------------------------------
// Header tabs & freshness (`docs/design.md#layout-geometry`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct TabDescriptor {
    index: usize,
    name: String,
    count: usize,
}

impl TabDescriptor {
    fn full_label(&self) -> String {
        format!("{} ({})", self.name, self.count)
    }

    fn shortened_label(&self, max_w: usize, theme: &Theme) -> String {
        let count_suffix = format!(" ({})", self.count);
        let suffix_w = theme.display_width(&count_suffix);
        if suffix_w >= max_w {
            return truncate_to_width(count_suffix.trim_start(), max_w, theme);
        }
        let name_budget = max_w - suffix_w;
        let name = truncate_to_width(&self.name, name_budget, theme);
        format!("{name}{count_suffix}")
    }
}

fn build_tabs(snapshot: &DashboardSnapshot) -> Vec<TabDescriptor> {
    let mut tabs = vec![TabDescriptor {
        index: 0,
        name: "All".to_owned(),
        count: snapshot.board.all_needs_you_count,
    }];
    // Below two configured teams show only the total (`docs/design.md#layout-geometry`).
    if snapshot.config.team_keys.len() >= 2 {
        for (i, team_key) in snapshot.config.team_keys.iter().enumerate() {
            let count = snapshot
                .board
                .team_counts
                .iter()
                .find(|tc| tc.key.eq_ignore_ascii_case(team_key))
                .map_or(0, |tc| tc.needs_you_count);
            tabs.push(TabDescriptor {
                index: i + 1,
                name: clean_single_line(team_key),
                count,
            });
        }
    }
    tabs
}

fn format_freshness(snapshot: &DashboardSnapshot, tz: &TimeZone) -> String {
    if snapshot.refresh.signed_out {
        return "Signed out".to_owned();
    }
    if snapshot.refresh.offline_since.is_some() {
        return "Offline".to_owned();
    }
    if snapshot.refresh.refreshing {
        return snapshot.refresh.last_complete_refresh_at.map_or_else(
            || "Refreshing".to_owned(),
            |ts| format!("From {}", format_local_hhmm(ts, tz)),
        );
    }
    let Some(last) = snapshot.refresh.last_complete_refresh_at else {
        return "Not loaded".to_owned();
    };
    let elapsed_secs = snapshot
        .captured_at
        .as_second()
        .saturating_sub(last.as_second());
    if elapsed_secs < 120 {
        "Up to date".to_owned()
    } else if elapsed_secs < 3_600 {
        format!("Updated {} min ago", elapsed_secs / 60)
    } else {
        format!("From {}", format_local_hhmm(last, tz))
    }
}

#[derive(Debug, Clone, Copy)]
struct ActiveTabSpan {
    x: u16,
    width: u16,
}

#[allow(clippy::too_many_lines)]
fn render_desktop_header(
    buf: &mut Buffer,
    layout: BoardLayout,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    hit_map: &mut HitMap,
) -> Option<ActiveTabSpan> {
    let header = layout.header;
    if header.height < 2 || header.width < 10 {
        return None;
    }
    let theme = ctx.theme;
    let g = theme.glyphs();
    let y = header.y;
    let line_style = theme.style(ThemeRole::Lines);

    // Draw full top rule first: ╭─ ... ─╮
    put_str_clipped(
        buf,
        header.x,
        y,
        header.right(),
        g.top_left,
        line_style,
        theme,
    );
    for col in (header.x + 1)..header.right().saturating_sub(1) {
        put_str_clipped(buf, col, y, header.right(), g.h_rule, line_style, theme);
    }
    put_str_clipped(
        buf,
        header.right().saturating_sub(1),
        y,
        header.right(),
        g.top_right,
        line_style,
        theme,
    );

    let tabs = build_tabs(snapshot);
    let active_idx = ctx.active_team_index.min(tabs.len().saturating_sub(1));
    let brand = format!("{}Riposte", theme.emoji_prefix(EMOJI_RIPOSTE));
    let brand_w = theme.display_width(&brand);
    let freshness = format_freshness(snapshot, ctx.time_zone);
    let fresh_w = theme.display_width(&freshness);

    // Inner budget inside `╭─` (2 cells left) and `╮` (1 cell right).
    let inner_start = header.x + 2;
    let inner_end = header.right().saturating_sub(1);
    let inner_w = usize::from(inner_end.saturating_sub(inner_start));

    let all_tab_w = |sep: usize| -> usize {
        tabs.iter()
            .enumerate()
            .map(|(i, t)| theme.display_width(&t.full_label()) + if i > 0 { sep } else { 0 })
            .sum()
    };

    // Cramped fallback cascade (`docs/design.md#layout-geometry`):
    // 1. brand + 4-space sep + all tabs + freshness
    // 2. brand + 2-space sep + all tabs + freshness
    // 3. drop brand -> all tabs + freshness
    // 4. drop freshness -> all tabs
    // 5. window around active tab with prev/next controls
    let (show_brand, show_freshness, tab_sep, windowed) =
        if 1 + brand_w + 4 + all_tab_w(4) + 3 + fresh_w < inner_w {
            (true, true, 4usize, false)
        } else if 1 + brand_w + 2 + all_tab_w(2) + 3 + fresh_w < inner_w {
            (true, true, 2usize, false)
        } else if 1 + all_tab_w(2) + 3 + fresh_w < inner_w {
            (false, true, 2usize, false)
        } else if 1 + all_tab_w(2) < inner_w {
            (false, false, 2usize, false)
        } else {
            (false, false, 2usize, true)
        };

    let mut cur_x = put_str_clipped(
        buf,
        inner_start,
        y,
        inner_end,
        " ",
        theme.style(ThemeRole::Text),
        theme,
    );
    if show_brand {
        cur_x = put_str_clipped(
            buf,
            cur_x,
            y,
            inner_end,
            &brand,
            theme.bold(ThemeRole::Text),
            theme,
        );
        let pad = " ".repeat(tab_sep);
        cur_x = put_str_clipped(
            buf,
            cur_x,
            y,
            inner_end,
            &pad,
            theme.style(ThemeRole::Text),
            theme,
        );
    }

    let tabs_max_x = if show_freshness {
        let fresh_start = inner_end.saturating_sub(u16::try_from(fresh_w + 2).unwrap_or(0));
        let fresh_style = if snapshot.refresh.signed_out {
            theme.style(ThemeRole::Bad)
        } else {
            theme.style(ThemeRole::Quiet)
        };
        let fx = put_str_clipped(buf, fresh_start, y, inner_end, " ", fresh_style, theme);
        let fx = put_str_clipped(buf, fx, y, inner_end, &freshness, fresh_style, theme);
        let _ = put_str_clipped(buf, fx, y, inner_end, " ", fresh_style, theme);
        fresh_start.saturating_sub(1)
    } else {
        inner_end
    };

    if windowed {
        render_windowed_tabs(
            buf, cur_x, y, tabs_max_x, &tabs, active_idx, theme, header, hit_map,
        )
    } else {
        render_tab_run(
            buf, cur_x, y, tabs_max_x, &tabs, active_idx, tab_sep, theme, header, hit_map,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn render_tab_run(
    buf: &mut Buffer,
    mut cur_x: u16,
    y: u16,
    max_x: u16,
    tabs: &[TabDescriptor],
    active_idx: usize,
    sep: usize,
    theme: &Theme,
    clip: Rect,
    hit_map: &mut HitMap,
) -> Option<ActiveTabSpan> {
    let mut active_span = None;
    let sep_str = " ".repeat(sep);
    for (pos, tab) in tabs.iter().enumerate() {
        if pos > 0 {
            cur_x = put_str_clipped(
                buf,
                cur_x,
                y,
                max_x,
                &sep_str,
                theme.style(ThemeRole::Text),
                theme,
            );
        }
        let start_x = cur_x;
        cur_x = draw_single_tab(
            buf,
            cur_x,
            y,
            max_x,
            tab,
            tab.index == active_idx,
            None,
            theme,
        );
        let width = cur_x.saturating_sub(start_x);
        if tab.index == active_idx {
            active_span = Some(ActiveTabSpan { x: start_x, width });
        }
        // Desktop pointer hit target: tab label with 1 pad cell on each side.
        let hit_x = start_x.saturating_sub(1);
        let hit_w = width.saturating_add(2);
        hit_map.push_clipped(
            HitLayer::Board,
            Rect::new(hit_x, y, hit_w, 1),
            clip,
            HitTarget::TeamTab { index: tab.index },
        );
    }
    // Single space trailing after last tab so rule doesn't collide.
    let _ = put_str_clipped(
        buf,
        cur_x,
        y,
        max_x,
        " ",
        theme.style(ThemeRole::Text),
        theme,
    );
    active_span
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_windowed_tabs(
    buf: &mut Buffer,
    start_x: u16,
    y: u16,
    max_x: u16,
    tabs: &[TabDescriptor],
    active_idx: usize,
    theme: &Theme,
    clip: Rect,
    hit_map: &mut HitMap,
) -> Option<ActiveTabSpan> {
    let g = theme.glyphs();
    let avail = usize::from(max_x.saturating_sub(start_x));
    if avail < 4 || tabs.is_empty() {
        return None;
    }

    let nav_w = 2usize; // "← " and " →"
    let mid_budget = avail.saturating_sub(nav_w * 2);

    // Expand window symmetrically around active_idx while tabs fit.
    let mut lo = active_idx;
    let mut hi = active_idx;
    let mut used = theme.display_width(&tabs[active_idx].full_label());
    let mut try_right = true;
    while used < mid_budget {
        let mut expanded = false;
        if try_right && hi + 1 < tabs.len() {
            let w = 2 + theme.display_width(&tabs[hi + 1].full_label());
            if used + w <= mid_budget {
                hi += 1;
                used += w;
                expanded = true;
            }
        } else if !try_right && lo > 0 {
            let w = 2 + theme.display_width(&tabs[lo - 1].full_label());
            if used + w <= mid_budget {
                lo -= 1;
                used += w;
                expanded = true;
            }
        }
        try_right = !try_right;
        if !expanded {
            // Try the other side once before breaking.
            if lo > 0 {
                let w = 2 + theme.display_width(&tabs[lo - 1].full_label());
                if used + w <= mid_budget {
                    lo -= 1;
                    used += w;
                    continue;
                }
            }
            if hi + 1 < tabs.len() {
                let w = 2 + theme.display_width(&tabs[hi + 1].full_label());
                if used + w <= mid_budget {
                    hi += 1;
                    used += w;
                    continue;
                }
            }
            break;
        }
    }

    let mut cur_x = start_x;
    let has_prev = lo > 0;
    let prev_style = if has_prev {
        theme.style(ThemeRole::Text)
    } else {
        theme.style(ThemeRole::Quiet)
    };
    let prev_x = cur_x;
    cur_x = put_str_clipped(buf, cur_x, y, max_x, g.arrow_left, prev_style, theme);
    cur_x = put_str_clipped(buf, cur_x, y, max_x, " ", prev_style, theme);
    if has_prev {
        hit_map.push_clipped(
            HitLayer::Board,
            Rect::new(prev_x, y, cur_x.saturating_sub(prev_x), 1),
            clip,
            HitTarget::TeamTabPrev,
        );
    }

    let mut active_span = None;
    let right_nav_start = max_x.saturating_sub(2);
    for (offset, tab) in tabs[lo..=hi].iter().enumerate() {
        if offset > 0 {
            cur_x = put_str_clipped(
                buf,
                cur_x,
                y,
                right_nav_start,
                "  ",
                theme.style(ThemeRole::Text),
                theme,
            );
        }
        let tab_start = cur_x;
        let single_max = if lo == hi {
            Some(usize::from(right_nav_start.saturating_sub(cur_x)))
        } else {
            None
        };
        cur_x = draw_single_tab(
            buf,
            cur_x,
            y,
            right_nav_start,
            tab,
            tab.index == active_idx,
            single_max,
            theme,
        );
        let width = cur_x.saturating_sub(tab_start);
        if tab.index == active_idx {
            active_span = Some(ActiveTabSpan {
                x: tab_start,
                width,
            });
        }
        hit_map.push_clipped(
            HitLayer::Board,
            Rect::new(tab_start.saturating_sub(1), y, width.saturating_add(2), 1),
            clip,
            HitTarget::TeamTab { index: tab.index },
        );
    }

    let has_next = hi + 1 < tabs.len();
    let next_style = if has_next {
        theme.style(ThemeRole::Text)
    } else {
        theme.style(ThemeRole::Quiet)
    };
    let nx = put_str_clipped(buf, right_nav_start, y, max_x, " ", next_style, theme);
    let nx_end = put_str_clipped(buf, nx, y, max_x, g.arrow_right, next_style, theme);
    if has_next {
        hit_map.push_clipped(
            HitLayer::Board,
            Rect::new(
                right_nav_start,
                y,
                nx_end.saturating_sub(right_nav_start),
                1,
            ),
            clip,
            HitTarget::TeamTabNext,
        );
    }

    active_span
}

#[allow(clippy::too_many_arguments)]
fn draw_single_tab(
    buf: &mut Buffer,
    start_x: u16,
    y: u16,
    max_x: u16,
    tab: &TabDescriptor,
    is_active: bool,
    max_label_w: Option<usize>,
    theme: &Theme,
) -> u16 {
    let label = max_label_w.map_or_else(
        || tab.full_label(),
        |limit| tab.shortened_label(limit, theme),
    );
    let name_style = if is_active {
        theme.bold(ThemeRole::Text)
    } else {
        theme.style(ThemeRole::Quiet)
    };
    if let Some((prefix, count_part)) = label.rsplit_once(" (") {
        let x = put_str_clipped(buf, start_x, y, max_x, prefix, name_style, theme);
        let x = put_str_clipped(buf, x, y, max_x, " ", name_style, theme);
        let count_style = if tab.count > 0 {
            if is_active {
                theme.bold(ThemeRole::NeedsYou)
            } else {
                theme.style(ThemeRole::NeedsYou)
            }
        } else {
            name_style
        };
        let count_str = format!("({count_part}");
        put_str_clipped(buf, x, y, max_x, &count_str, count_style, theme)
    } else {
        put_str_clipped(buf, start_x, y, max_x, &label, name_style, theme)
    }
}

// ---------------------------------------------------------------------------
// Desktop outer borders & dividers
// ---------------------------------------------------------------------------

fn render_wide_frame_borders(
    buf: &mut Buffer,
    layout: BoardLayout,
    active_tab: Option<ActiveTabSpan>,
    theme: &Theme,
) {
    let g = theme.glyphs();
    let line_style = theme.style(ThemeRole::Lines);
    let sep_y = layout.header.y + 1;
    let div_x = layout.divider.x;

    // Header separator row with heavy underline under active tab and ┬ at divider.
    draw_horizontal_border(
        buf,
        layout.frame.x,
        sep_y,
        layout.frame.width,
        g.tee_left,
        g.h_rule,
        g.tee_right,
        line_style,
        theme,
    );
    if div_x > layout.frame.x && div_x < layout.frame.right().saturating_sub(1) {
        put_str_clipped(
            buf,
            div_x,
            sep_y,
            layout.frame.right(),
            g.tee_top,
            line_style,
            theme,
        );
    }
    if let Some(span) = active_tab {
        draw_active_tab_underline(buf, sep_y, span, layout.frame, theme);
    }

    // Side rails & center vertical divider across body.
    let body_top = layout.list.y;
    let body_bottom = layout.list.bottom();
    for y in body_top..body_bottom {
        put_str_clipped(
            buf,
            layout.frame.x,
            y,
            layout.frame.right(),
            g.v_rule,
            line_style,
            theme,
        );
        put_str_clipped(
            buf,
            div_x,
            y,
            layout.frame.right(),
            g.v_rule,
            line_style,
            theme,
        );
        put_str_clipped(
            buf,
            layout.frame.right().saturating_sub(1),
            y,
            layout.frame.right(),
            g.v_rule,
            line_style,
            theme,
        );
    }

    // Footer top rule with ┴ at divider.
    let footer_sep_y = layout.footer.y;
    draw_horizontal_border(
        buf,
        layout.frame.x,
        footer_sep_y,
        layout.frame.width,
        g.tee_left,
        g.h_rule,
        g.tee_right,
        line_style,
        theme,
    );
    if div_x > layout.frame.x && div_x < layout.frame.right().saturating_sub(1) {
        put_str_clipped(
            buf,
            div_x,
            footer_sep_y,
            layout.frame.right(),
            g.tee_bottom,
            line_style,
            theme,
        );
    }
}

fn render_medium_frame_borders(
    buf: &mut Buffer,
    layout: BoardLayout,
    active_tab: Option<ActiveTabSpan>,
    theme: &Theme,
) {
    let g = theme.glyphs();
    let line_style = theme.style(ThemeRole::Lines);
    let sep_y = layout.header.y + 1;

    draw_horizontal_border(
        buf,
        layout.frame.x,
        sep_y,
        layout.frame.width,
        g.tee_left,
        g.h_rule,
        g.tee_right,
        line_style,
        theme,
    );
    if let Some(span) = active_tab {
        draw_active_tab_underline(buf, sep_y, span, layout.frame, theme);
    }

    for y in layout.list.y..layout.list.bottom() {
        put_str_clipped(
            buf,
            layout.frame.x,
            y,
            layout.frame.right(),
            g.v_rule,
            line_style,
            theme,
        );
        put_str_clipped(
            buf,
            layout.frame.right().saturating_sub(1),
            y,
            layout.frame.right(),
            g.v_rule,
            line_style,
            theme,
        );
    }
    for y in layout.details.y..layout.details.bottom() {
        put_str_clipped(
            buf,
            layout.frame.x,
            y,
            layout.frame.right(),
            g.v_rule,
            line_style,
            theme,
        );
        put_str_clipped(
            buf,
            layout.frame.right().saturating_sub(1),
            y,
            layout.frame.right(),
            g.v_rule,
            line_style,
            theme,
        );
    }

    draw_horizontal_border(
        buf,
        layout.frame.x,
        layout.footer.y,
        layout.frame.width,
        g.tee_left,
        g.h_rule,
        g.tee_right,
        line_style,
        theme,
    );
}

fn draw_active_tab_underline(
    buf: &mut Buffer,
    y: u16,
    span: ActiveTabSpan,
    clip: Rect,
    theme: &Theme,
) {
    let g = theme.glyphs();
    let style = theme.bold(ThemeRole::Text);
    let end = span
        .x
        .saturating_add(span.width)
        .min(clip.right().saturating_sub(1));
    for col in span.x.max(clip.x + 1)..end {
        put_str_clipped(buf, col, y, clip.right(), g.h_heavy, style, theme);
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct ListScrollState {
    has_above: bool,
    has_below: bool,
    resolved_scroll: usize,
    max_scroll: usize,
    page_step: usize,
}

fn render_medium_divider(
    buf: &mut Buffer,
    divider: Rect,
    ctx: &ViewContext<'_>,
    scroll_hint: ListScrollState,
    hit_map: &mut HitMap,
) {
    if divider.height == 0 || divider.width < 6 {
        return;
    }
    let theme = ctx.theme;
    let g = theme.glyphs();
    let line_style = theme.style(ThemeRole::Lines);
    draw_horizontal_border(
        buf,
        divider.x,
        divider.y,
        divider.width,
        g.tee_left,
        g.h_rule,
        g.tee_right,
        line_style,
        theme,
    );

    let title_style = if ctx.focused_pane == FocusedPane::Details {
        theme.underlined(ThemeRole::Text)
    } else {
        theme.style(ThemeRole::Text)
    };
    let x = put_str_clipped(
        buf,
        divider.x + 2,
        divider.y,
        divider.right().saturating_sub(2),
        " ",
        title_style,
        theme,
    );
    let x = put_str_clipped(
        buf,
        x,
        divider.y,
        divider.right().saturating_sub(2),
        "Details",
        title_style,
        theme,
    );
    let _ = put_str_clipped(
        buf,
        x,
        divider.y,
        divider.right().saturating_sub(2),
        " ",
        title_style,
        theme,
    );

    hit_map.push_clipped(
        HitLayer::Board,
        Rect::new(divider.x + 2, divider.y, 9, 1),
        divider,
        HitTarget::FocusDetails,
    );

    let indicator = match (scroll_hint.has_above, scroll_hint.has_below) {
        (true, true) => Some(format!(" List {}{} ", g.arrow_up, g.arrow_down)),
        (true, false) => Some(format!(" List {} ", g.arrow_up)),
        (false, true) => Some(format!(" List {} ", g.arrow_down)),
        (false, false) => None,
    };
    if let Some(label) = indicator {
        let lw = u16::try_from(theme.display_width(&label)).unwrap_or(0);
        let right_start = divider.right().saturating_sub(1 + lw);
        if right_start > divider.x + 12 {
            put_str_clipped(
                buf,
                right_start,
                divider.y,
                divider.right().saturating_sub(1),
                &label,
                theme.style(ThemeRole::Quiet),
                theme,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Row budget and shedding (`docs/design.md#row-budget-and-shedding`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(crate) struct StyledRun {
    pub(crate) text: String,
    pub(crate) style: Style,
}

#[derive(Debug, Clone)]
pub(crate) struct RenderedRowLine {
    /// Leading 3-cell prefix indicator (`" ▸ "` or `"   "`).
    pub(crate) has_cursor: bool,
    pub(crate) left: Vec<StyledRun>,
    pub(crate) right: Vec<StyledRun>,
    pub(crate) selected: bool,
}

/// Applies `Modifier::UNDERLINED` to the first matching grapheme spans of `filter` across `runs`.
pub(crate) fn apply_find_underline_to_runs(
    runs: Vec<StyledRun>,
    filter: Option<&FindFilter>,
    theme: &Theme,
) -> Vec<StyledRun> {
    let Some(filter) = filter.filter(|f| !f.is_empty()) else {
        return runs;
    };
    let full_text: String = runs.iter().map(|r| r.text.as_str()).collect();
    let mask = filter.matched_grapheme_mask(&full_text);
    if !mask.iter().any(|&m| m) {
        return runs;
    }

    let mut out = Vec::with_capacity(runs.len() * 2);
    let mut g_idx = 0usize;
    for run in runs {
        let mut current = String::new();
        let mut current_ul = false;
        for g in run.text.graphemes(true) {
            let ul = mask.get(g_idx).copied().unwrap_or(false);
            g_idx += 1;
            if !current.is_empty() && ul != current_ul {
                let st = if current_ul {
                    theme.sanitize_style(run.style.add_modifier(Modifier::UNDERLINED))
                } else {
                    run.style
                };
                out.push(StyledRun {
                    text: std::mem::take(&mut current),
                    style: st,
                });
            }
            current.push_str(g);
            current_ul = ul;
        }
        if !current.is_empty() {
            let st = if current_ul {
                theme.sanitize_style(run.style.add_modifier(Modifier::UNDERLINED))
            } else {
                run.style
            };
            out.push(StyledRun {
                text: current,
                style: st,
            });
        }
    }
    out
}

/// Computes the exact formatted lines for one open PR row at inner width `inner_w` (`C`).
///
/// Enforces `docs/design.md#row-budget-and-shedding`:
/// - Line 1: Title left + right-aligned `[points]  [author]  [repo#number]  [age]`
///   - `C >= 54`: points, author, `repo#number`, age
///   - `48..=53`: author, `repo#number`, age (points move to line 2)
///   - `41..=47`: `repo#number`, age (points move to line 2)
///   - `<= 40`: `#number`, age (points move to line 2)
///   - Protects `T = max(12, min(22, measured_title_width))` before shedding author -> points,
///     then 12 cells before shedding `repo` -> metadata continuation line.
/// - Line 2: Full content width `P = C - 4` carrying lead sentence + ` · ` + deduplicated
///   readiness overview facts, greedily packed by whole clause with zero edge separators.
#[cfg_attr(not(test), allow(dead_code))]
fn layout_open_pr_lines(
    item: &BoardItem,
    inner_w: usize,
    selected: bool,
    theme: &Theme,
) -> Vec<RenderedRowLine> {
    layout_open_pr_lines_styled(item, inner_w, selected, false, None, theme)
}

#[allow(clippy::too_many_lines)]
pub(crate) fn layout_open_pr_lines_styled(
    item: &BoardItem,
    inner_w: usize,
    selected: bool,
    motion_highlighted: bool,
    find_filter: Option<&FindFilter>,
    theme: &Theme,
) -> Vec<RenderedRowLine> {
    let g = theme.glyphs();
    let content_w = inner_w.saturating_sub(4);
    if content_w == 0 {
        return Vec::new();
    }

    let style_for = |role: ThemeRole| -> Style {
        if selected {
            theme.selected_style(role)
        } else {
            theme.style(role)
        }
    };
    let mut title_style = if selected {
        theme.selected_bold(ThemeRole::Text)
    } else {
        theme.style(ThemeRole::Text)
    };
    if motion_highlighted {
        title_style = theme.sanitize_style(
            title_style
                .add_modifier(Modifier::BOLD)
                .add_modifier(Modifier::UNDERLINED),
        );
    }

    // --- Line 1 metadata fields: [points]  [author]  [repo#number]  [age] ---
    let age_raw = format_age_label(item.working_wait_secs, item.overdue);
    let age_text = g.sanitize_chrome_text(&age_raw);
    let age_style = if item.overdue {
        style_for(ThemeRole::Bad)
    } else {
        style_for(ThemeRole::Quiet)
    };
    let show_author_allowed = item.role != Role::Author && !item.is_bot && !item.author.is_empty();
    let author_display = format_author_display(&item.author);
    let repo_name = item.key.repo().to_owned();
    let pr_num = format!("#{}", item.key.number());

    let num_style = if item.role == Role::Author {
        style_for(ThemeRole::Yours)
    } else {
        style_for(ThemeRole::Quiet)
    };
    let repo_style = style_for(ThemeRole::Quiet);
    let author_style = style_for(ThemeRole::Others);

    let points_field = item.review_progress.map(|p| {
        let role = if p.all_resolved() {
            ThemeRole::Quiet
        } else {
            ThemeRole::Bad
        };
        StyledRun {
            text: p.list_label(),
            style: style_for(role),
        }
    });

    let build_meta_fields =
        |inc_points: bool, inc_author: bool, inc_repo: bool| -> Vec<Vec<StyledRun>> {
            let mut fields = Vec::with_capacity(4);
            if inc_points && let Some(ref pf) = points_field {
                fields.push(vec![pf.clone()]);
            }
            if inc_author && show_author_allowed {
                fields.push(vec![StyledRun {
                    text: author_display.clone(),
                    style: author_style,
                }]);
            }
            let mut ref_runs = Vec::with_capacity(2);
            if inc_repo {
                ref_runs.push(StyledRun {
                    text: repo_name.clone(),
                    style: repo_style,
                });
            }
            ref_runs.push(StyledRun {
                text: pr_num.clone(),
                style: num_style,
            });
            fields.push(ref_runs);
            fields.push(vec![StyledRun {
                text: age_text.clone(),
                style: age_style,
            }]);
            fields
        };

    let flatten_fields = |fields: &[Vec<StyledRun>]| -> Vec<StyledRun> {
        let mut out = Vec::new();
        for (idx, field) in fields.iter().enumerate() {
            if idx > 0 {
                out.push(StyledRun {
                    text: "  ".to_owned(),
                    style: repo_style,
                });
            }
            out.extend(field.iter().cloned());
        }
        out
    };

    // Start at the width-derived tier.
    let mut inc_points = inner_w >= 54 && points_field.is_some();
    let mut inc_author = inner_w >= 48 && show_author_allowed;
    let mut inc_repo = inner_w >= 41;

    let clean_title = clean_single_line(&item.title);
    let measured_title_w = theme.display_width(&clean_title);
    let target_title_w = measured_title_w
        .clamp(MIN_ROW_LEFT_WIDTH, 22)
        .min(content_w);

    let mut meta_fields = build_meta_fields(inc_points, inc_author, inc_repo);
    let mut meta_runs = flatten_fields(&meta_fields);
    let mut meta_w = runs_width(&meta_runs, theme);

    if content_w < meta_w + MIN_ROW_META_GAP + target_title_w && inc_author {
        inc_author = false;
        meta_fields = build_meta_fields(inc_points, inc_author, inc_repo);
        meta_runs = flatten_fields(&meta_fields);
        meta_w = runs_width(&meta_runs, theme);
    }
    if content_w < meta_w + MIN_ROW_META_GAP + target_title_w && inc_points {
        inc_points = false;
        meta_fields = build_meta_fields(inc_points, inc_author, inc_repo);
        meta_runs = flatten_fields(&meta_fields);
        meta_w = runs_width(&meta_runs, theme);
    }
    if content_w < meta_w + MIN_ROW_META_GAP + MIN_ROW_LEFT_WIDTH && inc_repo {
        inc_repo = false;
        meta_fields = build_meta_fields(inc_points, inc_author, inc_repo);
        meta_runs = flatten_fields(&meta_fields);
        meta_w = runs_width(&meta_runs, theme);
    }
    let meta_overflow = content_w < meta_w + MIN_ROW_META_GAP + MIN_ROW_LEFT_WIDTH;
    let points_shown_on_line1 = inc_points && points_field.is_some();

    let mut lines = Vec::with_capacity(3);
    if meta_overflow {
        let fitted_title = truncate_to_width(&clean_title, content_w, theme);
        lines.push(RenderedRowLine {
            has_cursor: selected,
            left: apply_find_underline_to_runs(
                vec![StyledRun {
                    text: fitted_title,
                    style: title_style,
                }],
                find_filter,
                theme,
            ),
            right: Vec::new(),
            selected,
        });
        for field_line in pack_styled_clauses(
            &meta_fields,
            &StyledRun {
                text: "  ".to_owned(),
                style: repo_style,
            },
            content_w,
            theme,
        ) {
            lines.push(RenderedRowLine {
                has_cursor: false,
                left: apply_find_underline_to_runs(field_line, find_filter, theme),
                right: Vec::new(),
                selected,
            });
        }
    } else {
        let title_budget = content_w.saturating_sub(meta_w + MIN_ROW_META_GAP);
        let fitted_title = truncate_to_width(&clean_title, title_budget, theme);
        lines.push(RenderedRowLine {
            has_cursor: selected,
            left: apply_find_underline_to_runs(
                vec![StyledRun {
                    text: fitted_title,
                    style: title_style,
                }],
                find_filter,
                theme,
            ),
            right: apply_find_underline_to_runs(meta_runs, find_filter, theme),
            selected,
        });
    }

    // --- Line 2: full-width lead sentence + typed readiness overview clauses ---
    let mut clauses: Vec<Vec<StyledRun>> = Vec::with_capacity(1 + item.overview_facts.len());
    clauses.push(build_lead_status_clause(item, selected, theme));

    let agent_style = style_for(ThemeRole::Agent);
    let quiet_style = style_for(ThemeRole::Quiet);
    for fact in &item.overview_facts {
        if fact.kind == OverviewFactKind::ReviewPoints && points_shown_on_line1 {
            continue;
        }
        let fact_text = g.sanitize_chrome_text(&clean_single_line(&fact.text));
        if fact_text.is_empty() {
            continue;
        }
        if fact.kind == OverviewFactKind::UnconfirmedAgent {
            clauses.push(style_status_segment(
                &fact_text,
                item.unconfirmed_agent,
                quiet_style,
                agent_style,
            ));
        } else {
            let role = match fact.tone {
                OverviewFactTone::Good => ThemeRole::Good,
                OverviewFactTone::Bad => ThemeRole::Bad,
                OverviewFactTone::Quiet => ThemeRole::Quiet,
            };
            clauses.push(vec![StyledRun {
                text: fact_text,
                style: style_for(role),
            }]);
        }
    }

    let sep_run = StyledRun {
        text: format!(" {} ", g.mid_dot),
        style: quiet_style,
    };
    for packed_line in pack_styled_clauses(&clauses, &sep_run, content_w, theme) {
        lines.push(RenderedRowLine {
            has_cursor: false,
            left: apply_find_underline_to_runs(packed_line, find_filter, theme),
            right: Vec::new(),
            selected,
        });
    }

    lines
}

fn build_lead_status_clause(item: &BoardItem, selected: bool, theme: &Theme) -> Vec<StyledRun> {
    let style_for = |role: ThemeRole| -> Style {
        if selected {
            theme.selected_style(role)
        } else {
            theme.style(role)
        }
    };
    let clean_status = clean_single_line(&item.status_sentence);
    let agent_style = style_for(ThemeRole::Agent);
    let quiet_style = style_for(ThemeRole::Quiet);

    if item.session_provider.is_some() {
        let rest_role = match item.reason {
            AttentionReason::AgentStopped => ThemeRole::Bad,
            AttentionReason::AgentActive | AttentionReason::AgentWatching => ThemeRole::Quiet,
            _ => ThemeRole::Text,
        };
        return style_status_segment(
            &clean_status,
            item.session_provider,
            style_for(rest_role),
            agent_style,
        );
    }

    if let Some(actor) = item.waiting_actor.as_deref()
        && !actor.is_empty()
        && let Some(pos) = clean_status.find(actor)
    {
        let mut out = Vec::with_capacity(3);
        if pos > 0 {
            out.push(StyledRun {
                text: clean_status[..pos].to_owned(),
                style: quiet_style,
            });
        }
        out.push(StyledRun {
            text: actor.to_owned(),
            style: style_for(ThemeRole::Others),
        });
        let rest_start = pos + actor.len();
        if rest_start < clean_status.len() {
            out.push(StyledRun {
                text: clean_status[rest_start..].to_owned(),
                style: quiet_style,
            });
        }
        return out;
    }

    let role = match item.reason {
        AttentionReason::ChecksFailed
        | AttentionReason::MergeConflicts
        | AttentionReason::ReviewPointsToAnswer => ThemeRole::Bad,
        AttentionReason::ReadyToMerge => ThemeRole::Good,
        AttentionReason::ReviewRequested
        | AttentionReason::TeamReviewRequested
        | AttentionReason::FixesReadyToReview
        | AttentionReason::PackageUpdateReady => ThemeRole::Text,
        _ => ThemeRole::Quiet,
    };
    vec![StyledRun {
        text: clean_status,
        style: style_for(role),
    }]
}

/// Packs whole styled clauses greedily onto lines of width `max_w`, inserting `sep` only between
/// clauses on the same line (never at a line edge) and splitting oversized single clauses only at
/// word boundaries, then grapheme boundaries.
fn pack_styled_clauses(
    clauses: &[Vec<StyledRun>],
    sep: &StyledRun,
    max_w: usize,
    theme: &Theme,
) -> Vec<Vec<StyledRun>> {
    if max_w == 0 || clauses.is_empty() {
        return Vec::new();
    }
    let sep_w = theme.display_width(&sep.text);
    let mut lines: Vec<Vec<StyledRun>> = Vec::new();
    let mut cur: Vec<StyledRun> = Vec::new();
    let mut cur_w = 0usize;

    for clause in clauses {
        let clause_w = runs_width(clause, theme);
        if clause_w == 0 {
            continue;
        }
        if !cur.is_empty() && cur_w + sep_w + clause_w <= max_w {
            cur.push(sep.clone());
            cur.extend(clause.iter().cloned());
            cur_w += sep_w + clause_w;
            continue;
        }
        if !cur.is_empty() {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        if clause_w <= max_w {
            cur.extend(clause.iter().cloned());
            cur_w = clause_w;
        } else {
            let split_lines = wrap_styled_runs_to_width(clause, max_w, theme);
            let last_idx = split_lines.len().saturating_sub(1);
            for (idx, line) in split_lines.into_iter().enumerate() {
                if idx == last_idx {
                    cur_w = runs_width(&line, theme);
                    cur = line;
                } else {
                    lines.push(line);
                }
            }
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// Wraps a sequence of styled runs across lines of width `max_w` at word boundaries, falling back
/// to grapheme boundaries only when a single word exceeds `max_w`.
fn wrap_styled_runs_to_width(
    runs: &[StyledRun],
    max_w: usize,
    theme: &Theme,
) -> Vec<Vec<StyledRun>> {
    if max_w == 0 {
        return Vec::new();
    }
    let mut flat: Vec<(String, Style, usize)> = Vec::new();
    for run in runs {
        for g in run.text.graphemes(true) {
            flat.push((g.to_owned(), run.style, theme.display_width(g)));
        }
    }
    if flat.is_empty() {
        return Vec::new();
    }

    let mut out: Vec<Vec<StyledRun>> = Vec::new();
    let mut idx = 0usize;
    while idx < flat.len() {
        while idx < flat.len() && flat[idx].0 == " " && !out.is_empty() {
            idx += 1;
        }
        if idx >= flat.len() {
            break;
        }
        let mut width = 0usize;
        let mut end = idx;
        let mut last_space = None;
        while end < flat.len() {
            let w = flat[end].2;
            if width + w > max_w && end > idx {
                break;
            }
            if flat[end].0 == " " {
                last_space = Some(end);
            }
            width += w;
            end += 1;
        }
        let cut = if end < flat.len() {
            last_space.filter(|&sp| sp > idx).unwrap_or(end)
        } else {
            end
        };
        let mut line_runs: Vec<StyledRun> = Vec::new();
        for (gr, st, _) in &flat[idx..cut] {
            if let Some(prev) = line_runs.last_mut()
                && prev.style == *st
            {
                prev.text.push_str(gr);
            } else {
                line_runs.push(StyledRun {
                    text: gr.clone(),
                    style: *st,
                });
            }
        }
        out.push(line_runs);
        idx = cut;
    }
    out
}

/// Computes the formatted line(s) for a `Done today` merged PR row at inner width `inner_w`.
///
/// Uses the same identity rules as open rows, replacing age with `Merged HH:MM` in `time_zone`
/// and keeping rows single-line whenever possible.
#[allow(clippy::too_many_lines)]
pub(crate) fn layout_done_pr_lines_styled(
    item: &BoardItem,
    inner_w: usize,
    selected: bool,
    motion_highlighted: bool,
    find_filter: Option<&FindFilter>,
    time_zone: &TimeZone,
    theme: &Theme,
) -> Vec<RenderedRowLine> {
    let content_w = inner_w.saturating_sub(4);
    if content_w == 0 {
        return Vec::new();
    }
    let style_for = |role: ThemeRole| -> Style {
        if selected {
            theme.selected_style(role)
        } else {
            theme.style(role)
        }
    };
    let mut title_style = if selected {
        theme.selected_bold(ThemeRole::Text)
    } else {
        theme.style(ThemeRole::Quiet)
    };
    if motion_highlighted {
        title_style = theme.sanitize_style(
            title_style
                .add_modifier(Modifier::BOLD)
                .add_modifier(Modifier::UNDERLINED),
        );
    }
    let show_author_allowed = item.role != Role::Author && !item.is_bot && !item.author.is_empty();
    let author_display = format_author_display(&item.author);
    let repo_name = item.key.repo().to_owned();
    let pr_num = format!("#{}", item.key.number());
    let merged_label = item.merged_at.map_or_else(
        || "Merged".to_owned(),
        |ts| format!("Merged {}", format_local_hhmm(ts, time_zone)),
    );
    let num_style = if item.role == Role::Author {
        style_for(ThemeRole::Yours)
    } else {
        style_for(ThemeRole::Quiet)
    };
    let repo_style = style_for(ThemeRole::Quiet);
    let author_style = style_for(ThemeRole::Others);
    let merged_style = style_for(ThemeRole::Good);

    let build_fields = |inc_author: bool, inc_repo: bool| -> Vec<Vec<StyledRun>> {
        let mut fields = Vec::with_capacity(3);
        if inc_author && show_author_allowed {
            fields.push(vec![StyledRun {
                text: author_display.clone(),
                style: author_style,
            }]);
        }
        let mut ref_runs = Vec::with_capacity(2);
        if inc_repo {
            ref_runs.push(StyledRun {
                text: repo_name.clone(),
                style: repo_style,
            });
        }
        ref_runs.push(StyledRun {
            text: pr_num.clone(),
            style: num_style,
        });
        fields.push(ref_runs);
        fields.push(vec![StyledRun {
            text: merged_label.clone(),
            style: merged_style,
        }]);
        fields
    };

    let flatten_fields = |fields: &[Vec<StyledRun>]| -> Vec<StyledRun> {
        let mut out = Vec::new();
        for (idx, field) in fields.iter().enumerate() {
            if idx > 0 {
                out.push(StyledRun {
                    text: "  ".to_owned(),
                    style: repo_style,
                });
            }
            out.extend(field.iter().cloned());
        }
        out
    };

    let clean_title = clean_single_line(&item.title);
    let measured_title_w = theme.display_width(&clean_title);
    let target_title_w = measured_title_w
        .clamp(MIN_ROW_LEFT_WIDTH, 22)
        .min(content_w);

    let mut inc_author = inner_w >= 48 && show_author_allowed;
    let mut inc_repo = inner_w >= 41;
    let mut fields = build_fields(inc_author, inc_repo);
    let mut right = flatten_fields(&fields);
    let mut right_w = runs_width(&right, theme);

    if content_w < right_w + MIN_ROW_META_GAP + target_title_w && inc_author {
        inc_author = false;
        fields = build_fields(inc_author, inc_repo);
        right = flatten_fields(&fields);
        right_w = runs_width(&right, theme);
    }
    if content_w < right_w + MIN_ROW_META_GAP + MIN_ROW_LEFT_WIDTH && inc_repo {
        inc_repo = false;
        fields = build_fields(inc_author, inc_repo);
        right = flatten_fields(&fields);
        right_w = runs_width(&right, theme);
    }

    if content_w < right_w + MIN_ROW_META_GAP + MIN_ROW_LEFT_WIDTH {
        let fitted_title = truncate_to_width(&clean_title, content_w, theme);
        let mut out = vec![RenderedRowLine {
            has_cursor: selected,
            left: apply_find_underline_to_runs(
                vec![StyledRun {
                    text: fitted_title,
                    style: title_style,
                }],
                find_filter,
                theme,
            ),
            right: Vec::new(),
            selected,
        }];
        for meta_line in pack_styled_clauses(
            &fields,
            &StyledRun {
                text: "  ".to_owned(),
                style: repo_style,
            },
            content_w,
            theme,
        ) {
            out.push(RenderedRowLine {
                has_cursor: false,
                left: apply_find_underline_to_runs(meta_line, find_filter, theme),
                right: Vec::new(),
                selected,
            });
        }
        return out;
    }

    let title_budget = content_w.saturating_sub(right_w + MIN_ROW_META_GAP);
    let fitted_title = truncate_to_width(&clean_title, title_budget, theme);
    vec![RenderedRowLine {
        has_cursor: selected,
        left: apply_find_underline_to_runs(
            vec![StyledRun {
                text: fitted_title,
                style: title_style,
            }],
            find_filter,
            theme,
        ),
        right: apply_find_underline_to_runs(right, find_filter, theme),
        selected,
    }]
}

/// Highlights only the provider name inside a row status sentence (`docs/design.md#theme-and-contrast`).
fn style_status_segment(
    seg: &str,
    provider: Option<AgentProvider>,
    base_style: Style,
    agent_style: Style,
) -> Vec<StyledRun> {
    let Some(prov) = provider else {
        return vec![StyledRun {
            text: seg.to_owned(),
            style: base_style,
        }];
    };
    let name = prov.display_name();
    seg.find(name).map_or_else(
        || {
            vec![StyledRun {
                text: seg.to_owned(),
                style: base_style,
            }]
        },
        |pos| {
            let mut out = Vec::with_capacity(3);
            if pos > 0 {
                out.push(StyledRun {
                    text: seg[..pos].to_owned(),
                    style: base_style,
                });
            }
            out.push(StyledRun {
                text: name.to_owned(),
                style: agent_style,
            });
            let rest_start = pos + name.len();
            if rest_start < seg.len() {
                out.push(StyledRun {
                    text: seg[rest_start..].to_owned(),
                    style: base_style,
                });
            }
            out
        },
    )
}

pub(crate) fn draw_row_line(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    inner_w: u16,
    line: &RenderedRowLine,
    theme: &Theme,
) {
    if inner_w < 4 || y >= buf.area.bottom() {
        return;
    }
    let g = theme.glyphs();
    let max_x = x.saturating_add(inner_w).min(buf.area.right());

    // Fill selected-row background tint across inner content rectangle ONLY when tint is active.
    if line.selected
        && let Some(bg) = theme.selected_bg()
    {
        let fill_style = Style::default().bg(bg);
        for col in x..max_x {
            if let Some(cell) = buf.cell_mut((col, y)) {
                cell.set_symbol(" ").set_style(fill_style);
            }
        }
    }

    let pad_style = if line.selected {
        theme.selected_style(ThemeRole::Text)
    } else {
        theme.style(ThemeRole::Text)
    };

    // Cells 0..3: " ▸ " (cursor cell gets cursor_style!) or "   ".
    let _ = put_str_clipped(buf, x, y, max_x, " ", pad_style, theme);
    if line.has_cursor {
        let _ = put_str_clipped(buf, x + 1, y, max_x, g.cursor, theme.cursor_style(), theme);
    } else {
        let _ = put_str_clipped(buf, x + 1, y, max_x, " ", pad_style, theme);
    }
    let _ = put_str_clipped(buf, x + 2, y, max_x, " ", pad_style, theme);

    let content_start = x + 3;
    let content_end = max_x.saturating_sub(1);

    let right_w = u16::try_from(runs_width(&line.right, theme)).unwrap_or(0);
    let left_limit = if right_w > 0 {
        content_end.saturating_sub(right_w + 1)
    } else {
        content_end
    };

    let mut cur_x = content_start;
    for run in &line.left {
        cur_x = put_str_clipped(buf, cur_x, y, left_limit, &run.text, run.style, theme);
    }

    if right_w > 0 {
        let right_start = content_end.saturating_sub(right_w);
        let mut rx = right_start;
        for run in &line.right {
            rx = put_str_clipped(buf, rx, y, content_end, &run.text, run.style, theme);
        }
    }
}

// ---------------------------------------------------------------------------
// Desktop list rendering (Wide & Medium)
// ---------------------------------------------------------------------------

/// Computes the filtered visible pull request items for the current team and optional Find query.
///
/// When searching, older `Done today` matches beyond the 5-item cap are included while preserving
/// board order and unfiltered tab counts.
pub fn visible_board_items_filtered<'a>(
    snapshot: &'a DashboardSnapshot,
    active_team_index: usize,
    done_today_expanded: bool,
    applied_filter: Option<&FindFilter>,
) -> (Vec<&'a BoardItem>, usize) {
    let filter_active = applied_filter.is_some_and(|f| !f.is_empty());
    if !filter_active {
        return visible_board_items(snapshot, active_team_index, done_today_expanded);
    }
    let Some(filter) = applied_filter else {
        return visible_board_items(snapshot, active_team_index, done_today_expanded);
    };
    let team = active_team_key(snapshot, active_team_index);
    // Include ALL Done today matches while searching (`docs/design.md#focus-and-input`).
    let all_in_team = snapshot.board.visible_items(team, true);
    let matched: Vec<&BoardItem> = all_in_team
        .into_iter()
        .filter(|item| filter.matches_item(item))
        .collect();
    let matched_done = matched
        .iter()
        .filter(|item| item.group == AttentionGroup::DoneToday)
        .count();
    (matched, matched_done)
}

enum DesktopListRow {
    FilterBar {
        query: String,
    },
    FilterEmpty,
    GroupHeading {
        group: AttentionGroup,
        count: usize,
    },
    PlainMessage {
        text: String,
        role: ThemeRole,
    },
    PrLine {
        pr_key: PrKey,
        group: AttentionGroup,
        line: RenderedRowLine,
    },
    BlankGap {
        group: AttentionGroup,
    },
    DoneToggle {
        hidden_count: usize,
        expanded: bool,
    },
}

impl DesktopListRow {
    const fn group(&self) -> AttentionGroup {
        match self {
            Self::GroupHeading { group, .. }
            | Self::PrLine { group, .. }
            | Self::BlankGap { group } => *group,
            Self::FilterBar { .. } | Self::FilterEmpty | Self::PlainMessage { .. } => {
                AttentionGroup::NeedsYou
            }
            Self::DoneToggle { .. } => AttentionGroup::DoneToday,
        }
    }
}

/// Returns the team filter key for `active_team_index` (`0` -> `None` = All).
pub fn active_team_key(snapshot: &DashboardSnapshot, active_team_index: usize) -> Option<&str> {
    if active_team_index == 0 || snapshot.config.team_keys.len() < 2 {
        None
    } else {
        snapshot
            .config
            .team_keys
            .get(active_team_index.saturating_sub(1))
            .map(String::as_str)
    }
}

/// Computes the filtered visible pull request items for the current team and `Done today` cap.
pub fn visible_board_items(
    snapshot: &DashboardSnapshot,
    active_team_index: usize,
    done_today_expanded: bool,
) -> (Vec<&BoardItem>, usize) {
    let team = active_team_key(snapshot, active_team_index);
    let visible = snapshot.board.visible_items(team, done_today_expanded);
    let total_done_in_team = snapshot
        .board
        .items
        .iter()
        .filter(|item| {
            item.group == AttentionGroup::DoneToday
                && team.is_none_or(|tk| {
                    item.team
                        .as_deref()
                        .is_some_and(|t| t.eq_ignore_ascii_case(tk))
                })
        })
        .count();
    (visible, total_done_in_team)
}

fn needs_continuing_heading(rows: &[DesktopListRow], scroll: usize) -> bool {
    scroll > 0
        && rows
            .get(scroll)
            .is_some_and(|top_row| !matches!(top_row, DesktopListRow::GroupHeading { .. }))
}

fn desktop_first_pr_height_after_heading(rows: &[DesktopListRow], heading_idx: usize) -> usize {
    let Some(DesktopListRow::PrLine {
        pr_key: first_key, ..
    }) = rows.get(heading_idx + 1)
    else {
        return 0;
    };
    rows[heading_idx + 1..]
        .iter()
        .take_while(
            |row| matches!(row, DesktopListRow::PrLine { pr_key, .. } if pr_key == first_key),
        )
        .count()
}

/// Computes the exclusive end index in `rows` that fits in `view_h` rows starting from `scroll`,
/// accounting upfront for any 1-row continuing group heading and preventing orphaned headings.
fn desktop_visible_end(rows: &[DesktopListRow], scroll: usize, view_h: usize) -> usize {
    if view_h == 0 || scroll >= rows.len() {
        return scroll.min(rows.len());
    }
    let mut screen_row = usize::from(needs_continuing_heading(rows, scroll));
    let mut idx = scroll;
    while screen_row < view_h && idx < rows.len() {
        if screen_row > 0 && matches!(rows[idx], DesktopListRow::GroupHeading { .. }) {
            let first_pr_h = desktop_first_pr_height_after_heading(rows, idx);
            if first_pr_h > 0 && screen_row + 1 + first_pr_h > view_h && first_pr_h < view_h {
                break;
            }
        }
        screen_row += 1;
        idx += 1;
    }
    idx
}

/// Resolves `(scroll, max_scroll)` for desktop lists, ensuring `selected_range` stays completely
/// visible EVEN when row 0 is reserved for a continuing group heading.
fn resolve_desktop_list_scroll(
    rows: &[DesktopListRow],
    requested_scroll: usize,
    selected_range: Option<(usize, usize)>,
    view_h: usize,
) -> (usize, usize) {
    if rows.is_empty() || view_h == 0 {
        return (0, 0);
    }

    let max_scroll = (0..rows.len())
        .find(|&s| desktop_visible_end(rows, s, view_h) >= rows.len())
        .unwrap_or_else(|| rows.len().saturating_sub(1));

    let mut scroll = requested_scroll.min(max_scroll);
    if let Some((sel_first, sel_last)) = selected_range {
        if sel_first < scroll {
            scroll = sel_first;
            // When moving back up to the first item of a group, prefer showing its actual heading
            // rather than a synthetic continuing heading when the entire item still fits.
            if scroll > 0
                && matches!(rows[scroll - 1], DesktopListRow::GroupHeading { .. })
                && desktop_visible_end(rows, scroll - 1, view_h) > sel_last
            {
                scroll -= 1;
            }
        } else {
            while desktop_visible_end(rows, scroll, view_h) <= sel_last && scroll < sel_first {
                scroll += 1;
            }
        }
    }

    (scroll, max_scroll)
}

#[allow(clippy::too_many_lines)]
fn render_desktop_list(
    buf: &mut Buffer,
    area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    rendered_list_prs: &mut Vec<(PrKey, AttentionGroup)>,
    hit_map: &mut HitMap,
) -> ListScrollState {
    if area.width < 8 || area.height == 0 {
        return ListScrollState::default();
    }

    let theme = ctx.theme;
    let inner_w = usize::from(area.width);
    let active_filter = overlay.applied_filter.filter(|f| !f.is_empty());
    let (visible, total_done_in_team) = visible_board_items_filtered(
        snapshot,
        ctx.active_team_index,
        ctx.done_today_expanded,
        active_filter,
    );

    let needs_you: Vec<&BoardItem> = visible
        .iter()
        .copied()
        .filter(|i| i.group == AttentionGroup::NeedsYou)
        .collect();
    let with_agent: Vec<&BoardItem> = visible
        .iter()
        .copied()
        .filter(|i| i.group == AttentionGroup::WithAgent)
        .collect();
    let waiting: Vec<&BoardItem> = visible
        .iter()
        .copied()
        .filter(|i| i.group == AttentionGroup::Waiting)
        .collect();
    let done_today: Vec<&BoardItem> = visible
        .iter()
        .copied()
        .filter(|i| i.group == AttentionGroup::DoneToday)
        .collect();

    let open_empty = needs_you.is_empty() && with_agent.is_empty() && waiting.is_empty();
    let is_highlighted =
        |key: &PrKey| -> bool { overlay.highlighted_prs.is_some_and(|set| set.contains(key)) };

    let build_rows = |include_gaps: bool| -> Vec<DesktopListRow> {
        let mut rows = Vec::new();
        if let Some(filter) = active_filter {
            rows.push(DesktopListRow::FilterBar {
                query: filter.query().to_owned(),
            });
            if visible.is_empty() {
                rows.push(DesktopListRow::FilterEmpty);
                return rows;
            }
        }
        if open_empty {
            if active_filter.is_none() {
                let empty_msg = if snapshot.refresh.signed_out && !snapshot.refresh.has_cache {
                    "Signed out. Run gh auth login, then refresh."
                } else if snapshot.refresh.offline_since.is_some() && !snapshot.refresh.has_cache {
                    "No saved PRs. Refresh when online."
                } else {
                    "No open pull requests."
                };
                rows.push(DesktopListRow::PlainMessage {
                    text: empty_msg.to_owned(),
                    role: ThemeRole::Quiet,
                });
                if include_gaps && !done_today.is_empty() {
                    rows.push(DesktopListRow::BlankGap {
                        group: AttentionGroup::DoneToday,
                    });
                }
            }
        } else {
            // Needs you (always shown with empty attention text when 0 and other open PRs exist
            // when unfiltered; when filtering, show only non-empty matching groups).
            if active_filter.is_none() || !needs_you.is_empty() {
                rows.push(DesktopListRow::GroupHeading {
                    group: AttentionGroup::NeedsYou,
                    count: needs_you.len(),
                });
                if needs_you.is_empty() {
                    rows.push(DesktopListRow::PlainMessage {
                        text: "Nobody's waiting for you.".to_owned(),
                        role: ThemeRole::Quiet,
                    });
                    if include_gaps {
                        rows.push(DesktopListRow::BlankGap {
                            group: AttentionGroup::NeedsYou,
                        });
                    }
                } else {
                    for item in &needs_you {
                        let selected = ctx.selected_pr == Some(&item.key);
                        for line in layout_open_pr_lines_styled(
                            item,
                            inner_w,
                            selected,
                            is_highlighted(&item.key),
                            active_filter,
                            theme,
                        ) {
                            rows.push(DesktopListRow::PrLine {
                                pr_key: item.key.clone(),
                                group: AttentionGroup::NeedsYou,
                                line,
                            });
                        }
                        if include_gaps {
                            rows.push(DesktopListRow::BlankGap {
                                group: AttentionGroup::NeedsYou,
                            });
                        }
                    }
                }
            }

            for (group, group_items) in [
                (AttentionGroup::WithAgent, &with_agent),
                (AttentionGroup::Waiting, &waiting),
            ] {
                if group_items.is_empty() {
                    continue;
                }
                rows.push(DesktopListRow::GroupHeading {
                    group,
                    count: group_items.len(),
                });
                for item in group_items {
                    let selected = ctx.selected_pr == Some(&item.key);
                    for line in layout_open_pr_lines_styled(
                        item,
                        inner_w,
                        selected,
                        is_highlighted(&item.key),
                        active_filter,
                        theme,
                    ) {
                        rows.push(DesktopListRow::PrLine {
                            pr_key: item.key.clone(),
                            group,
                            line,
                        });
                    }
                    if include_gaps {
                        rows.push(DesktopListRow::BlankGap { group });
                    }
                }
            }
        }

        if !done_today.is_empty() {
            rows.push(DesktopListRow::GroupHeading {
                group: AttentionGroup::DoneToday,
                count: total_done_in_team,
            });
            for item in &done_today {
                let selected = ctx.selected_pr == Some(&item.key);
                for line in layout_done_pr_lines_styled(
                    item,
                    inner_w,
                    selected,
                    is_highlighted(&item.key),
                    active_filter,
                    ctx.time_zone,
                    theme,
                ) {
                    rows.push(DesktopListRow::PrLine {
                        pr_key: item.key.clone(),
                        group: AttentionGroup::DoneToday,
                        line,
                    });
                }
            }
            if active_filter.is_none() && total_done_in_team > DEFAULT_DONE_TODAY_CAP {
                rows.push(DesktopListRow::DoneToggle {
                    hidden_count: total_done_in_team.saturating_sub(done_today.len()),
                    expanded: ctx.done_today_expanded,
                });
            }
        }

        rows
    };

    // Desktop spacing rule (`docs/design.md#scrolling`):
    // At full height use 1 empty row after each open PR when all fit; otherwise remove all gaps!
    let with_gaps = build_rows(true);
    let view_h = usize::from(area.height);
    let rows = if with_gaps.len() <= view_h {
        with_gaps
    } else {
        build_rows(false)
    };

    // Keep selected PR in view.
    let selected_range = ctx.selected_pr.and_then(|sel| {
        let first = rows
            .iter()
            .position(|r| matches!(r, DesktopListRow::PrLine { pr_key, .. } if pr_key == sel))?;
        let last = rows
            .iter()
            .rposition(|r| matches!(r, DesktopListRow::PrLine { pr_key, .. } if pr_key == sel))?;
        Some((first, last))
    });

    let (scroll, max_scroll) =
        resolve_desktop_list_scroll(&rows, ctx.list_scroll, selected_range, view_h);
    let visible_end = desktop_visible_end(&rows, scroll, view_h);

    // Reserve row 0 for a continuing group heading when scrolled into the middle of a group.
    let pinned_heading = if needs_continuing_heading(&rows, scroll)
        && let Some(top_row) = rows.get(scroll)
    {
        let grp = top_row.group();
        let count = match grp {
            AttentionGroup::NeedsYou => needs_you.len(),
            AttentionGroup::WithAgent => with_agent.len(),
            AttentionGroup::Waiting => waiting.len(),
            AttentionGroup::DoneToday => total_done_in_team,
        };
        Some((grp, count))
    } else {
        None
    };

    let start_screen_row = if let Some((grp, count)) = pinned_heading {
        draw_group_heading(buf, area.x, area.y, area.width, grp, count, theme);
        1u16
    } else {
        0u16
    };

    // Track continuous PR hit rectangles to emit one merged rect per visible PR row.
    let mut current_pr_hit: Option<(PrKey, u16, u16)> = None;
    let flush_pr_hit = |pending: &mut Option<(PrKey, u16, u16)>, hit_map: &mut HitMap| {
        if let Some((pr_key, start_y, height)) = pending.take() {
            hit_map.push_clipped(
                HitLayer::Board,
                Rect::new(area.x, start_y, area.width, height),
                area,
                HitTarget::PrRow { pr_key },
            );
        }
    };

    for (offset, row) in rows[scroll..visible_end].iter().enumerate() {
        let y = area.y + start_screen_row + u16::try_from(offset).unwrap_or(0);

        match row {
            DesktopListRow::FilterBar { query } => {
                flush_pr_hit(&mut current_pr_hit, hit_map);
                let clear_lbl = "[ Clear ]";
                let clear_w = u16::try_from(theme.display_width(clear_lbl)).unwrap_or(9);
                let prefix = format!(" / {query}");
                let left_budget = inner_w.saturating_sub(usize::from(clear_w) + 3);
                let fitted = truncate_to_width(&prefix, left_budget, theme);
                put_str_clipped(
                    buf,
                    area.x,
                    y,
                    area.right().saturating_sub(clear_w + 2),
                    &fitted,
                    theme.bold(ThemeRole::Text),
                    theme,
                );
                let clear_x = area.right().saturating_sub(clear_w + 1);
                put_str_clipped(
                    buf,
                    clear_x,
                    y,
                    area.right().saturating_sub(1),
                    clear_lbl,
                    theme.style(ThemeRole::Quiet),
                    theme,
                );
                hit_map.push_clipped(
                    HitLayer::Board,
                    Rect::new(clear_x, y, clear_w, 1),
                    area,
                    HitTarget::FilterClear,
                );
            }
            DesktopListRow::FilterEmpty => {
                flush_pr_hit(&mut current_pr_hit, hit_map);
                let msg = "No matches. ";
                let clr = "Clear filter.";
                let mx = put_str_clipped(
                    buf,
                    area.x + 3,
                    y,
                    area.right().saturating_sub(1),
                    msg,
                    theme.style(ThemeRole::Quiet),
                    theme,
                );
                let cx_end = put_str_clipped(
                    buf,
                    mx,
                    y,
                    area.right().saturating_sub(1),
                    clr,
                    theme.underlined(ThemeRole::Text),
                    theme,
                );
                hit_map.push_clipped(
                    HitLayer::Board,
                    Rect::new(mx, y, cx_end.saturating_sub(mx), 1),
                    area,
                    HitTarget::FilterClear,
                );
            }
            DesktopListRow::GroupHeading { group, count } => {
                flush_pr_hit(&mut current_pr_hit, hit_map);
                draw_group_heading(buf, area.x, y, area.width, *group, *count, theme);
            }
            DesktopListRow::PlainMessage { text, role } => {
                flush_pr_hit(&mut current_pr_hit, hit_map);
                let fitted = truncate_to_width(text, inner_w.saturating_sub(4), theme);
                put_str_clipped(
                    buf,
                    area.x + 3,
                    y,
                    area.right().saturating_sub(1),
                    &fitted,
                    theme.style(*role),
                    theme,
                );
            }
            DesktopListRow::PrLine {
                pr_key,
                group,
                line,
            } => {
                draw_row_line(buf, area.x, y, area.width, line, theme);
                if !rendered_list_prs.iter().any(|(k, _)| k == pr_key) {
                    rendered_list_prs.push((pr_key.clone(), *group));
                }
                match &mut current_pr_hit {
                    Some((k, _, h)) if k == pr_key => {
                        *h = h.saturating_add(1);
                    }
                    _ => {
                        flush_pr_hit(&mut current_pr_hit, hit_map);
                        current_pr_hit = Some((pr_key.clone(), y, 1));
                    }
                }
            }
            DesktopListRow::BlankGap { .. } => {
                flush_pr_hit(&mut current_pr_hit, hit_map);
            }
            DesktopListRow::DoneToggle {
                hidden_count,
                expanded,
            } => {
                flush_pr_hit(&mut current_pr_hit, hit_map);
                let more_key = format_primary_key(&snapshot.config.keymap, KeyAction::More);
                let label = if *expanded {
                    format!("{more_key} Show fewer merged")
                } else {
                    format!("{more_key} Show {hidden_count} more merged")
                };
                let fitted = truncate_to_width(&label, inner_w.saturating_sub(4), theme);
                put_str_clipped(
                    buf,
                    area.x + 3,
                    y,
                    area.right().saturating_sub(1),
                    &fitted,
                    theme.style(ThemeRole::Quiet),
                    theme,
                );
                hit_map.push_clipped(
                    HitLayer::Board,
                    Rect::new(area.x + 3, y, area.width.saturating_sub(4), 1),
                    area,
                    HitTarget::ToggleDoneToday,
                );
            }
        }
    }
    flush_pr_hit(&mut current_pr_hit, hit_map);

    ListScrollState {
        has_above: scroll > 0,
        has_below: visible_end < rows.len(),
        resolved_scroll: scroll,
        max_scroll,
        page_step: view_h.saturating_sub(1).max(1),
    }
}

const fn group_emoji(group: AttentionGroup) -> &'static str {
    match group {
        AttentionGroup::NeedsYou => EMOJI_NEEDS_YOU,
        AttentionGroup::WithAgent => EMOJI_WITH_AGENT,
        AttentionGroup::Waiting => EMOJI_WAITING,
        AttentionGroup::DoneToday => EMOJI_DONE_TODAY,
    }
}

pub(crate) fn draw_group_heading(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    width: u16,
    group: AttentionGroup,
    count: usize,
    theme: &Theme,
) {
    if width < 6 || y >= buf.area.bottom() {
        return;
    }
    let g = theme.glyphs();
    let max_x = x.saturating_add(width).min(buf.area.right());
    let heading_style = match group {
        AttentionGroup::NeedsYou => theme.bold(ThemeRole::NeedsYou),
        AttentionGroup::WithAgent => theme.style(ThemeRole::Agent),
        AttentionGroup::Waiting => theme.style(ThemeRole::Quiet),
        AttentionGroup::DoneToday => theme.style(ThemeRole::Good),
    };
    let line_style = theme.style(ThemeRole::Lines);

    let label = format!(
        " {}{}  {count} ",
        theme.emoji_prefix(group_emoji(group)),
        group.label()
    );
    let mut cur_x = put_str_clipped(
        buf,
        x,
        y,
        max_x.saturating_sub(1),
        &label,
        heading_style,
        theme,
    );
    while cur_x < max_x.saturating_sub(1) {
        cur_x = put_str_clipped(
            buf,
            cur_x,
            y,
            max_x.saturating_sub(1),
            g.h_rule,
            line_style,
            theme,
        );
    }
}

// ---------------------------------------------------------------------------
// Desktop Details pane (Wide & Medium)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct DetailActionHit {
    start_col: usize,
    width: usize,
    action: DetailsActionKind,
}

#[derive(Debug, Clone)]
struct DetailLine {
    runs: Vec<StyledRun>,
    hits: Vec<DetailActionHit>,
}

impl DetailLine {
    const fn blank() -> Self {
        Self {
            runs: Vec::new(),
            hits: Vec::new(),
        }
    }

    fn single(text: String, style: Style) -> Self {
        Self {
            runs: vec![StyledRun { text, style }],
            hits: Vec::new(),
        }
    }
}

fn selected_board_item<'a>(
    snapshot: &'a DashboardSnapshot,
    selected_pr: Option<&PrKey>,
) -> Option<&'a BoardItem> {
    let key = selected_pr?;
    snapshot.board.items.iter().find(|item| &item.key == key)
}

#[allow(clippy::too_many_lines)]
fn render_wide_details(
    buf: &mut Buffer,
    area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    osc8_links: &mut Vec<Osc8Link>,
    hit_map: &mut HitMap,
) -> ScrollBounds {
    if area.width < 10 || area.height == 0 {
        return ScrollBounds::default();
    }
    let theme = ctx.theme;
    let g = theme.glyphs();
    // Inset one cell inside each rail (`docs/design.md#layout-geometry`).
    let inner = Rect::new(
        area.x + 1,
        area.y,
        area.width.saturating_sub(2),
        area.height,
    );
    let inner_w = usize::from(inner.width);

    let Some(item) = selected_board_item(snapshot, ctx.selected_pr) else {
        put_str_clipped(
            buf,
            inner.x,
            inner.y,
            inner.right(),
            "No pull request selected.",
            theme.style(ThemeRole::Quiet),
            theme,
        );
        return ScrollBounds::default();
    };
    let detail = snapshot.pr_details.get(&item.key);
    let mut lines: Vec<DetailLine> = Vec::new();

    // 1. Full title (never ellipsized in Details; underlined if Details focused).
    let title_text = clean_single_line(&item.title);
    let title_prefix = if ctx.focused_pane == FocusedPane::Details {
        format!("{} ", g.cursor)
    } else {
        String::new()
    };
    let title_style = if ctx.focused_pane == FocusedPane::Details {
        theme
            .underlined(ThemeRole::Text)
            .add_modifier(Modifier::BOLD)
    } else {
        theme.bold(ThemeRole::Text)
    };
    let title_style = theme.sanitize_style(title_style);
    for seg in wrap_text_to_width(
        &format!("{title_prefix}{title_text}"),
        inner_w,
        inner_w,
        theme,
    ) {
        lines.push(DetailLine::single(seg, title_style));
    }

    // 2. Identity & 7-char head SHA.
    let short_sha = detail
        .map(|d| short_head_sha(&d.pull_request.head_sha))
        .filter(|s| !s.is_empty());
    let id_style = if item.role == Role::Author {
        theme.style(ThemeRole::Yours)
    } else {
        theme.style(ThemeRole::Quiet)
    };
    let slug_line_idx = lines.len();
    let slug_text = item.key.slug();
    let mut id_runs = vec![StyledRun {
        text: slug_text.clone(),
        style: id_style,
    }];
    if let Some(sha) = short_sha {
        id_runs.push(StyledRun {
            text: format!(" {} {sha}", g.mid_dot),
            style: theme.style(ThemeRole::Quiet),
        });
    }
    lines.push(DetailLine {
        runs: id_runs,
        hits: Vec::new(),
    });

    // 3. Provider · role · finish (or Next · Provider · source).
    lines.push(build_provider_meta_line(
        item,
        detail,
        overlay.picker_override,
        theme,
    ));
    lines.push(DetailLine::blank());

    // 4. Readiness or Merged summary.
    if item.group == AttentionGroup::DoneToday {
        lines.push(build_section_rule("Merged", inner_w, theme));
        let summary = clean_single_line(&item.status_sentence);
        for seg in wrap_text_to_width(&summary, inner_w, inner_w, theme) {
            lines.push(DetailLine::single(seg, theme.style(ThemeRole::Good)));
        }
    } else {
        let heading = if item.merge_ready {
            "Ready to merge"
        } else {
            "Readiness"
        };
        lines.push(build_section_rule(heading, inner_w, theme));
        let pending_lines =
            build_pending_reviews_detail_lines(&item.pending_reviews, inner_w, theme);
        let mut pending_inserted = false;
        for check in &item.readiness {
            if !pending_inserted
                && !pending_lines.is_empty()
                && is_mergeability_readiness_label(&check.label)
            {
                lines.extend(pending_lines.clone());
                pending_inserted = true;
            }
            let (glyph, g_role, label_role) = readiness_glyph_and_roles(check.state, g);
            let label = g.sanitize_chrome_text(&clean_single_line(&check.label));
            let text_budget = inner_w.saturating_sub(2);
            for (i, seg) in wrap_text_to_width(&label, text_budget, text_budget, theme)
                .into_iter()
                .enumerate()
            {
                if i == 0 {
                    lines.push(DetailLine {
                        runs: vec![
                            StyledRun {
                                text: format!("{glyph} "),
                                style: theme.style(g_role),
                            },
                            StyledRun {
                                text: seg,
                                style: theme.style(label_role),
                            },
                        ],
                        hits: Vec::new(),
                    });
                } else {
                    lines.push(DetailLine::single(
                        format!("  {seg}"),
                        theme.style(label_role),
                    ));
                }
            }
        }
        if !pending_inserted && !pending_lines.is_empty() {
            lines.extend(pending_lines);
        }
    }

    // 5. Active hold / open question / stopped or unconfirmed session notice / missing repo folder.
    if let Some(d) = detail {
        if let Some((notice_text, notice_role)) =
            session_recovery_notice(item, d.session.as_ref(), snapshot.captured_at)
        {
            lines.push(DetailLine::blank());
            for seg in wrap_text_to_width(&notice_text, inner_w, inner_w, theme) {
                lines.push(DetailLine::single(seg, theme.style(notice_role)));
            }
        }
        if let Some(hold) = &d.open_hold {
            lines.push(DetailLine::blank());
            let provider = d
                .session
                .as_ref()
                .map_or(d.next_launch.provider, |s| s.session.provider);
            let hold_heading = hold.action_kind.status_sentence(provider);
            lines.push(build_section_rule(&hold_heading, inner_w, theme));

            if let Some(plan) = &hold.merge_plan {
                let desc = clean_single_line(&plan.method.describe(&plan.base_branch));
                for seg in wrap_text_to_width(&desc, inner_w, inner_w, theme) {
                    lines.push(DetailLine::single(seg, theme.style(ThemeRole::Text)));
                }
            }
            if let Some(impact) = &hold.impact {
                let clean = clean_single_line(impact);
                for seg in wrap_text_to_width(&clean, inner_w, inner_w, theme) {
                    lines.push(DetailLine::single(seg, theme.style(ThemeRole::Quiet)));
                }
            }
            if !hold.is_heartbeat_fresh(snapshot.captured_at) {
                for seg in
                    wrap_text_to_width("Hold expired. Nothing sent.", inner_w, inner_w, theme)
                {
                    lines.push(DetailLine::single(seg, theme.style(ThemeRole::Bad)));
                }
            } else if let Some(ver) = &d.hold_verification
                && !ver.can_confirm()
            {
                let note = hold_verification_notice(ver);
                for seg in wrap_text_to_width(note, inner_w, inner_w, theme) {
                    lines.push(DetailLine::single(seg, theme.style(ThemeRole::Bad)));
                }
            }

            lines.push(DetailLine::blank());
            lines.push(build_hold_button_line(&snapshot.config.keymap, hold, theme));
        } else if let Some(question) = &d.open_question {
            lines.push(DetailLine::blank());
            let provider = d
                .session
                .as_ref()
                .map_or(d.next_launch.provider, |s| s.session.provider);
            let q_heading = format!(
                "{}{} asks",
                theme.emoji_prefix(EMOJI_ASKS),
                provider.display_name()
            );
            lines.push(build_section_rule(&q_heading, inner_w, theme));
            let prompt = clean_single_line(&question.prompt);
            for seg in wrap_text_to_width(&prompt, inner_w, inner_w, theme) {
                lines.push(DetailLine::single(seg, theme.style(ThemeRole::Text)));
            }
            lines.push(DetailLine::blank());
            let main_key = format_primary_key(&snapshot.config.keymap, KeyAction::Main);
            let btn = format!("[ {main_key} Answer question ]");
            let btn_w = theme.display_width(&btn);
            lines.push(DetailLine {
                runs: vec![StyledRun {
                    text: btn,
                    style: theme.bold(ThemeRole::Text),
                }],
                hits: vec![DetailActionHit {
                    start_col: 0,
                    width: btn_w,
                    action: DetailsActionKind::AnswerQuestion {
                        question_id: question.id.clone(),
                        revision: question.revision,
                        session_id: question.session_id.clone(),
                    },
                }],
            });
        } else if let Some(remedy) = d.repo_diagnostic.remedy() {
            lines.push(DetailLine::blank());
            let clean = clean_single_line(&remedy);
            for seg in wrap_text_to_width(&clean, inner_w, inner_w, theme) {
                lines.push(DetailLine::single(seg, theme.style(ThemeRole::Bad)));
            }
        }

        // 6. History (newest first).
        if !d.history.is_empty() {
            lines.push(DetailLine::blank());
            lines.push(build_section_rule("History", inner_w, theme));
            let viewer_login = snapshot.refresh.viewer_login.as_deref();
            for event in d.history.iter().take(6) {
                lines.extend(format_history_detail_lines(
                    event,
                    viewer_login,
                    ctx.time_zone,
                    inner_w,
                    theme,
                ));
            }
        }
    }

    // 7. Secondary actions.
    lines.push(DetailLine::blank());
    lines.extend(build_desktop_secondary_action_lines(
        item,
        detail,
        &snapshot.config.keymap,
        theme,
    ));

    let bounds = draw_scrollable_detail_lines(
        buf,
        inner,
        &lines,
        &item.key,
        ctx.details_scroll,
        theme,
        hit_map,
    );
    if overlay.osc8_hyperlinks
        && slug_line_idx >= bounds.details_scroll
        && slug_line_idx < bounds.details_scroll + usize::from(inner.height)
    {
        let (visible_label, visible_w) =
            clip_str_to_width(&slug_text, usize::from(inner.width), theme);
        if visible_w > 0 {
            let link_row =
                inner.y + u16::try_from(slug_line_idx - bounds.details_scroll).unwrap_or(0);
            osc8_links.push(Osc8Link {
                col: inner.x,
                row: link_row,
                width: visible_w,
                pr_key: item.key.clone(),
                label: visible_label,
                style: id_style,
            });
        }
    }
    bounds
}

#[allow(clippy::too_many_lines)]
fn render_medium_details(
    buf: &mut Buffer,
    area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    osc8_links: &mut Vec<Osc8Link>,
    hit_map: &mut HitMap,
) -> ScrollBounds {
    if area.width < 10 || area.height == 0 {
        return ScrollBounds::default();
    }
    let theme = ctx.theme;
    let g = theme.glyphs();
    let inner = Rect::new(
        area.x + 1,
        area.y,
        area.width.saturating_sub(2),
        area.height,
    );
    let inner_w = usize::from(inner.width);

    let Some(item) = selected_board_item(snapshot, ctx.selected_pr) else {
        put_str_clipped(
            buf,
            inner.x,
            inner.y,
            inner.right(),
            "No pull request selected.",
            theme.style(ThemeRole::Quiet),
            theme,
        );
        return ScrollBounds::default();
    };
    let detail = snapshot.pr_details.get(&item.key);
    let mut lines: Vec<DetailLine> = Vec::new();

    // Line 0: Title left + slug · 7-char-sha right aligned.
    let short_sha = detail
        .map(|d| short_head_sha(&d.pull_request.head_sha))
        .filter(|s| !s.is_empty());
    let slug_text = item.key.slug();
    let right_id = short_sha.map_or_else(
        || slug_text.clone(),
        |sha| format!("{slug_text} {} {sha}", g.mid_dot),
    );
    let right_w = theme.display_width(&right_id);
    let title_clean = clean_single_line(&item.title);
    let title_budget = inner_w.saturating_sub(right_w + 2);
    let title_fitted = truncate_to_width(&title_clean, title_budget, theme);
    let gap = inner_w.saturating_sub(theme.display_width(&title_fitted) + right_w);
    let id_style = if item.role == Role::Author {
        theme.style(ThemeRole::Yours)
    } else {
        theme.style(ThemeRole::Quiet)
    };
    let slug_col =
        inner.x + u16::try_from(theme.display_width(&title_fitted) + gap.max(1)).unwrap_or(0);
    lines.push(DetailLine {
        runs: vec![
            StyledRun {
                text: title_fitted,
                style: theme.bold(ThemeRole::Text),
            },
            StyledRun {
                text: " ".repeat(gap.max(1)),
                style: theme.style(ThemeRole::Text),
            },
            StyledRun {
                text: right_id,
                style: id_style,
            },
        ],
        hits: Vec::new(),
    });

    // Line 1: Provider · role · finish.
    lines.push(build_provider_meta_line(
        item,
        detail,
        overlay.picker_override,
        theme,
    ));
    lines.push(DetailLine::blank());

    // Line 3: Packed readiness items on one line (wrapping if needed).
    if item.group == AttentionGroup::DoneToday {
        let summary = clean_single_line(&item.status_sentence);
        lines.push(DetailLine::single(summary, theme.style(ThemeRole::Good)));
    } else {
        let mut packed_runs = Vec::new();
        let mut used = 0usize;
        for (i, check) in item.readiness.iter().enumerate() {
            let (glyph, g_role, label_role) = readiness_glyph_and_roles(check.state, g);
            let compact_label = compact_readiness_label(&check.label);
            let piece = format!("{glyph} {compact_label}");
            let piece_w = theme.display_width(&piece);
            let sep = if i == 0 { 0 } else { 3 };
            if used + sep + piece_w > inner_w && !packed_runs.is_empty() {
                lines.push(DetailLine {
                    runs: packed_runs,
                    hits: Vec::new(),
                });
                packed_runs = Vec::new();
                used = 0;
            } else if i > 0 && !packed_runs.is_empty() {
                packed_runs.push(StyledRun {
                    text: "   ".to_owned(),
                    style: theme.style(ThemeRole::Text),
                });
                used += 3;
            }
            packed_runs.push(StyledRun {
                text: format!("{glyph} "),
                style: theme.style(g_role),
            });
            packed_runs.push(StyledRun {
                text: compact_label,
                style: theme.style(label_role),
            });
            used += piece_w;
        }
        if !packed_runs.is_empty() {
            lines.push(DetailLine {
                runs: packed_runs,
                hits: Vec::new(),
            });
        }
        // Pending reviews always get their own full-width line in Medium Details.
        lines.extend(build_pending_reviews_detail_lines(
            &item.pending_reviews,
            inner_w,
            theme,
        ));
    }

    lines.push(DetailLine::blank());

    // Packed hold / question / recovery summary + adaptive 2-up/stacked latest history.
    if let Some(d) = detail {
        if let Some((notice_text, notice_role)) =
            session_recovery_notice(item, d.session.as_ref(), snapshot.captured_at)
        {
            for seg in wrap_text_to_width(&notice_text, inner_w, inner_w, theme) {
                lines.push(DetailLine::single(seg, theme.style(notice_role)));
            }
        }
        if let Some(hold) = &d.open_hold {
            let provider = d
                .session
                .as_ref()
                .map_or(d.next_launch.provider, |s| s.session.provider);
            let mut parts = vec![hold.action_kind.status_sentence(provider)];
            if hold.is_heartbeat_fresh(snapshot.captured_at) {
                if let Some(plan) = &hold.merge_plan {
                    parts.push(clean_single_line(&plan.method.describe(&plan.base_branch)));
                }
                if let Some(impact) = &hold.impact {
                    parts.push(clean_single_line(impact));
                }
            } else {
                parts.push("Hold expired. Nothing sent.".to_owned());
            }
            let sep = format!(" {} ", g.mid_dot);
            let joined = parts.join(&sep);
            let fitted = truncate_to_width(&joined, inner_w, theme);
            lines.push(DetailLine::single(fitted, theme.style(ThemeRole::Text)));
        } else if let Some(q) = &d.open_question {
            let provider = d
                .session
                .as_ref()
                .map_or(d.next_launch.provider, |s| s.session.provider);
            let joined = format!(
                "{}{} asks {} {}",
                theme.emoji_prefix(EMOJI_ASKS),
                provider.display_name(),
                g.em_dash,
                clean_single_line(&q.prompt)
            );
            let fitted = truncate_to_width(&joined, inner_w, theme);
            lines.push(DetailLine::single(fitted, theme.style(ThemeRole::Text)));
        }

        if !d.history.is_empty() {
            let viewer_login = snapshot.refresh.viewer_login.as_deref();
            let half_w = inner_w / 2;
            let first =
                format_history_compact_text(&d.history[0], viewer_login, ctx.time_zone, theme);
            if let Some(second_ev) = d.history.get(1) {
                let second =
                    format_history_compact_text(second_ev, viewer_login, ctx.time_zone, theme);
                let first_w = theme.display_width(&first);
                let second_w = theme.display_width(&second);
                // Pack 2-up ONLY when both compact entries fit completely without truncating a target.
                if first_w <= half_w.saturating_sub(2) && second_w <= inner_w.saturating_sub(half_w)
                {
                    let pad = half_w.saturating_sub(first_w);
                    lines.push(DetailLine::single(
                        format!("{first}{}{second}", " ".repeat(pad.max(2))),
                        theme.style(ThemeRole::Quiet),
                    ));
                } else {
                    for seg in wrap_text_to_width(&first, inner_w, inner_w.saturating_sub(2), theme)
                    {
                        lines.push(DetailLine::single(seg, theme.style(ThemeRole::Quiet)));
                    }
                    for seg in
                        wrap_text_to_width(&second, inner_w, inner_w.saturating_sub(2), theme)
                    {
                        lines.push(DetailLine::single(seg, theme.style(ThemeRole::Quiet)));
                    }
                }
            } else {
                for seg in wrap_text_to_width(&first, inner_w, inner_w.saturating_sub(2), theme) {
                    lines.push(DetailLine::single(seg, theme.style(ThemeRole::Quiet)));
                }
            }
        }
    }

    lines.push(DetailLine::blank());

    // Combined actions line (`[ g Go ahead ]   [ n Not yet ]  t Open agent  o Open browser  x Stop session`).
    lines.push(build_medium_combined_action_line(
        item,
        detail,
        &snapshot.config.keymap,
        inner_w,
        theme,
    ));

    let bounds = draw_scrollable_detail_lines(
        buf,
        inner,
        &lines,
        &item.key,
        ctx.details_scroll,
        theme,
        hit_map,
    );
    if overlay.osc8_hyperlinks && bounds.details_scroll == 0 && slug_col < inner.right() {
        let avail_w = usize::from(inner.right().saturating_sub(slug_col));
        let (visible_label, visible_w) = clip_str_to_width(&slug_text, avail_w, theme);
        if visible_w > 0 {
            osc8_links.push(Osc8Link {
                col: slug_col,
                row: inner.y,
                width: visible_w,
                pr_key: item.key.clone(),
                label: visible_label,
                style: id_style,
            });
        }
    }
    bounds
}

fn draw_scrollable_detail_lines(
    buf: &mut Buffer,
    inner: Rect,
    lines: &[DetailLine],
    pr_key: &PrKey,
    scroll: usize,
    theme: &Theme,
    hit_map: &mut HitMap,
) -> ScrollBounds {
    let view_h = usize::from(inner.height);
    let max_scroll = lines.len().saturating_sub(view_h);
    let start = scroll.min(max_scroll);
    let page_step = view_h.saturating_sub(1).max(1);

    for (offset, line) in lines.iter().skip(start).take(view_h).enumerate() {
        let y = inner.y + u16::try_from(offset).unwrap_or(0);
        let mut cur_x = inner.x;
        for run in &line.runs {
            cur_x = put_str_clipped(buf, cur_x, y, inner.right(), &run.text, run.style, theme);
        }
        for hit in &line.hits {
            let hx = inner
                .x
                .saturating_add(u16::try_from(hit.start_col).unwrap_or(0));
            let hw = u16::try_from(hit.width).unwrap_or(0);
            hit_map.push_clipped(
                HitLayer::Board,
                Rect::new(hx, y, hw, 1),
                inner,
                HitTarget::DetailsAction {
                    pr_key: pr_key.clone(),
                    action: hit.action.clone(),
                },
            );
        }
    }

    ScrollBounds {
        list_scroll: 0,
        max_list_scroll: 0,
        list_page_step: 0,
        details_scroll: start,
        max_details_scroll: max_scroll,
        details_page_step: page_step,
        details_next_page: (start < max_scroll)
            .then(|| start.saturating_add(page_step).min(max_scroll)),
        details_prev_page: (start > 0).then(|| start.saturating_sub(page_step)),
    }
}

fn build_provider_meta_line(
    item: &BoardItem,
    detail: Option<&PrDetailSnapshot>,
    picker_override: Option<(&PrKey, AgentProvider)>,
    theme: &Theme,
) -> DetailLine {
    let g = theme.glyphs();
    let dot = format!(" {} ", g.mid_dot);

    if let Some(d) = detail {
        if let Some(sess) = &d.session {
            let finish_style = match sess.session.finish_mode {
                FinishMode::Auto => theme.bold(ThemeRole::Text),
                FinishMode::Hold => theme.style(ThemeRole::Quiet),
            };
            return DetailLine {
                runs: vec![
                    StyledRun {
                        text: sess.session.provider.display_name().to_owned(),
                        style: theme.style(ThemeRole::Agent),
                    },
                    StyledRun {
                        text: format!("{dot}{}{dot}", sess.session.role.as_str()),
                        style: theme.style(ThemeRole::Quiet),
                    },
                    StyledRun {
                        text: sess.session.finish_mode.as_str().to_owned(),
                        style: finish_style,
                    },
                ],
                hits: Vec::new(),
            };
        }
        let finish_style = match d.next_launch.effective_finish {
            FinishMode::Auto => theme.bold(ThemeRole::Text),
            FinishMode::Hold => theme.style(ThemeRole::Quiet),
        };
        let (provider, source) = match picker_override {
            Some((override_key, override_prov)) if override_key == &item.key => {
                (override_prov, "picker".to_owned())
            }
            _ => (
                d.next_launch.provider,
                clean_single_line(&d.next_launch.winning_source.to_string()),
            ),
        };
        return DetailLine {
            runs: vec![
                StyledRun {
                    text: format!("Next{dot}"),
                    style: theme.style(ThemeRole::Quiet),
                },
                StyledRun {
                    text: provider.display_name().to_owned(),
                    style: theme.style(ThemeRole::Agent),
                },
                StyledRun {
                    text: format!("{dot}{source}{dot}{}{dot}", item.role.as_str()),
                    style: theme.style(ThemeRole::Quiet),
                },
                StyledRun {
                    text: d.next_launch.effective_finish.as_str().to_owned(),
                    style: finish_style,
                },
            ],
            hits: Vec::new(),
        };
    }

    DetailLine::single(item.role.as_str().to_owned(), theme.style(ThemeRole::Quiet))
}

fn build_section_rule(title: &str, width: usize, theme: &Theme) -> DetailLine {
    let g = theme.glyphs();
    let clean = g.sanitize_chrome_text(title);
    let label = format!("{clean} ");
    let lw = theme.display_width(&label);
    let fill_count = width.saturating_sub(lw);
    DetailLine {
        runs: vec![
            StyledRun {
                text: label,
                style: theme.style(ThemeRole::Text),
            },
            StyledRun {
                text: g.h_rule.repeat(fill_count),
                style: theme.style(ThemeRole::Lines),
            },
        ],
        hits: Vec::new(),
    }
}

fn build_hold_button_line(
    keymap: &Keymap,
    hold: &riposte_core::agent::HoldRecord,
    theme: &Theme,
) -> DetailLine {
    let go_key = format_primary_key(keymap, KeyAction::GoAhead);
    let not_yet_key = format_primary_key(keymap, KeyAction::NotYet);
    let go_btn = format!("[ {go_key} Go ahead ]");
    let ny_btn = format!("[ {not_yet_key} Not yet ]");
    let go_w = theme.display_width(&go_btn);
    let ny_w = theme.display_width(&ny_btn);
    let go_style = if hold.verification.can_confirm() {
        theme.bold(ThemeRole::Good)
    } else {
        theme.style(ThemeRole::Quiet)
    };
    DetailLine {
        runs: vec![
            StyledRun {
                text: go_btn,
                style: go_style,
            },
            StyledRun {
                text: "   ".to_owned(),
                style: theme.style(ThemeRole::Text),
            },
            StyledRun {
                text: ny_btn,
                style: theme.style(ThemeRole::Text),
            },
        ],
        hits: vec![
            DetailActionHit {
                start_col: 0,
                width: go_w,
                action: DetailsActionKind::GoAhead {
                    hold_id: hold.id.clone(),
                    revision: hold.revision,
                    session_id: hold.session_id.clone(),
                },
            },
            DetailActionHit {
                start_col: go_w + 3,
                width: ny_w,
                action: DetailsActionKind::NotYet {
                    hold_id: hold.id.clone(),
                    revision: hold.revision,
                    session_id: hold.session_id.clone(),
                },
            },
        ],
    }
}

#[allow(clippy::too_many_lines)]
fn build_desktop_secondary_action_lines(
    item: &BoardItem,
    detail: Option<&PrDetailSnapshot>,
    keymap: &Keymap,
    theme: &Theme,
) -> Vec<DetailLine> {
    let mut lines = Vec::new();
    let browser_key = format_primary_key(keymap, KeyAction::Browser);

    let active_sess = detail
        .and_then(|d| d.session.as_ref())
        .filter(|s| !s.session.stopped);
    let stopped_sess = detail
        .and_then(|d| d.session.as_ref())
        .filter(|s| s.session.stopped && s.session.unexpected_exit_at.is_some());

    if let Some(sess) = active_sess {
        let mut row1_runs = Vec::new();
        let mut row1_hits = Vec::new();
        let mut col = 0usize;
        if sess.can_attach {
            let k = format_primary_key(keymap, KeyAction::Agent);
            let txt = format!("{k} Open agent");
            let w = theme.display_width(&txt);
            row1_runs.push(StyledRun {
                text: txt,
                style: theme.style(ThemeRole::Text),
            });
            row1_hits.push(DetailActionHit {
                start_col: col,
                width: w,
                action: DetailsActionKind::OpenAgent {
                    session_id: sess.session.session_id.clone(),
                },
            });
            col += w;
            row1_runs.push(StyledRun {
                text: "     ".to_owned(),
                style: theme.style(ThemeRole::Text),
            });
            col += 5;
        }
        let open_txt = format!("{browser_key} Open browser");
        let open_w = theme.display_width(&open_txt);
        row1_runs.push(StyledRun {
            text: open_txt,
            style: theme.style(ThemeRole::Text),
        });
        row1_hits.push(DetailActionHit {
            start_col: col,
            width: open_w,
            action: DetailsActionKind::OpenBrowser,
        });
        lines.push(DetailLine {
            runs: row1_runs,
            hits: row1_hits,
        });

        if sess.can_stop {
            let stop_key = format_primary_key(keymap, KeyAction::Stop);
            let stop_txt = format!("{stop_key} Stop session");
            let stop_w = theme.display_width(&stop_txt);
            lines.push(DetailLine {
                runs: vec![StyledRun {
                    text: stop_txt,
                    style: theme.style(ThemeRole::Text),
                }],
                hits: vec![DetailActionHit {
                    start_col: 0,
                    width: stop_w,
                    action: DetailsActionKind::StopSession {
                        session_id: sess.session.session_id.clone(),
                    },
                }],
            });
        }
    } else if item.group != AttentionGroup::DoneToday {
        let g = theme.glyphs();
        // Expose separate Hold and Auto workflow starts for every eligible workflow plus Pick agent
        // and Open browser (`docs/design.md#hit-testing-and-safe-decisions`).
        for &wf in &item.eligible_workflows {
            let (hold_key, wf_label) = start_key_and_label(keymap, wf);
            let (auto_key, _) = start_auto_key_and_label(keymap, wf);
            let hold_txt = format!("{hold_key} {wf_label}");
            let auto_txt = format!("{auto_key} {wf_label} {} auto", g.mid_dot);
            let hold_w = theme.display_width(&hold_txt);
            let auto_w = theme.display_width(&auto_txt);
            lines.push(DetailLine {
                runs: vec![
                    StyledRun {
                        text: hold_txt,
                        style: theme.style(ThemeRole::Text),
                    },
                    StyledRun {
                        text: "     ".to_owned(),
                        style: theme.style(ThemeRole::Text),
                    },
                    StyledRun {
                        text: auto_txt,
                        style: theme.style(ThemeRole::Text),
                    },
                ],
                hits: vec![
                    DetailActionHit {
                        start_col: 0,
                        width: hold_w,
                        action: DetailsActionKind::StartWorkflow {
                            workflow: wf,
                            finish: FinishMode::Hold,
                        },
                    },
                    DetailActionHit {
                        start_col: hold_w + 5,
                        width: auto_w,
                        action: DetailsActionKind::StartWorkflow {
                            workflow: wf,
                            finish: FinishMode::Auto,
                        },
                    },
                ],
            });
        }

        let pick_key = format_primary_key(keymap, KeyAction::PickAgent);
        let pick_txt = format!("{pick_key} Pick agent");
        let pick_w = theme.display_width(&pick_txt);
        let open_txt = format!("{browser_key} Open browser");
        let open_w = theme.display_width(&open_txt);
        lines.push(DetailLine {
            runs: vec![
                StyledRun {
                    text: pick_txt,
                    style: theme.style(ThemeRole::Text),
                },
                StyledRun {
                    text: "     ".to_owned(),
                    style: theme.style(ThemeRole::Text),
                },
                StyledRun {
                    text: open_txt,
                    style: theme.style(ThemeRole::Text),
                },
            ],
            hits: vec![
                DetailActionHit {
                    start_col: 0,
                    width: pick_w,
                    action: DetailsActionKind::PickAgent,
                },
                DetailActionHit {
                    start_col: pick_w + 5,
                    width: open_w,
                    action: DetailsActionKind::OpenBrowser,
                },
            ],
        });
        if let Some(sess) = stopped_sess
            && sess.can_stop
        {
            let stop_key = format_primary_key(keymap, KeyAction::Stop);
            let stop_txt = format!("{stop_key} Stop session");
            let stop_w = theme.display_width(&stop_txt);
            lines.push(DetailLine {
                runs: vec![StyledRun {
                    text: stop_txt,
                    style: theme.style(ThemeRole::Text),
                }],
                hits: vec![DetailActionHit {
                    start_col: 0,
                    width: stop_w,
                    action: DetailsActionKind::StopSession {
                        session_id: sess.session.session_id.clone(),
                    },
                }],
            });
        }
    } else {
        let open_txt = format!("{browser_key} Open browser");
        let open_w = theme.display_width(&open_txt);
        lines.push(DetailLine {
            runs: vec![StyledRun {
                text: open_txt,
                style: theme.style(ThemeRole::Text),
            }],
            hits: vec![DetailActionHit {
                start_col: 0,
                width: open_w,
                action: DetailsActionKind::OpenBrowser,
            }],
        });
    }

    lines
}

#[allow(clippy::too_many_lines)]
fn build_medium_combined_action_line(
    item: &BoardItem,
    detail: Option<&PrDetailSnapshot>,
    keymap: &Keymap,
    inner_w: usize,
    theme: &Theme,
) -> DetailLine {
    let mut runs = Vec::new();
    let mut hits = Vec::new();
    let mut col = 0usize;

    let mut push_item = |text: String, style: Style, action: DetailsActionKind, gap: usize| {
        let w = theme.display_width(&text);
        let needed = if col == 0 { w } else { gap + w };
        if col + needed > inner_w {
            return;
        }
        if col > 0 {
            runs.push(StyledRun {
                text: " ".repeat(gap),
                style: theme.style(ThemeRole::Text),
            });
            col += gap;
        }
        runs.push(StyledRun { text, style });
        hits.push(DetailActionHit {
            start_col: col,
            width: w,
            action,
        });
        col += w;
    };

    if let Some(hold) = detail.and_then(|d| d.open_hold.as_ref()) {
        let go_k = format_primary_key(keymap, KeyAction::GoAhead);
        let ny_k = format_primary_key(keymap, KeyAction::NotYet);
        let go_style = if hold.verification.can_confirm() {
            theme.bold(ThemeRole::Good)
        } else {
            theme.style(ThemeRole::Quiet)
        };
        push_item(
            format!("[ {go_k} Go ahead ]"),
            go_style,
            DetailsActionKind::GoAhead {
                hold_id: hold.id.clone(),
                revision: hold.revision,
                session_id: hold.session_id.clone(),
            },
            0,
        );
        push_item(
            format!("[ {ny_k} Not yet ]"),
            theme.style(ThemeRole::Text),
            DetailsActionKind::NotYet {
                hold_id: hold.id.clone(),
                revision: hold.revision,
                session_id: hold.session_id.clone(),
            },
            3,
        );
    } else if let Some(q) = detail.and_then(|d| d.open_question.as_ref()) {
        let mk = format_primary_key(keymap, KeyAction::Main);
        push_item(
            format!("[ {mk} Answer ]"),
            theme.bold(ThemeRole::Text),
            DetailsActionKind::AnswerQuestion {
                question_id: q.id.clone(),
                revision: q.revision,
                session_id: q.session_id.clone(),
            },
            0,
        );
    } else if item.group != AttentionGroup::DoneToday {
        let g = theme.glyphs();
        let has_session = detail
            .and_then(|d| d.session.as_ref())
            .is_some_and(|s| !s.session.stopped);
        if let Some(&wf) = item.eligible_workflows.first() {
            let (k, label) = start_key_and_label(keymap, wf);
            push_item(
                format!("{k} {label}"),
                theme.style(ThemeRole::Text),
                DetailsActionKind::StartWorkflow {
                    workflow: wf,
                    finish: FinishMode::Hold,
                },
                0,
            );
            if !has_session {
                let (ak, _) = start_auto_key_and_label(keymap, wf);
                push_item(
                    format!("{ak} {label} {} auto", g.mid_dot),
                    theme.style(ThemeRole::Text),
                    DetailsActionKind::StartWorkflow {
                        workflow: wf,
                        finish: FinishMode::Auto,
                    },
                    2,
                );
            }
        }
        if !has_session {
            let pk = format_primary_key(keymap, KeyAction::PickAgent);
            push_item(
                format!("{pk} Pick agent"),
                theme.style(ThemeRole::Text),
                DetailsActionKind::PickAgent,
                2,
            );
        }
    }

    if let Some(sess) = detail.and_then(|d| d.session.as_ref()) {
        if sess.can_attach {
            let k = format_primary_key(keymap, KeyAction::Agent);
            push_item(
                format!("{k} Open agent"),
                theme.style(ThemeRole::Text),
                DetailsActionKind::OpenAgent {
                    session_id: sess.session.session_id.clone(),
                },
                2,
            );
        }
        let bk = format_primary_key(keymap, KeyAction::Browser);
        push_item(
            format!("{bk} Open browser"),
            theme.style(ThemeRole::Text),
            DetailsActionKind::OpenBrowser,
            2,
        );
        if sess.can_stop {
            let sk = format_primary_key(keymap, KeyAction::Stop);
            push_item(
                format!("{sk} Stop session"),
                theme.style(ThemeRole::Text),
                DetailsActionKind::StopSession {
                    session_id: sess.session.session_id.clone(),
                },
                2,
            );
        }
    } else {
        let bk = format_primary_key(keymap, KeyAction::Browser);
        push_item(
            format!("{bk} Open browser"),
            theme.style(ThemeRole::Text),
            DetailsActionKind::OpenBrowser,
            2,
        );
    }

    DetailLine { runs, hits }
}

// ---------------------------------------------------------------------------
// Desktop Footer (`docs/design.md#layout-geometry`)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
fn render_desktop_footer(
    buf: &mut Buffer,
    layout: BoardLayout,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    hit_map: &mut HitMap,
) {
    let footer = layout.footer;
    if footer.height < 2 || footer.width < 10 {
        return;
    }
    let theme = ctx.theme;
    let g = theme.glyphs();
    let y = footer.y + 1;
    let line_style = theme.style(ThemeRole::Lines);

    put_str_clipped(
        buf,
        footer.x,
        y,
        footer.right(),
        g.bottom_left,
        line_style,
        theme,
    );
    put_str_clipped(
        buf,
        footer.right().saturating_sub(1),
        y,
        footer.right(),
        g.bottom_right,
        line_style,
        theme,
    );

    // 3,000 ms transient feedback banner replaces footer hints and disables ONLY covered footer
    // pointer targets while keeping keyboard shortcuts and all non-footer targets active.
    if let Some(feedback) = overlay.feedback_message.filter(|s| !s.is_empty()) {
        let avail = usize::from(footer.width).saturating_sub(4);
        let clean = clean_single_line(feedback);
        let fitted = truncate_to_width(&clean, avail, theme);
        put_str_clipped(
            buf,
            footer.x + 2,
            y,
            footer.right().saturating_sub(2),
            &fitted,
            theme.bold(ThemeRole::Text),
            theme,
        );
        return;
    }

    let keymap = &snapshot.config.keymap;
    let is_wide = layout.breakpoint == LayoutBreakpoint::Wide;
    let sep = if is_wide { 4usize } else { 2usize };

    let has_open_hold = ctx
        .selected_pr
        .and_then(|k| snapshot.pr_details.get(k))
        .is_some_and(|d| d.open_hold.is_some());

    let move_hint = format!("{}{} Move", g.arrow_up, g.arrow_down);
    let team_hint = format!("{}{} Team", g.arrow_left, g.arrow_right);
    let details_hint = format!("{} Details", format_primary_key(keymap, KeyAction::Details));
    let find_hint = format!("{} Find", format_primary_key(keymap, KeyAction::Find));
    let week_hint = format!("{} Week", format_primary_key(keymap, KeyAction::Week));
    let refresh_hint = format!("{} Refresh", format_primary_key(keymap, KeyAction::Refresh));
    let help_hint = format!("{} Help", format_primary_key(keymap, KeyAction::Help));
    let quit_hint = format!("{} Quit", format_primary_key(keymap, KeyAction::Quit));

    let mut hints: Vec<(KeyAction, String)> = vec![
        (KeyAction::Down, move_hint),
        (KeyAction::NextTeam, team_hint),
        (KeyAction::Details, details_hint),
    ];
    if is_wide && has_open_hold {
        hints.push((
            KeyAction::GoAhead,
            format!(
                "{} Go ahead",
                format_primary_key(keymap, KeyAction::GoAhead)
            ),
        ));
        hints.push((
            KeyAction::NotYet,
            format!("{} Not yet", format_primary_key(keymap, KeyAction::NotYet)),
        ));
    }
    hints.push((KeyAction::Find, find_hint));
    hints.push((KeyAction::Week, week_hint));
    hints.push((KeyAction::Refresh, refresh_hint));
    hints.push((KeyAction::Help, help_hint));
    hints.push((KeyAction::Quit, quit_hint));

    let avail = usize::from(footer.width).saturating_sub(4);

    // Drop whole hints from the end on overflow while preserving `? Help`!
    let total_width = |items: &[(KeyAction, String)]| -> usize {
        items
            .iter()
            .enumerate()
            .map(|(i, (_, s))| theme.display_width(s) + if i > 0 { sep } else { 0 })
            .sum()
    };

    while hints.len() > 1 && total_width(&hints) > avail {
        // Remove the last non-Help hint.
        if let Some(drop_idx) = hints.iter().rposition(|(a, _)| *a != KeyAction::Help) {
            hints.remove(drop_idx);
        } else {
            break;
        }
    }

    let mut cur_x = footer.x + 2;
    let max_x = footer.right().saturating_sub(2);
    let sep_str = " ".repeat(sep);
    let hint_style = theme.style(ThemeRole::Quiet);
    let key_style = theme.style(ThemeRole::Text);

    for (i, (action, label)) in hints.into_iter().enumerate() {
        if i > 0 {
            cur_x = put_str_clipped(buf, cur_x, y, max_x, &sep_str, hint_style, theme);
        }
        let start_x = cur_x;
        if let Some((k_part, desc_part)) = label.split_once(' ') {
            cur_x = put_str_clipped(buf, cur_x, y, max_x, k_part, key_style, theme);
            cur_x = put_str_clipped(buf, cur_x, y, max_x, " ", hint_style, theme);
            cur_x = put_str_clipped(buf, cur_x, y, max_x, desc_part, hint_style, theme);
        } else {
            cur_x = put_str_clipped(buf, cur_x, y, max_x, &label, hint_style, theme);
        }
        hit_map.push_clipped(
            HitLayer::Board,
            Rect::new(start_x, y, cur_x.saturating_sub(start_x), 1),
            footer,
            HitTarget::FooterAction { action },
        );
    }
}

// ---------------------------------------------------------------------------
// Narrow / Phone surfaces (`38 <= W <= 69`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct PhoneCardSlice {
    card_idx: usize,
    group: AttentionGroup,
    line_start: usize,
    line_end: usize,
    has_top_border: bool,
    has_bottom_border: bool,
}

impl PhoneCardSlice {
    const fn height(self) -> usize {
        self.line_end.saturating_sub(self.line_start)
            + if self.has_top_border { 1 } else { 0 }
            + if self.has_bottom_border { 1 } else { 0 }
    }
}

/// Builds renderable phone card slices for `cards` in a viewport of height `view_h`.
///
/// Whole cards that fit alongside their 1-row group heading stay intact as a single bordered
/// slice. Only an oversized card (whose bordered height exceeds `view_h - 1`) is split into
/// consecutive continuation slices so every wrapped status line remains reachable via paging.
fn build_phone_card_slices(
    visible: &[&BoardItem],
    cards: &[Vec<RenderedRowLine>],
    view_h: usize,
) -> Vec<PhoneCardSlice> {
    let max_card_h = view_h.saturating_sub(1);
    let mut slices = Vec::with_capacity(visible.len());

    for (card_idx, (item, lines)) in visible.iter().zip(cards).enumerate() {
        let total_lines = lines.len();
        let full_h = total_lines + 2;
        if full_h <= max_card_h || max_card_h == 0 {
            slices.push(PhoneCardSlice {
                card_idx,
                group: item.group,
                line_start: 0,
                line_end: total_lines,
                has_top_border: true,
                has_bottom_border: true,
            });
            continue;
        }

        // Split oversized card into continuation slices fitting within `max_card_h`.
        let mut cursor = 0usize;
        while cursor < total_lines {
            let is_first = cursor == 0;
            let remaining = total_lines - cursor;
            let top_rows = usize::from(is_first);
            let avail_for_lines_and_bottom = max_card_h.saturating_sub(top_rows);
            if remaining < avail_for_lines_and_bottom {
                slices.push(PhoneCardSlice {
                    card_idx,
                    group: item.group,
                    line_start: cursor,
                    line_end: total_lines,
                    has_top_border: is_first,
                    has_bottom_border: true,
                });
                break;
            }
            let take = avail_for_lines_and_bottom.max(1).min(remaining);
            let end = cursor + take;
            let is_last_with_bottom = end == total_lines && take < avail_for_lines_and_bottom;
            slices.push(PhoneCardSlice {
                card_idx,
                group: item.group,
                line_start: cursor,
                line_end: end,
                has_top_border: is_first,
                has_bottom_border: is_last_with_bottom,
            });
            cursor = end;
            // If all content lines were consumed without room for the closing bottom border, emit
            // one final continuation slice carrying the last line + closing border? Better: never
            // leave a borderless last line by capping `take` when `end == total_lines`.
            if cursor == total_lines && !is_last_with_bottom {
                let rebalanced_start = slices.last_mut().and_then(|last| {
                    if last.line_end - last.line_start > 1 {
                        last.line_end -= 1;
                        Some(last.line_end)
                    } else {
                        None
                    }
                });
                slices.push(PhoneCardSlice {
                    card_idx,
                    group: item.group,
                    line_start: rebalanced_start.unwrap_or(total_lines),
                    line_end: total_lines,
                    has_top_border: false,
                    has_bottom_border: true,
                });
            }
        }
    }
    slices
}

/// Returns the last slice index visible on a phone list viewport of height `view_h` starting at
/// `start_slice`, accounting for the top continuing group heading, card slice heights, 1-row
/// inert gaps between distinct cards, and group-change headings.
fn phone_list_last_visible_from(
    slices: &[PhoneCardSlice],
    start_slice: usize,
    view_h: usize,
) -> usize {
    if slices.is_empty() || start_slice >= slices.len() || view_h == 0 {
        return start_slice.min(slices.len().saturating_sub(1));
    }
    let first = slices[start_slice];
    let mut used = 1 + first.height();
    let mut last_vis = start_slice;
    let mut last_group = first.group;
    let mut last_card = first.card_idx;

    for (idx, slice) in slices.iter().enumerate().skip(start_slice + 1) {
        // Never render two continuation slices of the same oversized card together on one page.
        if slice.card_idx == last_card {
            break;
        }
        let gap = 1usize;
        let heading = usize::from(slice.group != last_group);
        let needed = gap + heading + slice.height();
        if used + needed > view_h {
            break;
        }
        used += needed;
        last_vis = idx;
        last_group = slice.group;
        last_card = slice.card_idx;
    }
    last_vis
}

/// Resolves `(start_slice, max_scroll, page_step)` for the phone card list so `sel_card_idx` is
/// always visible inside `view_h` while preserving intra-card continuation paging offsets.
fn resolve_phone_list_scroll(
    slices: &[PhoneCardSlice],
    requested_scroll: usize,
    sel_card_idx: usize,
    view_h: usize,
) -> (usize, usize, usize) {
    if slices.is_empty() || view_h == 0 {
        return (0, 0, 1);
    }
    let last_slice = slices.len() - 1;
    let max_scroll = (0..slices.len())
        .find(|&s| phone_list_last_visible_from(slices, s, view_h) >= last_slice)
        .unwrap_or(last_slice);

    let sel_first = slices
        .iter()
        .position(|s| s.card_idx == sel_card_idx)
        .unwrap_or(0);
    let sel_last = slices
        .iter()
        .rposition(|s| s.card_idx == sel_card_idx)
        .unwrap_or(sel_first);

    let mut scroll = requested_scroll.min(max_scroll);
    if scroll > sel_last {
        scroll = sel_first.min(max_scroll);
    } else if scroll < sel_first {
        while phone_list_last_visible_from(slices, scroll, view_h) < sel_first
            && scroll < sel_first.min(max_scroll)
        {
            scroll += 1;
        }
    }
    let last_vis = phone_list_last_visible_from(slices, scroll, view_h);
    let page_step = last_vis.saturating_sub(scroll).max(1);
    (scroll, max_scroll, page_step)
}

/// Returns the pull request key owning `target_scroll` in the phone card list.
///
/// Keeps selection on the same PR across intra-card continuation slices and advances selection
/// when paging onto a different card.
pub fn phone_list_pr_at_scroll(
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    area: Rect,
    target_scroll: usize,
) -> Option<PrKey> {
    let notices = collect_notices(snapshot, ctx.time_zone, ctx.theme.glyphs());
    let has_pinned_auto = snapshot.config.auto_exposure.is_some();
    let layout = compute_board_layout(area, notices.len(), has_pinned_auto, ctx.phone_surface);
    if layout.breakpoint != LayoutBreakpoint::Narrow {
        return None;
    }
    let (visible, _) =
        visible_board_items(snapshot, ctx.active_team_index, ctx.done_today_expanded);
    if visible.is_empty() {
        return None;
    }
    let card_inner_w = usize::from(layout.list.width.saturating_sub(2));
    let cards: Vec<Vec<RenderedRowLine>> = visible
        .iter()
        .map(|item| {
            let selected = ctx.selected_pr == Some(&item.key);
            if item.group == AttentionGroup::DoneToday {
                layout_done_pr_lines_styled(
                    item,
                    card_inner_w,
                    selected,
                    false,
                    None,
                    ctx.time_zone,
                    ctx.theme,
                )
            } else {
                layout_open_pr_lines_styled(item, card_inner_w, selected, false, None, ctx.theme)
            }
        })
        .collect();
    let slices = build_phone_card_slices(&visible, &cards, usize::from(layout.list.height));
    slices
        .get(target_scroll)
        .and_then(|slice| visible.get(slice.card_idx))
        .map(|item| item.key.clone())
}

fn draw_phone_card_slice_frame(
    buf: &mut Buffer,
    rect: Rect,
    has_top_border: bool,
    has_bottom_border: bool,
    style: Style,
    theme: &Theme,
) {
    let g = theme.glyphs();
    if rect.width < 2 || rect.height == 0 {
        return;
    }
    if has_top_border && has_bottom_border {
        draw_box(buf, rect, style, g);
        return;
    }
    let mut y_start = rect.y;
    let mut y_end = rect.bottom();
    if has_top_border {
        draw_horizontal_border(
            buf,
            rect.x,
            rect.y,
            rect.width,
            g.top_left,
            g.h_rule,
            g.top_right,
            style,
            theme,
        );
        y_start = y_start.saturating_add(1);
    }
    if has_bottom_border && y_end > y_start {
        let bottom_y = y_end - 1;
        draw_horizontal_border(
            buf,
            rect.x,
            bottom_y,
            rect.width,
            g.bottom_left,
            g.h_rule,
            g.bottom_right,
            style,
            theme,
        );
        y_end = bottom_y;
    }
    for y in y_start..y_end {
        put_str_clipped(buf, rect.x, y, rect.right(), g.v_rule, style, theme);
        put_str_clipped(
            buf,
            rect.right().saturating_sub(1),
            y,
            rect.right(),
            g.v_rule,
            style,
            theme,
        );
    }
}

#[allow(clippy::too_many_lines)]
fn render_phone_list_surface(
    buf: &mut Buffer,
    layout: BoardLayout,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    rendered_list_prs: &mut Vec<(PrKey, AttentionGroup)>,
    hit_map: &mut HitMap,
) -> ScrollBounds {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let header = layout.header;
    let line_style = theme.style(ThemeRole::Lines);

    // 1. Phone 3-row header: brand + freshness, team tabs, active tab heavy underline.
    draw_horizontal_border(
        buf,
        header.x,
        header.y,
        header.width,
        g.top_left,
        g.h_rule,
        g.top_right,
        line_style,
        theme,
    );
    let brand = format!(" {}Riposte ", theme.emoji_prefix(EMOJI_RIPOSTE));
    let freshness = format!(" {} ", format_freshness(snapshot, ctx.time_zone));
    let brand_w = theme.display_width(&brand);
    let fresh_w = theme.display_width(&freshness);
    let top_inner = usize::from(header.width).saturating_sub(4);
    if brand_w + fresh_w < top_inner {
        put_str_clipped(
            buf,
            header.x + 2,
            header.y,
            header.right().saturating_sub(2),
            &brand,
            theme.bold(ThemeRole::Text),
            theme,
        );
    }
    let fresh_start = header
        .right()
        .saturating_sub(1 + u16::try_from(fresh_w).unwrap_or(0));
    put_str_clipped(
        buf,
        fresh_start,
        header.y,
        header.right().saturating_sub(1),
        &freshness,
        theme.style(ThemeRole::Quiet),
        theme,
    );

    // Row 1: rails + team tabs.
    let tabs_y = header.y + 1;
    put_str_clipped(
        buf,
        header.x,
        tabs_y,
        header.right(),
        g.v_rule,
        line_style,
        theme,
    );
    put_str_clipped(
        buf,
        header.right().saturating_sub(1),
        tabs_y,
        header.right(),
        g.v_rule,
        line_style,
        theme,
    );
    let tabs = build_tabs(snapshot);
    let active_idx = ctx.active_team_index.min(tabs.len().saturating_sub(1));
    let all_w: usize = tabs
        .iter()
        .enumerate()
        .map(|(i, t)| theme.display_width(&t.full_label()) + if i > 0 { 2 } else { 0 })
        .sum();
    let tabs_inner_start = header.x + 2;
    let tabs_inner_end = header.right().saturating_sub(2);
    let active_span = if all_w <= usize::from(tabs_inner_end.saturating_sub(tabs_inner_start)) {
        render_tab_run(
            buf,
            tabs_inner_start,
            tabs_y,
            tabs_inner_end,
            &tabs,
            active_idx,
            2,
            theme,
            header,
            hit_map,
        )
    } else {
        render_windowed_tabs(
            buf,
            tabs_inner_start,
            tabs_y,
            tabs_inner_end,
            &tabs,
            active_idx,
            theme,
            header,
            hit_map,
        )
    };

    // Row 2: separator with active tab heavy underline.
    let sep_y = header.y + 2;
    draw_horizontal_border(
        buf,
        header.x,
        sep_y,
        header.width,
        g.tee_left,
        g.h_rule,
        g.tee_right,
        line_style,
        theme,
    );
    if let Some(span) = active_span {
        draw_active_tab_underline(buf, sep_y, span, header, theme);
    }

    // 2. Phone card list body (`layout.list`).
    let body = layout.list;
    let active_filter = overlay.applied_filter.filter(|f| !f.is_empty());
    let (visible, total_done_in_team) = visible_board_items_filtered(
        snapshot,
        ctx.active_team_index,
        ctx.done_today_expanded,
        active_filter,
    );

    // Draw side rails for blank background rows.
    for y in body.y..body.bottom() {
        put_str_clipped(buf, body.x, y, body.right(), g.v_rule, line_style, theme);
        put_str_clipped(
            buf,
            body.right().saturating_sub(1),
            y,
            body.right(),
            g.v_rule,
            line_style,
            theme,
        );
    }

    let mut scroll_bounds = ScrollBounds::default();
    let card_inner_w = usize::from(body.width.saturating_sub(2));
    if visible.is_empty() {
        if active_filter.is_some() {
            let msg = "No matches. Clear filter.";
            let fitted = truncate_to_width(msg, card_inner_w.saturating_sub(2), theme);
            put_str_clipped(
                buf,
                body.x + 2,
                body.y + 1,
                body.right().saturating_sub(2),
                &fitted,
                theme.underlined(ThemeRole::Text),
                theme,
            );
            hit_map.push_clipped(
                HitLayer::Board,
                Rect::new(body.x + 1, body.y + 1, body.width.saturating_sub(2), 1),
                body,
                HitTarget::FilterClear,
            );
        } else {
            let msg = if snapshot.refresh.signed_out && !snapshot.refresh.has_cache {
                "Signed out. Run gh auth login."
            } else if snapshot.refresh.offline_since.is_some() && !snapshot.refresh.has_cache {
                "No saved PRs. Refresh when online."
            } else {
                "No open pull requests."
            };
            let fitted = truncate_to_width(msg, card_inner_w.saturating_sub(2), theme);
            put_str_clipped(
                buf,
                body.x + 2,
                body.y + 1,
                body.right().saturating_sub(2),
                &fitted,
                theme.style(ThemeRole::Quiet),
                theme,
            );
        }
    } else {
        // Measure all card heights upfront so scroll resolution keeps the selected card visible
        // across every group and wrapped-status height.
        let is_highlighted =
            |key: &PrKey| -> bool { overlay.highlighted_prs.is_some_and(|set| set.contains(key)) };
        let cards: Vec<Vec<RenderedRowLine>> = visible
            .iter()
            .map(|item| {
                let selected = ctx.selected_pr == Some(&item.key);
                let hl = is_highlighted(&item.key);
                if item.group == AttentionGroup::DoneToday {
                    layout_done_pr_lines_styled(
                        item,
                        card_inner_w,
                        selected,
                        hl,
                        active_filter,
                        ctx.time_zone,
                        theme,
                    )
                } else {
                    layout_open_pr_lines_styled(
                        item,
                        card_inner_w,
                        selected,
                        hl,
                        active_filter,
                        theme,
                    )
                }
            })
            .collect();
        let slices = build_phone_card_slices(&visible, &cards, usize::from(body.height));

        let sel_idx = ctx
            .selected_pr
            .and_then(|sel| visible.iter().position(|item| &item.key == sel))
            .unwrap_or(0);
        let (start_slice, max_scroll, page_step) =
            resolve_phone_list_scroll(&slices, ctx.list_scroll, sel_idx, usize::from(body.height));
        scroll_bounds.list_scroll = start_slice;
        scroll_bounds.max_list_scroll = max_scroll;
        scroll_bounds.list_page_step = page_step;

        let mut cur_y = body.y;
        let mut last_group: Option<AttentionGroup> = None;
        let mut last_card_idx: Option<usize> = None;

        for (slice_idx, slice) in slices.iter().enumerate().skip(start_slice) {
            if slice_idx > start_slice && last_card_idx == Some(slice.card_idx) {
                break;
            }
            let item = visible[slice.card_idx];
            let card_lines = &cards[slice.card_idx];
            let selected = ctx.selected_pr == Some(&item.key);
            let slice_h = u16::try_from(slice.height()).unwrap_or(u16::MAX);
            let needs_heading = last_group != Some(slice.group);
            let heading_rows = u16::from(needs_heading);
            let remaining = body.bottom().saturating_sub(cur_y);

            // Move whole group heading + card to the next page if they cannot both fit
            // (unless this is the very first slice on the page).
            if slice_idx > start_slice && heading_rows.saturating_add(slice_h) > remaining {
                break;
            }

            if needs_heading {
                if cur_y >= body.bottom() {
                    break;
                }
                let grp_count = if slice.group == AttentionGroup::DoneToday {
                    total_done_in_team
                } else {
                    visible.iter().filter(|it| it.group == slice.group).count()
                };
                draw_group_heading(
                    buf,
                    body.x + 1,
                    cur_y,
                    body.width.saturating_sub(2),
                    slice.group,
                    grp_count,
                    theme,
                );
                cur_y += 1;
                last_group = Some(slice.group);
            }

            let remaining_after_heading = body.bottom().saturating_sub(cur_y);
            let draw_h = slice_h.min(remaining_after_heading);
            let min_draw_h = if slice.has_top_border && slice.has_bottom_border {
                3
            } else {
                1
            };
            if draw_h < min_draw_h {
                break;
            }

            let card_rect = Rect::new(body.x, cur_y, body.width, draw_h);
            let border_style = if selected {
                theme.style(ThemeRole::Text)
            } else {
                line_style
            };
            draw_phone_card_slice_frame(
                buf,
                card_rect,
                slice.has_top_border,
                slice.has_bottom_border,
                border_style,
                theme,
            );
            let top_offset = u16::from(slice.has_top_border);
            let bottom_rows = u16::from(slice.has_bottom_border);
            let content_rows = usize::from(
                draw_h
                    .saturating_sub(top_offset)
                    .saturating_sub(bottom_rows),
            );
            for (line_idx, row_line) in card_lines[slice.line_start..slice.line_end]
                .iter()
                .take(content_rows)
                .enumerate()
            {
                let row_y = cur_y + top_offset + u16::try_from(line_idx).unwrap_or(0);
                draw_row_line(
                    buf,
                    body.x + 1,
                    row_y,
                    body.width.saturating_sub(2),
                    row_line,
                    theme,
                );
            }
            // Hit rect covers entire card slice, NEVER the inert gap row below!
            hit_map.push_clipped(
                HitLayer::Board,
                card_rect,
                body,
                HitTarget::PrRow {
                    pr_key: item.key.clone(),
                },
            );
            if !rendered_list_prs.iter().any(|(k, _)| k == &item.key) {
                rendered_list_prs.push((item.key.clone(), item.group));
            }

            last_card_idx = Some(slice.card_idx);
            // Advance past card slice + 1 inert blank gap row (when another card follows).
            cur_y = cur_y.saturating_add(draw_h).saturating_add(1);
            if cur_y >= body.bottom() {
                break;
            }
        }
    }

    // 3. Phone 3-row navigation footer (`▲ more / Find / Menu / ▼ more`, or middle feedback banner).
    render_phone_list_footer(buf, layout.footer, overlay.feedback_message, theme, hit_map);
    scroll_bounds
}

#[allow(clippy::too_many_lines)]
fn render_phone_list_footer(
    buf: &mut Buffer,
    footer: Rect,
    feedback_message: Option<&str>,
    theme: &Theme,
    hit_map: &mut HitMap,
) {
    if footer.height < 3 || footer.width < 12 {
        return;
    }
    let g = theme.glyphs();
    let line_style = theme.style(ThemeRole::Lines);

    draw_horizontal_border(
        buf,
        footer.x,
        footer.y,
        footer.width,
        g.tee_left,
        g.h_rule,
        g.tee_right,
        line_style,
        theme,
    );
    let mid_y = footer.y + 1;
    put_str_clipped(
        buf,
        footer.x,
        mid_y,
        footer.right(),
        g.v_rule,
        line_style,
        theme,
    );
    put_str_clipped(
        buf,
        footer.right().saturating_sub(1),
        mid_y,
        footer.right(),
        g.v_rule,
        line_style,
        theme,
    );
    draw_horizontal_border(
        buf,
        footer.x,
        footer.y + 2,
        footer.width,
        g.bottom_left,
        g.h_rule,
        g.bottom_right,
        line_style,
        theme,
    );

    let inner_x = footer.x + 1;
    let inner_w = footer.width.saturating_sub(2);
    let zone_w = inner_w / 4;

    if let Some(feedback) = feedback_message.filter(|s| !s.is_empty()) {
        // Keep `▲ more` (zone 0) and `▼ more` (zone 3) stable and active; place truncated feedback
        // in the middle zone (zones 1..=2) with tap-for-full-text (`FeedbackBanner`).
        let up_lbl = format!("{} more", g.page_up);
        let up_w = u16::try_from(theme.display_width(&up_lbl)).unwrap_or(zone_w);
        let up_tx = inner_x + zone_w.saturating_sub(up_w) / 2;
        put_str_clipped(
            buf,
            up_tx,
            mid_y,
            inner_x + zone_w,
            &up_lbl,
            theme.style(ThemeRole::Text),
            theme,
        );
        hit_map.push_clipped(
            HitLayer::Board,
            Rect::new(inner_x, footer.y, zone_w, footer.height),
            footer,
            HitTarget::PhonePageUp,
        );

        let mid_x = inner_x + zone_w;
        let right_x = inner_x + zone_w * 3;
        let mid_w = right_x.saturating_sub(mid_x);
        let clean = clean_single_line(feedback);
        let fitted = truncate_to_width(&clean, usize::from(mid_w).saturating_sub(2), theme);
        let fw = u16::try_from(theme.display_width(&fitted)).unwrap_or(mid_w);
        let f_tx = mid_x + mid_w.saturating_sub(fw) / 2;
        put_str_clipped(
            buf,
            f_tx,
            mid_y,
            right_x,
            &fitted,
            theme.bold(ThemeRole::Text),
            theme,
        );
        hit_map.push_clipped(
            HitLayer::Board,
            Rect::new(mid_x, footer.y, mid_w, footer.height),
            footer,
            HitTarget::FeedbackBanner,
        );

        let right_w = inner_x + inner_w - right_x;
        let dn_lbl = format!("{} more", g.page_down);
        let dn_w = u16::try_from(theme.display_width(&dn_lbl)).unwrap_or(right_w);
        let dn_tx = right_x + right_w.saturating_sub(dn_w) / 2;
        put_str_clipped(
            buf,
            dn_tx,
            mid_y,
            right_x + right_w,
            &dn_lbl,
            theme.style(ThemeRole::Text),
            theme,
        );
        hit_map.push_clipped(
            HitLayer::Board,
            Rect::new(right_x, footer.y, right_w, footer.height),
            footer,
            HitTarget::PhonePageDown,
        );
        return;
    }

    let zones: [(String, HitTarget); 4] = [
        (format!("{} more", g.page_up), HitTarget::PhonePageUp),
        ("Find".to_owned(), HitTarget::PhoneFind),
        ("Menu".to_owned(), HitTarget::PhoneMenu),
        (format!("{} more", g.page_down), HitTarget::PhonePageDown),
    ];
    for (idx, (label, target)) in zones.into_iter().enumerate() {
        let idx_u16 = u16::try_from(idx).unwrap_or(0);
        let zx = inner_x + idx_u16 * zone_w;
        let zw = if idx == 3 {
            inner_x + inner_w - zx
        } else {
            zone_w
        };
        let lw = u16::try_from(theme.display_width(&label)).unwrap_or(zw);
        let tx = zx + zw.saturating_sub(lw) / 2;
        put_str_clipped(
            buf,
            tx,
            mid_y,
            zx + zw,
            &label,
            theme.style(ThemeRole::Text),
            theme,
        );
        hit_map.push_clipped(
            HitLayer::Board,
            Rect::new(zx, footer.y, zw, footer.height),
            footer,
            target,
        );
    }
}

pub(crate) enum PhoneProseLine {
    Runs(Vec<StyledRun>),
    TwoColumn {
        left: Vec<StyledRun>,
        right_offset: u16,
        right: Vec<StyledRun>,
    },
    Blank,
}

enum PhoneDetailBlock {
    Prose(PhoneProseLine),
    Button {
        label: String,
        role: ThemeRole,
        action: Option<DetailsActionKind>,
    },
}

impl PhoneDetailBlock {
    const fn height(&self) -> usize {
        match self {
            Self::Prose(_) => 1,
            Self::Button { .. } => 3,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PhonePagePlan {
    pub(crate) overflowing: bool,
    pub(crate) start_block: usize,
    pub(crate) end_block: usize,
    pub(crate) resolved_scroll: usize,
    pub(crate) max_scroll: usize,
    pub(crate) next_page: Option<usize>,
    pub(crate) prev_page: Option<usize>,
}

/// Partitions phone Details blocks into pages whose boundaries always fall strictly BEFORE
/// complete blocks (never slicing or dropping a 3-row button offscreen).
pub(crate) fn resolve_phone_detail_pages(
    heights: &[usize],
    view_h: usize,
    requested_scroll: usize,
) -> PhonePagePlan {
    if heights.is_empty() || view_h == 0 {
        return PhonePagePlan {
            overflowing: false,
            start_block: 0,
            end_block: 0,
            resolved_scroll: 0,
            max_scroll: 0,
            next_page: None,
            prev_page: None,
        };
    }

    let mut block_starts = Vec::with_capacity(heights.len());
    let mut total_h = 0usize;
    for &h in heights {
        block_starts.push(total_h);
        total_h += h;
    }

    if total_h <= view_h {
        return PhonePagePlan {
            overflowing: false,
            start_block: 0,
            end_block: heights.len(),
            resolved_scroll: 0,
            max_scroll: 0,
            next_page: None,
            prev_page: None,
        };
    }

    let mut page_starts_y = Vec::new();
    let mut b = 0usize;
    while b < heights.len() {
        page_starts_y.push(block_starts[b]);
        let mut used = heights[b];
        b += 1;
        while b < heights.len() && used + heights[b] <= view_h {
            used += heights[b];
            b += 1;
        }
    }

    let max_scroll = page_starts_y.last().copied().unwrap_or(0);
    let clamped = requested_scroll.min(max_scroll);
    // Align strictly BEFORE any multi-row button containing `clamped`.
    let start_block = block_starts
        .iter()
        .rposition(|&y| y <= clamped)
        .unwrap_or(0);
    let resolved_scroll = block_starts[start_block];

    let mut end_block = start_block;
    let mut used = 0usize;
    while end_block < heights.len() {
        let h = heights[end_block];
        if used + h > view_h {
            break;
        }
        used += h;
        end_block += 1;
    }
    // Guarantee forward progress if the viewport is narrower than a single non-button block.
    if end_block == start_block && heights[start_block] <= view_h {
        end_block = start_block + 1;
    }

    let next_page = (end_block < heights.len()).then(|| block_starts[end_block].min(max_scroll));
    let prev_page = if resolved_scroll == 0 {
        None
    } else {
        Some(
            page_starts_y
                .iter()
                .copied()
                .rev()
                .find(|&p| p < resolved_scroll)
                .unwrap_or(0),
        )
    };

    PhonePagePlan {
        overflowing: true,
        start_block,
        end_block,
        resolved_scroll,
        max_scroll,
        next_page,
        prev_page,
    }
}

pub(crate) fn render_phone_header_zones_on_layer(
    buf: &mut Buffer,
    header: Rect,
    layer: HitLayer,
    zones: &[(&str, Option<HitTarget>)],
    theme: &Theme,
    hit_map: &mut HitMap,
) {
    if zones.is_empty() || header.width < 4 || header.height < 3 {
        return;
    }
    let nav_y = header.y + 1;
    let inner_x = header.x + 1;
    let inner_w = header.width.saturating_sub(2);
    let count = u16::try_from(zones.len()).unwrap_or(1);
    let zone_w = inner_w / count;

    for (idx, (label, target)) in zones.iter().enumerate() {
        let idx_u16 = u16::try_from(idx).unwrap_or(0);
        let zx = inner_x + idx_u16 * zone_w;
        let zw = if idx + 1 == zones.len() {
            inner_x + inner_w - zx
        } else {
            zone_w
        };
        let enabled = target.is_some();
        let style = if enabled {
            theme.style(ThemeRole::Text)
        } else {
            theme.style(ThemeRole::Quiet)
        };
        let fitted = truncate_to_width(label, usize::from(zw), theme);
        let lw = u16::try_from(theme.display_width(&fitted)).unwrap_or(zw);
        let tx = zx + zw.saturating_sub(lw) / 2;
        put_str_clipped(buf, tx, nav_y, zx + zw, &fitted, style, theme);
        if let Some(hit_target) = target {
            hit_map.push_clipped(
                layer,
                Rect::new(zx, header.y, zw, header.height),
                header,
                hit_target.clone(),
            );
        }
    }
}

fn render_phone_header_zones(
    buf: &mut Buffer,
    header: Rect,
    zones: &[(&str, Option<HitTarget>)],
    theme: &Theme,
    hit_map: &mut HitMap,
) {
    render_phone_header_zones_on_layer(buf, header, HitLayer::Board, zones, theme, hit_map);
}

/// Renders a phone surface header nav row while a transient 3,000 ms feedback banner is active:
/// preserves `Back` on the left and compact `▲`/`▼` paging on the right (when overflowing), giving
/// the middle feedback zone maximum readable width and a tap target (`HitTarget::FeedbackBanner`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_phone_header_with_feedback(
    buf: &mut Buffer,
    header: Rect,
    layer: HitLayer,
    feedback: &str,
    back_target: HitTarget,
    overflowing: bool,
    up_target: Option<HitTarget>,
    down_target: Option<HitTarget>,
    theme: &Theme,
    hit_map: &mut HitMap,
) {
    let g = theme.glyphs();
    let nav_y = header.y + 1;
    let inner_x = header.x + 1;
    let inner_w = header.width.saturating_sub(2);
    if inner_w < 12 {
        return;
    }

    let back_lbl = format!("{} Back", g.arrow_left);
    let back_w = 8u16.min(inner_w / 3);
    let back_fit = truncate_to_width(&back_lbl, usize::from(back_w), theme);
    let back_text_width = u16::try_from(theme.display_width(&back_fit)).unwrap_or(back_w);
    put_str_clipped(
        buf,
        inner_x + back_w.saturating_sub(back_text_width) / 2,
        nav_y,
        inner_x + back_w,
        &back_fit,
        theme.style(ThemeRole::Text),
        theme,
    );
    hit_map.push_clipped(
        layer,
        Rect::new(inner_x, header.y, back_w, header.height),
        header,
        back_target,
    );

    let paging_total = if overflowing { 8u16 } else { 0u16 };
    let mid_x = inner_x + back_w;
    let mid_w = inner_w.saturating_sub(back_w + paging_total);
    let clean = clean_single_line(feedback);
    let fb_fit = truncate_to_width(&clean, usize::from(mid_w.saturating_sub(1)), theme);
    let fb_text_width = u16::try_from(theme.display_width(&fb_fit)).unwrap_or(mid_w);
    put_str_clipped(
        buf,
        mid_x + mid_w.saturating_sub(fb_text_width) / 2,
        nav_y,
        mid_x + mid_w,
        &fb_fit,
        theme.style(ThemeRole::Text),
        theme,
    );
    if mid_w > 0 {
        hit_map.push_clipped(
            layer,
            Rect::new(mid_x, header.y, mid_w, header.height),
            header,
            HitTarget::FeedbackBanner,
        );
    }

    if overflowing {
        let up_x = mid_x + mid_w;
        let dn_x = up_x + 4;
        let up_style = if up_target.is_some() {
            theme.style(ThemeRole::Text)
        } else {
            theme.style(ThemeRole::Quiet)
        };
        let dn_style = if down_target.is_some() {
            theme.style(ThemeRole::Text)
        } else {
            theme.style(ThemeRole::Quiet)
        };
        put_str_clipped(buf, up_x + 1, nav_y, up_x + 4, g.page_up, up_style, theme);
        if let Some(t) = up_target {
            hit_map.push_clipped(
                layer,
                Rect::new(up_x, header.y, 4, header.height),
                header,
                t,
            );
        }
        put_str_clipped(buf, dn_x + 1, nav_y, dn_x + 4, g.page_down, dn_style, theme);
        if let Some(t) = down_target {
            hit_map.push_clipped(
                layer,
                Rect::new(dn_x, header.y, 4, header.height),
                header,
                t,
            );
        }
    }
}

#[allow(clippy::too_many_lines)]
fn render_phone_details_surface(
    buf: &mut Buffer,
    layout: BoardLayout,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    osc8_links: &mut Vec<Osc8Link>,
    hit_map: &mut HitMap,
) -> ScrollBounds {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let header = layout.header;
    let body = layout.details;
    let line_style = theme.style(ThemeRole::Lines);

    let item = selected_board_item(snapshot, ctx.selected_pr);
    let detail = item.and_then(|i| snapshot.pr_details.get(&i.key));

    // Build all body blocks first so we know whether the sheet overflows before drawing header.
    let prose_x = body.x + 2;
    let prose_w = usize::from(body.width.saturating_sub(4));
    let mut blocks: Vec<PhoneDetailBlock> = Vec::new();

    if let Some(it) = item {
        // Title with cursor prefix (preserve user text verbatim).
        let title = format!("{} {}", g.cursor, clean_single_line(&it.title));
        for seg in wrap_text_to_width(&title, prose_w, prose_w, theme) {
            blocks.push(PhoneDetailBlock::Prose(PhoneProseLine::Runs(vec![
                StyledRun {
                    text: seg,
                    style: theme.bold(ThemeRole::Text),
                },
            ])));
        }

        // Provider · role · finish.
        let meta = build_provider_meta_line(it, detail, overlay.picker_override, theme);
        blocks.push(PhoneDetailBlock::Prose(PhoneProseLine::Runs(meta.runs)));

        // Readiness: pair items ONLY when both fit completely without truncation; otherwise render
        // full-width wrapped lines. Pending reviews always occupy their own full-width line(s).
        let half = prose_w / 2;
        let right_offset = u16::try_from(half).unwrap_or(0);
        let mut r_idx = 0usize;
        while r_idx < it.readiness.len() {
            let first = &it.readiness[r_idx];
            let (g0, r0, l0) = readiness_glyph_and_roles(first.state, g);
            let left_text = g.sanitize_chrome_text(&compact_readiness_label(&first.label));
            let left_w = theme.display_width(&format!("{g0} {left_text}"));

            let paired = it.readiness.get(r_idx + 1).and_then(|second| {
                let (g1, r1, l1) = readiness_glyph_and_roles(second.state, g);
                let right_text = g.sanitize_chrome_text(&compact_readiness_label(&second.label));
                let right_w = theme.display_width(&format!("{g1} {right_text}"));
                if left_w + 2 <= half && right_w <= prose_w.saturating_sub(half) {
                    Some((g1, r1, l1, right_text))
                } else {
                    None
                }
            });

            if let Some((g1, r1, l1, right_text)) = paired {
                blocks.push(PhoneDetailBlock::Prose(PhoneProseLine::TwoColumn {
                    left: vec![
                        StyledRun {
                            text: format!("{g0} "),
                            style: theme.style(r0),
                        },
                        StyledRun {
                            text: left_text,
                            style: theme.style(l0),
                        },
                    ],
                    right_offset,
                    right: vec![
                        StyledRun {
                            text: format!("{g1} "),
                            style: theme.style(r1),
                        },
                        StyledRun {
                            text: right_text,
                            style: theme.style(l1),
                        },
                    ],
                }));
                r_idx += 2;
            } else {
                let text_budget = prose_w.saturating_sub(2);
                for (seg_i, seg) in wrap_text_to_width(&left_text, text_budget, text_budget, theme)
                    .into_iter()
                    .enumerate()
                {
                    if seg_i == 0 {
                        blocks.push(PhoneDetailBlock::Prose(PhoneProseLine::Runs(vec![
                            StyledRun {
                                text: format!("{g0} "),
                                style: theme.style(r0),
                            },
                            StyledRun {
                                text: seg,
                                style: theme.style(l0),
                            },
                        ])));
                    } else {
                        blocks.push(PhoneDetailBlock::Prose(PhoneProseLine::Runs(vec![
                            StyledRun {
                                text: format!("  {seg}"),
                                style: theme.style(l0),
                            },
                        ])));
                    }
                }
                r_idx += 1;
            }
        }

        for pending_line in build_pending_reviews_detail_lines(&it.pending_reviews, prose_w, theme)
        {
            blocks.push(PhoneDetailBlock::Prose(PhoneProseLine::Runs(
                pending_line.runs,
            )));
        }

        if let Some((notice_text, notice_role)) = session_recovery_notice(
            it,
            detail.and_then(|d| d.session.as_ref()),
            snapshot.captured_at,
        ) {
            for seg in wrap_text_to_width(&notice_text, prose_w, prose_w, theme) {
                blocks.push(PhoneDetailBlock::Prose(PhoneProseLine::Runs(vec![
                    StyledRun {
                        text: seg,
                        style: theme.style(notice_role),
                    },
                ])));
            }
        }

        // Hold / impact compact line.
        if let Some(hold) = detail.and_then(|d| d.open_hold.as_ref()) {
            if hold.is_heartbeat_fresh(snapshot.captured_at) {
                let mut parts = Vec::new();
                if let Some(plan) = &hold.merge_plan {
                    parts.push(clean_single_line(&plan.method.describe(&plan.base_branch)));
                }
                if let Some(impact) = &hold.impact {
                    parts.push(clean_single_line(impact));
                }
                if !parts.is_empty() {
                    let sep = format!(" {} ", g.mid_dot);
                    let line = parts.join(&sep);
                    let fitted = truncate_to_width(&line, prose_w, theme);
                    blocks.push(PhoneDetailBlock::Prose(PhoneProseLine::Runs(vec![
                        StyledRun {
                            text: fitted,
                            style: theme.style(ThemeRole::Quiet),
                        },
                    ])));
                }
            } else {
                for seg in
                    wrap_text_to_width("Hold expired. Nothing sent.", prose_w, prose_w, theme)
                {
                    blocks.push(PhoneDetailBlock::Prose(PhoneProseLine::Runs(vec![
                        StyledRun {
                            text: seg,
                            style: theme.style(ThemeRole::Bad),
                        },
                    ])));
                }
            }
        }

        // Blank spacer row before 3-row bordered buttons.
        blocks.push(PhoneDetailBlock::Prose(PhoneProseLine::Blank));

        // Ordered full-width 3-row bordered phone buttons (`docs/design.md#phone--pr-details--42x24`):
        // Go ahead, Not yet, Open agent (or disabled slot when can_stop && !can_attach),
        // Open browser, Stop session — ALWAYS keeping Stop 4 button positions away from Go ahead!
        if let Some(hold) = detail.and_then(|d| d.open_hold.as_ref()) {
            blocks.push(PhoneDetailBlock::Button {
                label: "Go ahead".to_owned(),
                role: if hold.verification.can_confirm()
                    && hold.is_heartbeat_fresh(snapshot.captured_at)
                {
                    ThemeRole::Good
                } else {
                    ThemeRole::Quiet
                },
                action: Some(DetailsActionKind::GoAhead {
                    hold_id: hold.id.clone(),
                    revision: hold.revision,
                    session_id: hold.session_id.clone(),
                }),
            });
            blocks.push(PhoneDetailBlock::Button {
                label: "Not yet".to_owned(),
                role: ThemeRole::Text,
                action: Some(DetailsActionKind::NotYet {
                    hold_id: hold.id.clone(),
                    revision: hold.revision,
                    session_id: hold.session_id.clone(),
                }),
            });
        } else if let Some(q) = detail.and_then(|d| d.open_question.as_ref()) {
            blocks.push(PhoneDetailBlock::Button {
                label: "Answer question".to_owned(),
                role: ThemeRole::Text,
                action: Some(DetailsActionKind::AnswerQuestion {
                    question_id: q.id.clone(),
                    revision: q.revision,
                    session_id: q.session_id.clone(),
                }),
            });
        } else if it.group != AttentionGroup::DoneToday {
            for &wf in &it.eligible_workflows {
                let hold_lbl = format!("{} {} hold", wf.display_name(), g.mid_dot);
                let auto_lbl = format!("{} {} auto", wf.display_name(), g.mid_dot);
                blocks.push(PhoneDetailBlock::Button {
                    label: hold_lbl,
                    role: ThemeRole::Text,
                    action: Some(DetailsActionKind::StartWorkflow {
                        workflow: wf,
                        finish: FinishMode::Hold,
                    }),
                });
                blocks.push(PhoneDetailBlock::Button {
                    label: auto_lbl,
                    role: ThemeRole::Text,
                    action: Some(DetailsActionKind::StartWorkflow {
                        workflow: wf,
                        finish: FinishMode::Auto,
                    }),
                });
            }
            blocks.push(PhoneDetailBlock::Button {
                label: "Pick agent".to_owned(),
                role: ThemeRole::Text,
                action: Some(DetailsActionKind::PickAgent),
            });
        }

        if let Some(sess) = detail.and_then(|d| d.session.as_ref()) {
            if sess.can_attach {
                blocks.push(PhoneDetailBlock::Button {
                    label: "Open agent".to_owned(),
                    role: ThemeRole::Text,
                    action: Some(DetailsActionKind::OpenAgent {
                        session_id: sess.session.session_id.clone(),
                    }),
                });
            } else if sess.can_stop {
                // Keep the 3-row slot occupied (non-interactive, NO HitTarget) so `Stop session`
                // stays exactly 4 button positions away from `Go ahead` per `docs/design.md`.
                blocks.push(PhoneDetailBlock::Button {
                    label: "Open agent (unavailable)".to_owned(),
                    role: ThemeRole::Quiet,
                    action: None,
                });
            }
        }
        blocks.push(PhoneDetailBlock::Button {
            label: "Open browser".to_owned(),
            role: ThemeRole::Text,
            action: Some(DetailsActionKind::OpenBrowser),
        });
        if let Some(sess) = detail.and_then(|d| d.session.as_ref())
            && sess.can_stop
        {
            blocks.push(PhoneDetailBlock::Button {
                label: "Stop session".to_owned(),
                role: ThemeRole::Bad,
                action: Some(DetailsActionKind::StopSession {
                    session_id: sess.session.session_id.clone(),
                }),
            });
        }
    }

    let heights: Vec<usize> = blocks.iter().map(PhoneDetailBlock::height).collect();
    let view_h = usize::from(body.height);
    let plan = resolve_phone_detail_pages(&heights, view_h, ctx.details_scroll);

    // Header row 0: slug + short SHA.
    draw_horizontal_border(
        buf,
        header.x,
        header.y,
        header.width,
        g.top_left,
        g.h_rule,
        g.top_right,
        line_style,
        theme,
    );
    if let Some(it) = item {
        let sha_entry = detail
            .map(|d| short_head_sha(&d.pull_request.head_sha))
            .filter(|sha| !sha.is_empty())
            .map(|sha| {
                let sha_lbl = format!(" {sha} ");
                let sw = u16::try_from(theme.display_width(&sha_lbl)).unwrap_or(0);
                let sx = header.right().saturating_sub(1 + sw);
                (sha_lbl, sx)
            });

        // Clip slug strictly before the SHA span (or right border when SHA is absent) so the
        // rendered text and any recorded OSC 8 span match cell-for-cell without overlapping.
        let right_border_limit = header.right().saturating_sub(2);
        let slug_limit = sha_entry
            .as_ref()
            .map_or(right_border_limit, |(_, sx)| (*sx).min(right_border_limit));
        let slug_start = header.x.saturating_add(3);
        let slug_inner = it.key.slug();
        let slug_style = theme.bold(ThemeRole::Text);

        if header.x.saturating_add(2) < slug_limit {
            put_str_clipped(
                buf,
                header.x + 2,
                header.y,
                slug_limit,
                " ",
                slug_style,
                theme,
            );
        }
        let avail_slug_w = usize::from(slug_limit.saturating_sub(slug_start));
        let (visible_slug, visible_w) = clip_str_to_width(&slug_inner, avail_slug_w, theme);
        if visible_w > 0 {
            let after_slug = put_str_clipped(
                buf,
                slug_start,
                header.y,
                slug_limit,
                &visible_slug,
                slug_style,
                theme,
            );
            if after_slug < slug_limit {
                put_str_clipped(
                    buf, after_slug, header.y, slug_limit, " ", slug_style, theme,
                );
            }
            if overlay.osc8_hyperlinks {
                osc8_links.push(Osc8Link {
                    col: slug_start,
                    row: header.y,
                    width: visible_w,
                    pr_key: it.key.clone(),
                    label: visible_slug,
                    style: slug_style,
                });
            }
        }
        if let Some((sha_lbl, sx)) = sha_entry {
            put_str_clipped(
                buf,
                sx,
                header.y,
                header.right().saturating_sub(1),
                &sha_lbl,
                theme.style(ThemeRole::Quiet),
                theme,
            );
        }
    }

    // Header row 1: fixed 4-zone `← Back | History | ▲ more | ▼ more` when overflowing, or
    // 2-zone `← Back | History` when all content fits on one screen.
    let nav_y = header.y + 1;
    put_str_clipped(
        buf,
        header.x,
        nav_y,
        header.right(),
        g.v_rule,
        line_style,
        theme,
    );
    put_str_clipped(
        buf,
        header.right().saturating_sub(1),
        nav_y,
        header.right(),
        g.v_rule,
        line_style,
        theme,
    );
    let back_lbl = format!("{} Back", g.arrow_left);
    if let Some(feedback) = overlay.feedback_message.filter(|s| !s.is_empty()) {
        // Keep Back and paging active while showing feedback in the middle zone (tap for full text).
        render_phone_header_with_feedback(
            buf,
            header,
            HitLayer::Board,
            feedback,
            HitTarget::PhoneBack,
            plan.overflowing,
            plan.prev_page.map(|_| HitTarget::PhonePageUp),
            plan.next_page.map(|_| HitTarget::PhonePageDown),
            theme,
            hit_map,
        );
    } else if plan.overflowing {
        let up_lbl = format!("{} more", g.page_up);
        let down_lbl = format!("{} more", g.page_down);
        let zones = [
            (back_lbl.as_str(), Some(HitTarget::PhoneBack)),
            ("History", Some(HitTarget::PhoneHistory)),
            (
                up_lbl.as_str(),
                plan.prev_page.map(|_| HitTarget::PhonePageUp),
            ),
            (
                down_lbl.as_str(),
                plan.next_page.map(|_| HitTarget::PhonePageDown),
            ),
        ];
        render_phone_header_zones(buf, header, &zones, theme, hit_map);
    } else {
        put_str_clipped(
            buf,
            header.x + 2,
            nav_y,
            header.x + header.width / 2,
            &back_lbl,
            theme.style(ThemeRole::Text),
            theme,
        );
        hit_map.push_clipped(
            HitLayer::Board,
            Rect::new(header.x, header.y, header.width / 2, header.height),
            header,
            HitTarget::PhoneBack,
        );

        let hist_lbl = "History";
        let hw = u16::try_from(theme.display_width(hist_lbl)).unwrap_or(7);
        let hx = header.right().saturating_sub(2 + hw);
        put_str_clipped(
            buf,
            hx,
            nav_y,
            header.right().saturating_sub(1),
            hist_lbl,
            theme.style(ThemeRole::Text),
            theme,
        );
        hit_map.push_clipped(
            HitLayer::Board,
            Rect::new(
                header.x + header.width / 2,
                header.y,
                header.width - header.width / 2,
                header.height,
            ),
            header,
            HitTarget::PhoneHistory,
        );
    }

    draw_horizontal_border(
        buf,
        header.x,
        header.y + 2,
        header.width,
        g.tee_left,
        g.h_rule,
        g.tee_right,
        line_style,
        theme,
    );

    // Body rails.
    for y in body.y..body.bottom() {
        put_str_clipped(buf, body.x, y, body.right(), g.v_rule, line_style, theme);
        put_str_clipped(
            buf,
            body.right().saturating_sub(1),
            y,
            body.right(),
            g.v_rule,
            line_style,
            theme,
        );
    }

    if let Some(it) = item {
        let mut cur_y = body.y;
        for block in &blocks[plan.start_block..plan.end_block] {
            match block {
                PhoneDetailBlock::Prose(prose_line) => {
                    if cur_y >= body.bottom() {
                        break;
                    }
                    match prose_line {
                        PhoneProseLine::Runs(runs) => {
                            let mut mx = prose_x;
                            for run in runs {
                                mx = put_str_clipped(
                                    buf,
                                    mx,
                                    cur_y,
                                    body.right().saturating_sub(2),
                                    &run.text,
                                    run.style,
                                    theme,
                                );
                            }
                        }
                        PhoneProseLine::TwoColumn {
                            left,
                            right_offset,
                            right,
                        } => {
                            let mut lx = prose_x;
                            for run in left {
                                lx = put_str_clipped(
                                    buf,
                                    lx,
                                    cur_y,
                                    body.right().saturating_sub(2),
                                    &run.text,
                                    run.style,
                                    theme,
                                );
                            }
                            let mut rx = prose_x.saturating_add(*right_offset);
                            for run in right {
                                rx = put_str_clipped(
                                    buf,
                                    rx,
                                    cur_y,
                                    body.right().saturating_sub(2),
                                    &run.text,
                                    run.style,
                                    theme,
                                );
                            }
                        }
                        PhoneProseLine::Blank => {}
                    }
                    cur_y += 1;
                }
                PhoneDetailBlock::Button {
                    label,
                    role,
                    action,
                } => {
                    if cur_y.saturating_add(3) > body.bottom() {
                        break;
                    }
                    let btn_rect = Rect::new(body.x, cur_y, body.width, 3);
                    draw_box(buf, btn_rect, line_style, g);
                    let fitted =
                        truncate_to_width(label, usize::from(body.width).saturating_sub(4), theme);
                    let lw = u16::try_from(theme.display_width(&fitted)).unwrap_or(0);
                    let tx = btn_rect.x + btn_rect.width.saturating_sub(lw) / 2;
                    put_str_clipped(
                        buf,
                        tx,
                        btn_rect.y + 1,
                        btn_rect.right().saturating_sub(1),
                        &fitted,
                        theme.style(*role),
                        theme,
                    );
                    if let Some(act) = action {
                        hit_map.push_clipped(
                            HitLayer::Board,
                            btn_rect,
                            body,
                            HitTarget::DetailsAction {
                                pr_key: it.key.clone(),
                                action: act.clone(),
                            },
                        );
                    }
                    cur_y += 3;
                }
            }
        }
    }

    ScrollBounds {
        list_scroll: 0,
        max_list_scroll: 0,
        list_page_step: 0,
        details_scroll: plan.resolved_scroll,
        max_details_scroll: plan.max_scroll,
        details_page_step: view_h.saturating_sub(1).max(1),
        details_next_page: plan.next_page,
        details_prev_page: plan.prev_page,
    }
}

#[allow(clippy::too_many_lines)]
fn render_phone_history_surface(
    buf: &mut Buffer,
    layout: BoardLayout,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    hit_map: &mut HitMap,
) -> ScrollBounds {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let header = layout.header;
    let body = layout.details;
    let line_style = theme.style(ThemeRole::Lines);

    let item = selected_board_item(snapshot, ctx.selected_pr);
    let detail = item.and_then(|i| snapshot.pr_details.get(&i.key));

    let viewer_login = snapshot.refresh.viewer_login.as_deref();
    let prose_w = usize::from(body.width.saturating_sub(4));
    let lines: Vec<String> = detail.map_or_else(Vec::new, |d| {
        if d.history.is_empty() {
            vec!["No timeline events yet.".to_owned()]
        } else {
            let mut wrapped = Vec::new();
            for ev in &d.history {
                let compact = format_history_compact_text(ev, viewer_login, ctx.time_zone, theme);
                for (idx, seg) in
                    wrap_text_to_width(&compact, prose_w, prose_w.saturating_sub(2), theme)
                        .into_iter()
                        .enumerate()
                {
                    if idx == 0 {
                        wrapped.push(seg);
                    } else {
                        wrapped.push(format!("  {seg}"));
                    }
                }
            }
            wrapped
        }
    });
    let view_h = usize::from(body.height);
    let max_scroll = lines.len().saturating_sub(view_h);
    let start = ctx.details_scroll.min(max_scroll);
    let page_step = view_h.saturating_sub(1).max(1);
    let next_page = (start < max_scroll).then(|| start.saturating_add(page_step).min(max_scroll));
    let prev_page = (start > 0).then(|| start.saturating_sub(page_step));

    draw_horizontal_border(
        buf,
        header.x,
        header.y,
        header.width,
        g.top_left,
        g.h_rule,
        g.top_right,
        line_style,
        theme,
    );
    let title = item.map_or_else(
        || " History ".to_owned(),
        |it| format!(" History {} {} ", g.mid_dot, it.key.slug()),
    );
    let fitted_title =
        truncate_to_width(&title, usize::from(header.width).saturating_sub(4), theme);
    put_str_clipped(
        buf,
        header.x + 2,
        header.y,
        header.right().saturating_sub(2),
        &fitted_title,
        theme.bold(ThemeRole::Text),
        theme,
    );

    let nav_y = header.y + 1;
    put_str_clipped(
        buf,
        header.x,
        nav_y,
        header.right(),
        g.v_rule,
        line_style,
        theme,
    );
    put_str_clipped(
        buf,
        header.right().saturating_sub(1),
        nav_y,
        header.right(),
        g.v_rule,
        line_style,
        theme,
    );
    let back_lbl = format!("{} Back", g.arrow_left);
    if let Some(feedback) = overlay.feedback_message.filter(|s| !s.is_empty()) {
        render_phone_header_with_feedback(
            buf,
            header,
            HitLayer::Board,
            feedback,
            HitTarget::PhoneBack,
            max_scroll > 0,
            prev_page.map(|_| HitTarget::PhonePageUp),
            next_page.map(|_| HitTarget::PhonePageDown),
            theme,
            hit_map,
        );
    } else if max_scroll > 0 {
        let up_lbl = format!("{} more", g.page_up);
        let down_lbl = format!("{} more", g.page_down);
        let zones = [
            (back_lbl.as_str(), Some(HitTarget::PhoneBack)),
            (up_lbl.as_str(), prev_page.map(|_| HitTarget::PhonePageUp)),
            (
                down_lbl.as_str(),
                next_page.map(|_| HitTarget::PhonePageDown),
            ),
        ];
        render_phone_header_zones(buf, header, &zones, theme, hit_map);
    } else {
        put_str_clipped(
            buf,
            header.x + 2,
            nav_y,
            header.x + header.width / 2,
            &back_lbl,
            theme.style(ThemeRole::Text),
            theme,
        );
        hit_map.push_clipped(
            HitLayer::Board,
            Rect::new(header.x, header.y, header.width / 2, header.height),
            header,
            HitTarget::PhoneBack,
        );
    }

    draw_horizontal_border(
        buf,
        header.x,
        header.y + 2,
        header.width,
        g.tee_left,
        g.h_rule,
        g.tee_right,
        line_style,
        theme,
    );

    for y in body.y..body.bottom() {
        put_str_clipped(buf, body.x, y, body.right(), g.v_rule, line_style, theme);
        put_str_clipped(
            buf,
            body.right().saturating_sub(1),
            y,
            body.right(),
            g.v_rule,
            line_style,
            theme,
        );
    }

    let prose_x = body.x + 2;
    let prose_w = usize::from(body.width.saturating_sub(4));
    for (i, line) in lines.iter().skip(start).take(view_h).enumerate() {
        let y = body.y + u16::try_from(i).unwrap_or(0);
        let fitted = truncate_to_width(line, prose_w, theme);
        put_str_clipped(
            buf,
            prose_x,
            y,
            body.right().saturating_sub(2),
            &fitted,
            theme.style(ThemeRole::Text),
            theme,
        );
    }

    ScrollBounds {
        list_scroll: 0,
        max_list_scroll: 0,
        list_page_step: 0,
        details_scroll: start,
        max_details_scroll: max_scroll,
        details_page_step: page_step,
        details_next_page: next_page,
        details_prev_page: prev_page,
    }
}

// ---------------------------------------------------------------------------
// History, readiness, keycap, and grapheme-safe text helpers
// ---------------------------------------------------------------------------

pub(crate) fn format_local_hhmm(ts: Timestamp, tz: &TimeZone) -> String {
    let dt = tz.to_datetime(ts);
    format!("{:02}:{:02}", dt.hour(), dt.minute())
}

pub(crate) fn short_head_sha(full_sha: &str) -> String {
    let clean = clean_single_line(full_sha);
    clean.chars().take(7).collect()
}

pub(crate) fn format_author_display(login: &str) -> String {
    let clean = clean_single_line(login);
    let mut chars = clean.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(clean.len());
    for ch in first.to_uppercase() {
        out.push(ch);
    }
    out.push_str(chars.as_str());
    out
}

const fn readiness_glyph_and_roles(
    state: ReadinessState,
    g: &ChromeGlyphs,
) -> (&'static str, ThemeRole, ThemeRole) {
    match state {
        ReadinessState::Pass => (g.pass, ThemeRole::Good, ThemeRole::Text),
        ReadinessState::Fail => (g.fail, ThemeRole::Bad, ThemeRole::Bad),
        ReadinessState::Pending => (g.pending, ThemeRole::Quiet, ThemeRole::Quiet),
    }
}

fn compact_readiness_label(label: &str) -> String {
    match label {
        "Required checks passing" => "Checks passing".to_owned(),
        "No merge conflicts" => "Clean".to_owned(),
        other => clean_single_line(other),
    }
}

pub(crate) const fn hold_verification_notice(ver: &HoldVerification) -> &'static str {
    match ver {
        HoldVerification::Verified => "",
        HoldVerification::CacheLag => {
            "Latest checks and approvals are still loading for this commit."
        }
        HoldVerification::Superseded { reason } => reason.sentence(),
        HoldVerification::Offline => "Offline. Cannot verify commit.",
        HoldVerification::MissingEvidence => "Readiness evidence incomplete.",
    }
}

fn is_mergeability_readiness_label(label: &str) -> bool {
    matches!(
        label,
        "No merge conflicts" | "Resolve merge conflicts" | "Merge status pending"
    )
}

fn session_recovery_notice(
    item: &BoardItem,
    session: Option<&riposte_app::backend::SessionSnapshot>,
    now: Timestamp,
) -> Option<(String, ThemeRole)> {
    let sess = session?;
    match sess.signal {
        SessionSignal::Stopped { provider, .. } => {
            let msg = if sess.can_attach {
                format!("{} stopped. Open agent to resume.", provider.display_name())
            } else if let Some(wf) = item.eligible_workflows.first() {
                format!(
                    "{} stopped. Start {} again to continue.",
                    provider.display_name(),
                    wf.display_name()
                )
            } else {
                format!("{} stopped.", provider.display_name())
            };
            Some((msg, ThemeRole::Bad))
        }
        SessionSignal::Unconfirmed { provider, since } => {
            let elapsed_secs =
                u64::try_from(now.as_second().saturating_sub(since.as_second())).unwrap_or(0);
            let age = format_compact_age(elapsed_secs);
            Some((
                format!(
                    "{} activity unknown. Last update {age} ago.",
                    provider.display_name()
                ),
                ThemeRole::Quiet,
            ))
        }
        _ => None,
    }
}

/// Formats informational pending review assignments for Details Readiness:
/// `○ Pending reviews (2)  Aiko, team WEB` (Quiet glyph + Quiet label + Text names), wrapping
/// cleanly at commas with a 2-cell hanging indent and moving names below the label on narrow
/// viewports when label + first name cannot share line 1.
#[allow(clippy::too_many_lines)]
fn build_pending_reviews_detail_lines(
    summary: &PendingReviewsSummary,
    width: usize,
    theme: &Theme,
) -> Vec<DetailLine> {
    let Some(raw_label) = summary.details_label() else {
        return Vec::new();
    };
    let g = theme.glyphs();
    let label = g.sanitize_chrome_text(&raw_label);
    let glyph_prefix = format!("{} ", g.pending);
    let names = summary.display_names();

    if names.is_empty() {
        let budget = width.saturating_sub(2);
        return wrap_text_to_width(&label, budget, budget, theme)
            .into_iter()
            .enumerate()
            .map(|(i, seg)| {
                if i == 0 {
                    DetailLine {
                        runs: vec![
                            StyledRun {
                                text: glyph_prefix.clone(),
                                style: theme.style(ThemeRole::Quiet),
                            },
                            StyledRun {
                                text: seg,
                                style: theme.style(ThemeRole::Quiet),
                            },
                        ],
                        hits: Vec::new(),
                    }
                } else {
                    DetailLine::single(format!("  {seg}"), theme.style(ThemeRole::Quiet))
                }
            })
            .collect();
    }

    let label_w = theme.display_width(&glyph_prefix) + theme.display_width(&label);
    let first_name_w = theme.display_width(&names[0]);
    let comma_suffix =
        |idx: usize, len: usize| -> &'static str { if idx + 1 < len { "," } else { "" } };

    let mut lines = Vec::new();
    let mut cur_runs: Vec<StyledRun> = vec![
        StyledRun {
            text: glyph_prefix,
            style: theme.style(ThemeRole::Quiet),
        },
        StyledRun {
            text: label,
            style: theme.style(ThemeRole::Quiet),
        },
    ];
    let mut cur_w = label_w;
    let mut on_first_line = true;
    let mut names_on_cur_line = 0usize;

    // At 38 columns, move names below the label if the first name cannot fit alongside the label.
    if cur_w + 2 + first_name_w + usize::from(names.len() > 1) > width {
        lines.push(DetailLine {
            runs: std::mem::take(&mut cur_runs),
            hits: Vec::new(),
        });
        cur_runs.push(StyledRun {
            text: "  ".to_owned(),
            style: theme.style(ThemeRole::Text),
        });
        cur_w = 2;
        on_first_line = false;
    }

    for (idx, name) in names.iter().enumerate() {
        let piece = format!("{name}{}", comma_suffix(idx, names.len()));
        let piece_w = theme.display_width(&piece);
        let gap = if names_on_cur_line == 0 {
            if on_first_line { "  " } else { "" }
        } else {
            " "
        };
        let gap_w = gap.len();

        if names_on_cur_line > 0 && cur_w + gap_w + piece_w > width {
            lines.push(DetailLine {
                runs: std::mem::take(&mut cur_runs),
                hits: Vec::new(),
            });
            cur_runs.push(StyledRun {
                text: "  ".to_owned(),
                style: theme.style(ThemeRole::Text),
            });
            cur_w = 2;
            on_first_line = false;
            names_on_cur_line = 0;
        }

        let eff_gap = if names_on_cur_line == 0 {
            if on_first_line { "  " } else { "" }
        } else {
            " "
        };
        if !eff_gap.is_empty() {
            cur_runs.push(StyledRun {
                text: eff_gap.to_owned(),
                style: theme.style(ThemeRole::Text),
            });
            cur_w += eff_gap.len();
        }

        if cur_w + piece_w <= width || names_on_cur_line > 0 {
            cur_runs.push(StyledRun {
                text: piece,
                style: theme.style(ThemeRole::Text),
            });
            cur_w += piece_w;
            names_on_cur_line += 1;
        } else {
            // Unusually long single name: wrap cleanly with 2-cell hanging indent.
            let segs = wrap_text_to_width(
                &piece,
                width.saturating_sub(2),
                width.saturating_sub(2),
                theme,
            );
            for (seg_i, seg) in segs.into_iter().enumerate() {
                if seg_i > 0 {
                    lines.push(DetailLine {
                        runs: std::mem::take(&mut cur_runs),
                        hits: Vec::new(),
                    });
                    cur_runs.push(StyledRun {
                        text: "  ".to_owned(),
                        style: theme.style(ThemeRole::Text),
                    });
                    cur_w = 2;
                }
                cur_w += theme.display_width(&seg);
                cur_runs.push(StyledRun {
                    text: seg,
                    style: theme.style(ThemeRole::Text),
                });
            }
            names_on_cur_line = 1;
        }
    }

    if !cur_runs.is_empty() {
        lines.push(DetailLine {
            runs: cur_runs,
            hits: Vec::new(),
        });
    }
    lines
}

fn format_history_event_parts(
    event: &PrEvent,
    viewer_login: Option<&str>,
) -> (&'static str, String) {
    format_history_event_parts_sized(event, viewer_login, false)
}

#[allow(clippy::too_many_lines)]
fn format_history_event_parts_sized(
    event: &PrEvent,
    viewer_login: Option<&str>,
    compact: bool,
) -> (&'static str, String) {
    let is_viewer = |login: &str| viewer_login.is_some_and(|v| v.eq_ignore_ascii_case(login));
    let actor_label = |author: &str| -> String {
        if is_viewer(author) {
            "You".to_owned()
        } else {
            format_author_display(author)
        }
    };

    match &event.kind {
        PrEventKind::ReviewSubmitted {
            author,
            verdict,
            points_raised,
            ..
        } => {
            let who = actor_label(author);
            match verdict {
                ReviewVerdict::Approved => (EMOJI_APPROVED, format!("Approved by {who}")),
                ReviewVerdict::ChangesRequested => {
                    if *points_raised > 0 {
                        (
                            EMOJI_CHANGES_REQUESTED,
                            format!("{who} requested changes ({points_raised})"),
                        )
                    } else {
                        (EMOJI_CHANGES_REQUESTED, format!("{who} requested changes"))
                    }
                }
                ReviewVerdict::Commented | ReviewVerdict::Dismissed => {
                    (EMOJI_REVIEWED, format!("{who} reviewed"))
                }
            }
        }
        PrEventKind::CommitPushed { sha, author } => {
            let who = actor_label(author);
            let short = short_head_sha(sha);
            (EMOJI_FIXED, format!("{who} pushed {short}"))
        }
        PrEventKind::CommentAdded { author, .. } => {
            let who = actor_label(author);
            (EMOJI_COMMENTED, format!("{who} commented"))
        }
        PrEventKind::Merged { by } => {
            let text = by.as_deref().map_or_else(
                || "Merged".to_owned(),
                |who| format!("Merged by {}", actor_label(who)),
            );
            (EMOJI_MERGED, text)
        }
        PrEventKind::ThreadResolved { .. } => (EMOJI_FIXED, "Resolved review point".to_owned()),
        PrEventKind::ReviewRequested { target } => {
            let text = match target {
                ReviewTarget::User { login } => {
                    let clean = clean_single_line(login);
                    if clean.is_empty() {
                        "Review requested".to_owned()
                    } else if is_viewer(&clean) {
                        "Asked you to review".to_owned()
                    } else {
                        format!("Asked {} to review", format_author_display(&clean))
                    }
                }
                ReviewTarget::Team { team_slug } => {
                    let clean = clean_single_line(team_slug);
                    if clean.is_empty() {
                        "Review requested".to_owned()
                    } else {
                        format!("Asked team {clean} to review")
                    }
                }
            };
            (EMOJI_REVIEWED, text)
        }
        PrEventKind::MarkedReadyForReview => (EMOJI_APPROVED, "Marked ready".to_owned()),
        PrEventKind::ConvertedToDraft => (EMOJI_WAITING, "Converted to draft".to_owned()),
        PrEventKind::ReviewDismissed {
            reviewer,
            dismissed_by,
            ..
        } => {
            let clean_rev = reviewer
                .as_deref()
                .map(clean_single_line)
                .filter(|s| !s.is_empty());
            let clean_actor = dismissed_by
                .as_deref()
                .map(clean_single_line)
                .filter(|s| !s.is_empty());
            let text = match (clean_rev, clean_actor) {
                (Some(rev), Some(actor)) if !compact => {
                    let poss = if is_viewer(&rev) {
                        "Your".to_owned()
                    } else {
                        format!("{}'s", format_author_display(&rev))
                    };
                    let by = if is_viewer(&actor) {
                        "you".to_owned()
                    } else {
                        format_author_display(&actor)
                    };
                    format!("{poss} review dismissed by {by}")
                }
                (Some(rev), _) => {
                    let poss = if is_viewer(&rev) {
                        "Your".to_owned()
                    } else {
                        format!("{}'s", format_author_display(&rev))
                    };
                    format!("{poss} review dismissed")
                }
                (None, Some(actor)) => {
                    let by = if is_viewer(&actor) {
                        "you".to_owned()
                    } else {
                        format_author_display(&actor)
                    };
                    format!("Review dismissed by {by}")
                }
                (None, None) => "Review dismissed".to_owned(),
            };
            (EMOJI_REVIEWED, text)
        }
        PrEventKind::Closed => (EMOJI_COMMENTED, "Closed".to_owned()),
        PrEventKind::Reopened => (EMOJI_COMMENTED, "Reopened".to_owned()),
    }
}

fn format_history_compact_text(
    event: &PrEvent,
    viewer_login: Option<&str>,
    tz: &TimeZone,
    theme: &Theme,
) -> String {
    let hhmm = format_local_hhmm(event.at, tz);
    let (emoji, summary) = format_history_event_parts_sized(event, viewer_login, true);
    format!("{hhmm}  {}{summary}", theme.emoji_prefix(emoji))
}

fn format_history_detail_lines(
    event: &PrEvent,
    viewer_login: Option<&str>,
    tz: &TimeZone,
    inner_w: usize,
    theme: &Theme,
) -> Vec<DetailLine> {
    let hhmm = format_local_hhmm(event.at, tz);
    let prefix = format!("{hhmm}   ");
    let prefix_w = theme.display_width(&prefix);
    let body_budget = inner_w.saturating_sub(prefix_w);

    let (emoji, preferred) = format_history_event_parts(event, viewer_login);
    let emoji_prefix = theme.emoji_prefix(emoji);
    let preferred_body = format!("{emoji_prefix}{preferred}");
    let body = if theme.display_width(&preferred_body) <= body_budget {
        preferred_body
    } else {
        let (_, compact) = format_history_event_parts_sized(event, viewer_login, true);
        format!("{emoji_prefix}{compact}")
    };

    let cont_indent = " ".repeat(prefix_w + theme.display_width(&emoji_prefix));
    let cont_budget = inner_w.saturating_sub(prefix_w + theme.display_width(&emoji_prefix));
    let segs = wrap_text_to_width(&body, body_budget, cont_budget.max(1), theme);
    segs.into_iter()
        .enumerate()
        .map(|(i, seg)| {
            if i == 0 {
                DetailLine {
                    runs: vec![
                        StyledRun {
                            text: prefix.clone(),
                            style: theme.style(ThemeRole::Quiet),
                        },
                        StyledRun {
                            text: seg,
                            style: theme.style(ThemeRole::Text),
                        },
                    ],
                    hits: Vec::new(),
                }
            } else {
                DetailLine::single(format!("{cont_indent}{seg}"), theme.style(ThemeRole::Text))
            }
        })
        .collect()
}

pub(crate) fn format_primary_key(keymap: &Keymap, action: KeyAction) -> String {
    keymap
        .keys_for(action)
        .first()
        .map_or_else(String::new, |k| format_key_cap(*k))
}

pub(crate) fn format_all_keys(keymap: &Keymap, action: KeyAction, g: &ChromeGlyphs) -> String {
    let keys = keymap.keys_for(action);
    keys.iter()
        .map(|k| format_key_cap_with_glyphs(*k, g))
        .collect::<Vec<_>>()
        .join(" / ")
}

pub(crate) fn format_key_cap_with_glyphs(key: KeyCode, g: &ChromeGlyphs) -> String {
    match key {
        KeyCode::Up => g.arrow_up.to_owned(),
        KeyCode::Down => g.arrow_down.to_owned(),
        KeyCode::Left => g.arrow_left.to_owned(),
        KeyCode::Right => g.arrow_right.to_owned(),
        other => format_key_cap(other),
    }
}

pub(crate) fn format_key_cap(key: KeyCode) -> String {
    match key {
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "Enter".to_owned(),
        KeyCode::Space => "Space".to_owned(),
        KeyCode::Tab => "Tab".to_owned(),
        KeyCode::BackTab => "Shift+Tab".to_owned(),
        KeyCode::Up => "Up".to_owned(),
        KeyCode::Down => "Down".to_owned(),
        KeyCode::Left => "Left".to_owned(),
        KeyCode::Right => "Right".to_owned(),
        KeyCode::PageUp => "PgUp".to_owned(),
        KeyCode::PageDown => "PgDn".to_owned(),
        KeyCode::Esc => "Esc".to_owned(),
    }
}

pub(crate) fn start_key_and_label(
    keymap: &Keymap,
    workflow: WorkflowKind,
) -> (String, &'static str) {
    match workflow {
        WorkflowKind::Attack => {
            let k = keymap
                .keys_for(KeyAction::Start)
                .first()
                .map_or_else(|| "a".to_owned(), |c| format_key_cap(*c));
            (k, "Attack")
        }
        WorkflowKind::Defend => {
            let keys = keymap.keys_for(KeyAction::Start);
            let k = keys
                .get(1)
                .or_else(|| keys.first())
                .map_or_else(|| "d".to_owned(), |c| format_key_cap(*c));
            (k, "Defend")
        }
        WorkflowKind::Fleche => {
            let k = format_primary_key(keymap, KeyAction::Fleche);
            (k, "Fl\u{00E8}che")
        }
    }
}

pub(crate) fn start_auto_key_and_label(
    keymap: &Keymap,
    workflow: WorkflowKind,
) -> (String, &'static str) {
    match workflow {
        WorkflowKind::Attack => {
            let k = keymap
                .keys_for(KeyAction::StartAuto)
                .first()
                .map_or_else(|| "A".to_owned(), |c| format_key_cap(*c));
            (k, "Attack")
        }
        WorkflowKind::Defend => {
            let keys = keymap.keys_for(KeyAction::StartAuto);
            let k = keys
                .get(1)
                .or_else(|| keys.first())
                .map_or_else(|| "D".to_owned(), |c| format_key_cap(*c));
            (k, "Defend")
        }
        WorkflowKind::Fleche => {
            let k = format_primary_key(keymap, KeyAction::FlecheAuto);
            (k, "Fl\u{00E8}che")
        }
    }
}

// ---------------------------------------------------------------------------
// Grapheme-safe width measurement, truncation, wrapping, and drawing primitives
// ---------------------------------------------------------------------------

fn runs_width(runs: &[StyledRun], theme: &Theme) -> usize {
    runs.iter().map(|r| theme.display_width(&r.text)).sum()
}

/// Truncates `text` strictly at extended grapheme cluster boundaries so its terminal display width
/// under `theme` never exceeds `max_width`, appending `theme.glyphs().ellipsis` (`…` or `~`) when
/// truncated.
pub fn truncate_to_width(text: &str, max_width: usize, theme: &Theme) -> String {
    if max_width == 0 {
        return String::new();
    }
    if theme.display_width(text) <= max_width {
        return text.to_owned();
    }

    let ellipsis = theme.glyphs().ellipsis;
    let ell_w = theme.display_width(ellipsis);
    if ell_w >= max_width {
        return fit_grapheme_prefix(ellipsis, max_width, theme);
    }

    let budget = max_width - ell_w;
    let mut chosen: Vec<&str> = Vec::new();
    let mut used = 0usize;
    for g in text.graphemes(true) {
        let gw = theme.display_width(g);
        if used + gw > budget {
            break;
        }
        chosen.push(g);
        used += gw;
    }

    let mut out = String::new();
    for g in &chosen {
        out.push_str(g);
    }
    out.push_str(ellipsis);

    while theme.display_width(&out) > max_width {
        if chosen.pop().is_none() {
            return fit_grapheme_prefix(ellipsis, max_width, theme);
        }
        out.clear();
        for g in &chosen {
            out.push_str(g);
        }
        out.push_str(ellipsis);
    }
    out
}

fn fit_grapheme_prefix(text: &str, max_width: usize, theme: &Theme) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for g in text.graphemes(true) {
        let gw = theme.display_width(g);
        if used + gw > max_width {
            break;
        }
        out.push_str(g);
        used += gw;
    }
    out
}

/// Wraps `text` at the last fitting ASCII space, falling back to extended grapheme boundaries for
/// overlong tokens, using `first_width` for line 0 and `cont_width` for continuation lines.
pub fn wrap_text_to_width(
    text: &str,
    first_width: usize,
    cont_width: usize,
    theme: &Theme,
) -> Vec<String> {
    if first_width == 0 || cont_width == 0 {
        return Vec::new();
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return vec![String::new()];
    }

    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_w = 0usize;

    let line_limit = |line_count: usize| -> usize {
        if line_count == 0 {
            first_width
        } else {
            cont_width
        }
    };

    for word in trimmed.split_whitespace() {
        let word_w = theme.display_width(word);
        let limit = line_limit(lines.len());

        if current.is_empty() {
            if word_w <= limit {
                current.push_str(word);
                current_w = word_w;
            } else {
                // Split overlong word at grapheme boundaries.
                push_split_word(
                    word,
                    &mut lines,
                    &mut current,
                    &mut current_w,
                    first_width,
                    cont_width,
                    theme,
                );
            }
        } else if current_w + 1 + word_w <= limit {
            current.push(' ');
            current.push_str(word);
            current_w += 1 + word_w;
        } else {
            lines.push(std::mem::take(&mut current));
            current_w = 0;
            let next_limit = line_limit(lines.len());
            if word_w <= next_limit {
                current.push_str(word);
                current_w = word_w;
            } else {
                push_split_word(
                    word,
                    &mut lines,
                    &mut current,
                    &mut current_w,
                    first_width,
                    cont_width,
                    theme,
                );
            }
        }
    }

    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

fn push_split_word(
    word: &str,
    lines: &mut Vec<String>,
    current: &mut String,
    current_w: &mut usize,
    first_width: usize,
    cont_width: usize,
    theme: &Theme,
) {
    for g in word.graphemes(true) {
        let gw = theme.display_width(g);
        let limit = if lines.is_empty() {
            first_width
        } else {
            cont_width
        };
        if *current_w + gw > limit && !current.is_empty() {
            lines.push(std::mem::take(current));
            *current_w = 0;
        }
        let active_limit = if lines.is_empty() {
            first_width
        } else {
            cont_width
        };
        if gw <= active_limit {
            current.push_str(g);
            *current_w += gw;
        }
    }
}

pub(crate) fn draw_box(buf: &mut Buffer, rect: Rect, style: Style, g: &ChromeGlyphs) {
    if rect.width < 2 || rect.height < 2 {
        return;
    }
    let right = rect.right().saturating_sub(1);
    let bottom = rect.bottom().saturating_sub(1);
    set_cell(buf, rect.x, rect.y, g.top_left, style);
    set_cell(buf, right, rect.y, g.top_right, style);
    set_cell(buf, rect.x, bottom, g.bottom_left, style);
    set_cell(buf, right, bottom, g.bottom_right, style);
    for col in (rect.x + 1)..right {
        set_cell(buf, col, rect.y, g.h_rule, style);
        set_cell(buf, col, bottom, g.h_rule, style);
    }
    for row in (rect.y + 1)..bottom {
        set_cell(buf, rect.x, row, g.v_rule, style);
        set_cell(buf, right, row, g.v_rule, style);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_horizontal_border(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    width: u16,
    left: &str,
    fill: &str,
    right: &str,
    style: Style,
    theme: &Theme,
) {
    if width == 0 || y >= buf.area.bottom() {
        return;
    }
    let max_x = x.saturating_add(width).min(buf.area.right());
    put_str_clipped(buf, x, y, max_x, left, style, theme);
    for col in (x + 1)..max_x.saturating_sub(1) {
        put_str_clipped(buf, col, y, max_x, fill, style, theme);
    }
    if width >= 2 {
        put_str_clipped(buf, max_x.saturating_sub(1), y, max_x, right, style, theme);
    }
}

fn set_cell(buf: &mut Buffer, x: u16, y: u16, symbol: &str, style: Style) {
    if x >= buf.area.right() || y >= buf.area.bottom() {
        return;
    }
    if let Some(cell) = buf.cell_mut((x, y)) {
        cell.reset();
        cell.set_symbol(symbol).set_style(style);
    }
}

/// Clips `text` grapheme-by-grapheme to at most `max_width` display columns, matching
/// [`put_str_clipped`] cell-for-cell.
fn clip_str_to_width(text: &str, max_width: usize, theme: &Theme) -> (String, u16) {
    if max_width == 0 {
        return (String::new(), 0);
    }
    let mut out = String::new();
    let mut used = 0usize;
    for grapheme in text.graphemes(true) {
        let gw = theme.display_width(grapheme);
        if gw == 0 {
            continue;
        }
        if used + gw > max_width {
            break;
        }
        out.push_str(grapheme);
        used += gw;
    }
    (out, u16::try_from(used).unwrap_or(u16::MAX))
}

/// Writes `text` grapheme-by-grapheme into `buf` starting at `(x, y)` without crossing `max_x` or
/// buffer bounds, preserving wide-character continuation cells cleanly.
pub(crate) fn put_str_clipped(
    buf: &mut Buffer,
    mut x: u16,
    y: u16,
    max_x: u16,
    text: &str,
    style: Style,
    theme: &Theme,
) -> u16 {
    let limit = max_x.min(buf.area.right());
    if y >= buf.area.bottom() || x >= limit {
        return x;
    }
    let style = theme.sanitize_style(style);
    for grapheme in text.graphemes(true) {
        let gw = u16::try_from(theme.display_width(grapheme)).unwrap_or(0);
        if gw == 0 {
            continue;
        }
        if x.saturating_add(gw) > limit {
            break;
        }
        if let Some(cell) = buf.cell_mut((x, y)) {
            cell.reset();
            cell.set_symbol(grapheme).set_style(style);
        }
        // Mark trailing continuation cells of wide characters (2-cell emojis / CJK) as skipped
        // while keeping the owning style consistent across the full cell width.
        for offset in 1..gw {
            if let Some(cont) = buf.cell_mut((x + offset, y)) {
                cont.reset();
                cont.set_style(style);
                cont.set_diff_option(CellDiffOption::Skip);
            }
        }
        x = x.saturating_add(gw);
    }
    x
}

#[cfg(test)]
mod tests {
    use riposte_app::demo::DemoBackend;
    use riposte_app::host::{ColorDepth, HostCapabilities, RgbColor, TerminalAppearance};

    use super::*;
    use crate::theme::ThemeInput;

    fn test_theme(ambiguous_wide: bool, emoji: bool) -> Theme {
        Theme::resolve(&ThemeInput {
            capabilities: HostCapabilities {
                appearance: TerminalAppearance::Dark {
                    background: RgbColor::new(0x1E, 0x1E, 0x2E),
                },
                color_depth: ColorDepth::TrueColor,
                ..HostCapabilities::default()
            },
            bold_brightens_ansi: Some(false),
            ansi16_palette: None,
            ambiguous_wide,
            emoji,
        })
    }

    #[test]
    fn exact_breakpoint_geometry_matches_design_spec() {
        // Wide 120x36: list 64x32, divider x=65, details 53x32.
        let wide = compute_board_layout(Rect::new(0, 0, 120, 36), 0, false, PhoneSurface::List);
        assert_eq!(wide.breakpoint, LayoutBreakpoint::Wide);
        assert_eq!(wide.header, Rect::new(0, 0, 120, 2));
        assert_eq!(wide.list, Rect::new(1, 2, 64, 32));
        assert_eq!(wide.divider, Rect::new(65, 2, 1, 32));
        assert_eq!(wide.details, Rect::new(66, 2, 53, 32));
        assert_eq!(wide.footer, Rect::new(0, 34, 120, 2));

        // Medium 80x28: list y=2..14 (height 12), divider y=14, details y=15..26 (height 11), 78 inner cells.
        let med = compute_board_layout(Rect::new(0, 0, 80, 28), 0, false, PhoneSurface::List);
        assert_eq!(med.breakpoint, LayoutBreakpoint::Medium);
        assert_eq!(med.list, Rect::new(1, 2, 78, 12));
        assert_eq!(med.divider, Rect::new(0, 14, 80, 1));
        assert_eq!(med.details, Rect::new(1, 15, 78, 11));
        assert_eq!(med.footer, Rect::new(0, 26, 80, 2));

        // Phone list 42x24: header 3, list 18, footer 3.
        let phone_list =
            compute_board_layout(Rect::new(0, 0, 42, 24), 0, false, PhoneSurface::List);
        assert_eq!(phone_list.breakpoint, LayoutBreakpoint::Narrow);
        assert_eq!(phone_list.header, Rect::new(0, 0, 42, 3));
        assert_eq!(phone_list.list, Rect::new(0, 3, 42, 18));
        assert_eq!(phone_list.footer, Rect::new(0, 21, 42, 3));

        // Phone details 42x24: header 3, details 21.
        let phone_details =
            compute_board_layout(Rect::new(0, 0, 42, 24), 0, false, PhoneSurface::Details);
        assert_eq!(phone_details.breakpoint, LayoutBreakpoint::Narrow);
        assert_eq!(phone_details.details, Rect::new(0, 3, 42, 21));

        // Boundary sizes.
        assert_eq!(
            compute_board_layout(Rect::new(0, 0, 37, 16), 0, false, PhoneSurface::List).breakpoint,
            LayoutBreakpoint::TooSmall
        );
        assert_eq!(
            compute_board_layout(Rect::new(0, 0, 38, 15), 0, false, PhoneSurface::List).breakpoint,
            LayoutBreakpoint::TooSmall
        );
        assert_eq!(
            compute_board_layout(Rect::new(0, 0, 38, 16), 0, false, PhoneSurface::List).breakpoint,
            LayoutBreakpoint::Narrow
        );
        assert_eq!(
            compute_board_layout(Rect::new(0, 0, 69, 24), 0, false, PhoneSurface::List).breakpoint,
            LayoutBreakpoint::Narrow
        );
        assert_eq!(
            compute_board_layout(Rect::new(0, 0, 70, 16), 0, false, PhoneSurface::List).breakpoint,
            LayoutBreakpoint::Medium
        );
        assert_eq!(
            compute_board_layout(Rect::new(0, 0, 109, 28), 0, false, PhoneSurface::List).breakpoint,
            LayoutBreakpoint::Medium
        );
        assert_eq!(
            compute_board_layout(Rect::new(0, 0, 110, 16), 0, false, PhoneSurface::List).breakpoint,
            LayoutBreakpoint::Wide
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn row_shedding_tiers_and_unicode_grapheme_truncation_never_overflow() {
        let demo = DemoBackend::new();
        let snap = demo.current_snapshot();
        let theme = test_theme(false, true);

        // Pick Mina's API-408 item (has 1 open point, author Mina, repo api#121).
        let item = snap
            .board
            .items
            .iter()
            .find(|i| i.key.slug() == "acme/api#121")
            .expect("demo api#121");

        // C = 64 (>= 54): line 1 carries labeled points + author + repo#num + age; NO bars or bare fractions;
        // line 2 owns full width with lead sentence + overview facts (omitting ReviewPoints already on line 1).
        let wide_lines = layout_open_pr_lines(item, 64, false, &theme);
        let r1_wide: String = wide_lines[0]
            .right
            .iter()
            .map(|r| r.text.as_str())
            .collect();
        let l2_wide: String = wide_lines[1..]
            .iter()
            .flat_map(|l| l.left.iter())
            .map(|r| r.text.as_str())
            .collect();
        assert!(!r1_wide.contains('\u{2588}'), "no progress bar: {r1_wide}");
        assert!(!r1_wide.contains("1/2"), "no bare fraction: {r1_wide}");
        assert_eq!(r1_wide, "1 open point  Mina  api#121  45m");
        assert!(wide_lines[1].right.is_empty(), "line 2 owns full width");
        assert!(
            l2_wide.contains("Antigravity asks") && l2_wide.contains("Checks pass"),
            "{l2_wide}"
        );
        assert!(
            !l2_wide.contains("1 open point"),
            "points shown on line 1 must not duplicate on line 2: {l2_wide}"
        );

        // C = 50 (48..=53): line 1 drops points (moves them to line 2), keeps author + repo#num + age.
        let med_lines = layout_open_pr_lines(item, 50, false, &theme);
        let r1_med: String = med_lines[0].right.iter().map(|r| r.text.as_str()).collect();
        let l2_med: String = med_lines[1..]
            .iter()
            .flat_map(|l| l.left.iter())
            .map(|r| r.text.as_str())
            .collect();
        assert_eq!(r1_med, "Mina  api#121  45m");
        assert!(
            l2_med.contains("1 open point"),
            "displaced points must move to line 2: {l2_med}"
        );

        // C = 44 (41..=47): drops author, keeps repo#num + age.
        let narrow_med = layout_open_pr_lines(item, 44, false, &theme);
        let r1_nm: String = narrow_med[0]
            .right
            .iter()
            .map(|r| r.text.as_str())
            .collect();
        assert!(!r1_nm.contains("Mina"), "41-47 drops author: {r1_nm}");
        assert_eq!(r1_nm, "api#121  45m");

        // C = 36 (<= 40): drops repo, keeps #121 + age only, points live on line 2.
        let narrow = layout_open_pr_lines(item, 36, false, &theme);
        let r1_n: String = narrow[0].right.iter().map(|r| r.text.as_str()).collect();
        let l2_n: String = narrow[1..]
            .iter()
            .flat_map(|l| l.left.iter())
            .map(|r| r.text.as_str())
            .collect();
        assert_eq!(r1_n, "#121  45m");
        assert!(l2_n.contains("1 open point"), "{l2_n}");

        // Width sweep 38..=120 + 256 across both width modes: never overflows, never leaves edge separators,
        // never contains bar cells.
        for ambiguous in [false, true] {
            let t = test_theme(ambiguous, true);
            for w in (38usize..=120).chain(std::iter::once(256)) {
                let inner_w = w.saturating_sub(2);
                let content_w = inner_w.saturating_sub(4);
                for board_item in &snap.board.items {
                    let lines = if board_item.group == AttentionGroup::DoneToday {
                        layout_done_pr_lines_styled(
                            board_item,
                            inner_w,
                            false,
                            false,
                            None,
                            &TimeZone::UTC,
                            &t,
                        )
                    } else {
                        layout_open_pr_lines(board_item, inner_w, false, &t)
                    };
                    for line in lines {
                        let left_text: String = line.left.iter().map(|r| r.text.as_str()).collect();
                        let right_text: String =
                            line.right.iter().map(|r| r.text.as_str()).collect();
                        assert!(
                            !left_text.contains('\u{2588}') && !right_text.contains('\u{2588}')
                        );
                        assert!(
                            !left_text.starts_with(" \u{00B7}")
                                && !left_text.ends_with("\u{00B7} ")
                        );
                        assert!(!left_text.starts_with(" . ") && !left_text.ends_with(" . "));
                        let lw = runs_width(&line.left, &t);
                        let rw = runs_width(&line.right, &t);
                        if rw > 0 {
                            assert!(
                                lw + MIN_ROW_META_GAP + rw <= content_w,
                                "row overflow at w={w} ambiguous={ambiguous}: {left_text:?} | {right_text:?}"
                            );
                        } else {
                            assert!(
                                lw <= content_w,
                                "line overflow at w={w} ambiguous={ambiguous}: {left_text:?}"
                            );
                        }
                    }
                }
            }
        }

        // Named History request and dismissal formatting (preferred vs compact).
        let req_user = PrEvent {
            id: "h1".to_owned(),
            at: Timestamp::UNIX_EPOCH,
            kind: PrEventKind::ReviewRequested {
                target: ReviewTarget::User {
                    login: "aiko".to_owned(),
                },
            },
        };
        assert_eq!(
            format_history_event_parts(&req_user, Some("jonas")).1,
            "Asked Aiko to review"
        );
        let req_viewer = PrEvent {
            id: "h2".to_owned(),
            at: Timestamp::UNIX_EPOCH,
            kind: PrEventKind::ReviewRequested {
                target: ReviewTarget::User {
                    login: "jonas".to_owned(),
                },
            },
        };
        assert_eq!(
            format_history_event_parts(&req_viewer, Some("jonas")).1,
            "Asked you to review"
        );
        let req_team = PrEvent {
            id: "h3".to_owned(),
            at: Timestamp::UNIX_EPOCH,
            kind: PrEventKind::ReviewRequested {
                target: ReviewTarget::Team {
                    team_slug: "WEB".to_owned(),
                },
            },
        };
        assert_eq!(
            format_history_event_parts(&req_team, Some("jonas")).1,
            "Asked team WEB to review"
        );
        let dismissed = PrEvent {
            id: "h4".to_owned(),
            at: Timestamp::UNIX_EPOCH,
            kind: PrEventKind::ReviewDismissed {
                reviewer: Some("Mina".to_owned()),
                dismissed_by: Some("Jonas".to_owned()),
                previous_verdict: Some(ReviewVerdict::Approved),
            },
        };
        assert_eq!(
            format_history_event_parts_sized(&dismissed, Some("aiko"), false).1,
            "Mina's review dismissed by Jonas"
        );
        assert_eq!(
            format_history_event_parts_sized(&dismissed, Some("aiko"), true).1,
            "Mina's review dismissed"
        );
        assert_eq!(
            format_history_event_parts_sized(&dismissed, Some("mina"), false).1,
            "Your review dismissed by Jonas"
        );

        // Grapheme truncation preserves combining marks and CJK double-width glyphs.
        let accented = "Cafe\u{0301} 日本語 タイトル";
        for max_w in 0..=20 {
            let truncated = truncate_to_width(accented, max_w, &theme);
            assert!(
                theme.display_width(&truncated) <= max_w,
                "truncated {truncated:?} exceeded width {max_w}"
            );
        }
    }

    #[test]
    fn hit_map_uses_half_open_bounds_and_blocks_board_behind_overlays() {
        let mut map = HitMap::default();
        let clip = Rect::new(0, 0, 80, 28);
        map.push_clipped(
            HitLayer::Board,
            Rect::new(5, 5, 10, 2),
            clip,
            HitTarget::TeamTab { index: 0 },
        );
        map.push_clipped(
            HitLayer::Notice,
            Rect::new(0, 0, 80, 1),
            clip,
            HitTarget::Notice {
                index: 0,
                exposure_id: Some(1),
            },
        );

        // Notice band and Board coexist cleanly without blocking each other.
        assert_eq!(
            map.hit_test(5, 0).map(|h| &h.target),
            Some(&HitTarget::Notice {
                index: 0,
                exposure_id: Some(1)
            })
        );
        assert_eq!(
            map.hit_test(5, 5).map(|h| &h.target),
            Some(&HitTarget::TeamTab { index: 0 })
        );
        // Half-open right edge (15, 5) misses.
        assert!(map.hit_test(15, 5).is_none());

        // Adding an Overlay blocks Board underneath while keeping pinned Notice active.
        map.push_clipped(
            HitLayer::Overlay,
            Rect::new(20, 10, 10, 5),
            clip,
            HitTarget::PhoneBack,
        );
        assert!(map.hit_test(5, 5).is_none());
        assert_eq!(
            map.hit_test(20, 10).map(|h| &h.target),
            Some(&HitTarget::PhoneBack)
        );
        assert_eq!(
            map.hit_test(5, 0).map(|h| &h.target),
            Some(&HitTarget::Notice {
                index: 0,
                exposure_id: Some(1)
            })
        );
    }

    fn buffer_row_string(buf: &Buffer, y: u16) -> String {
        let mut s = String::new();
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            if cell.diff_option != CellDiffOption::Skip {
                s.push_str(cell.symbol());
            }
        }
        s
    }

    fn buffer_rect_text(buf: &Buffer, rect: Rect) -> String {
        let mut out = String::new();
        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.right() {
                let cell = &buf[(x, y)];
                if cell.diff_option != CellDiffOption::Skip {
                    out.push_str(cell.symbol());
                }
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn ambiguous_wide_preserves_user_punctuation_verbatim_while_using_ascii_chrome() {
        let mut snap = (*DemoBackend::new().current_snapshot()).clone();
        let target_key = PrKey::parse("acme/web-app#95").expect("valid key");
        let punctuation_title = "Fix \u{2014} width \u{00B7} test\u{2026}";
        if let Some(item) = snap.board.items.iter_mut().find(|i| i.key == target_key) {
            item.title = punctuation_title.to_owned();
        }

        let theme = test_theme(true, false);
        assert!(theme.ambiguous_wide());
        let backend = ratatui::backend::TestBackend::new(120, 36);
        let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
        let mut hit_map = HitMap::default();
        let mut buf = Buffer::empty(Rect::new(0, 0, 120, 36));
        let mut layout = BoardLayout {
            breakpoint: LayoutBreakpoint::Wide,
            notices: Rect::default(),
            header: Rect::default(),
            list: Rect::default(),
            divider: Rect::default(),
            details: Rect::default(),
            footer: Rect::default(),
            frame: Rect::default(),
            scroll: ScrollBounds::default(),
        };

        terminal
            .draw(|frame| {
                let ctx = ViewContext {
                    active_team_index: 0,
                    selected_pr: Some(&target_key),
                    focused_pane: FocusedPane::List,
                    phone_surface: PhoneSurface::List,
                    list_scroll: 0,
                    details_scroll: 0,
                    done_today_expanded: false,
                    theme: &theme,
                    time_zone: &TimeZone::UTC,
                };
                layout = render_dashboard(frame, &snap, &ctx, &mut hit_map);
                buf = frame.buffer_mut().clone();
            })
            .expect("draw succeeds");

        let list_text = buffer_rect_text(&buf, layout.list);
        let details_text = buffer_rect_text(&buf, layout.details);
        let top_border = buffer_row_string(&buf, 0);

        // User title punctuation (`—`, `·`, `…`) is preserved verbatim in both List and Details!
        assert!(
            list_text.contains(punctuation_title),
            "list must preserve user title punctuation verbatim:\n{list_text}"
        );
        assert!(
            details_text.contains(punctuation_title),
            "details must preserve user title punctuation verbatim:\n{details_text}"
        );

        // UI chrome uses strict ASCII substitutions (`+`, `-`, `>`, `.`, `+` checks).
        assert!(
            top_border.starts_with("+-"),
            "ASCII top border: {top_border}"
        );
        assert!(
            list_text.contains("> Fix \u{2014} width \u{00B7} test\u{2026}"),
            "ASCII cursor '>' beside verbatim title:\n{list_text}"
        );
        assert!(
            list_text.contains("Overdue . 9h"),
            "UI chrome overdue separator uses ASCII '.':\n{list_text}"
        );
        assert!(
            details_text.contains("+ Required checks passing"),
            "UI readiness check mark uses ASCII '+':\n{details_text}"
        );
        assert!(
            details_text.contains("Claude . author . hold"),
            "UI provider separator uses ASCII '.':\n{details_text}"
        );

        // Verify CJK 2-cell measurement placed a Skip continuation cell right after `—`, `·`, `…`.
        let mut found_wide_punct = 0usize;
        for y in layout.list.y..layout.list.bottom() {
            for x in layout.list.x..layout.list.right().saturating_sub(1) {
                let sym = buf[(x, y)].symbol();
                if matches!(sym, "\u{2014}" | "\u{00B7}" | "\u{2026}") {
                    assert_eq!(
                        buf[(x + 1, y)].diff_option,
                        CellDiffOption::Skip,
                        "ambiguous-wide char {sym:?} at ({x},{y}) must occupy 2 cells under width_cjk"
                    );
                    found_wide_punct += 1;
                }
            }
        }
        assert!(
            found_wide_punct >= 3,
            "expected all 3 wide punctuation chars in title to occupy 2 cells, found {found_wide_punct}"
        );
    }

    #[test]
    fn phone_details_preserves_four_button_stop_separation_when_attach_unavailable() {
        let mut snap = (*DemoBackend::new().current_snapshot()).clone();
        let target_key = PrKey::parse("acme/web-app#95").expect("valid key");
        let detail = snap
            .pr_details
            .get_mut(&target_key)
            .expect("demo detail for web-app#95");
        let sess = detail.session.as_mut().expect("demo session");
        sess.can_attach = false;
        sess.can_stop = true;

        let theme = test_theme(false, true);
        let backend = ratatui::backend::TestBackend::new(42, 24);
        let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
        let mut hit_map = HitMap::default();
        let mut buf = Buffer::empty(Rect::new(0, 0, 42, 24));

        terminal
            .draw(|frame| {
                let ctx = ViewContext {
                    active_team_index: 0,
                    selected_pr: Some(&target_key),
                    focused_pane: FocusedPane::Details,
                    phone_surface: PhoneSurface::Details,
                    list_scroll: 0,
                    details_scroll: 0,
                    done_today_expanded: false,
                    theme: &theme,
                    time_zone: &TimeZone::UTC,
                };
                render_dashboard(frame, &snap, &ctx, &mut hit_map);
                buf = frame.buffer_mut().clone();
            })
            .expect("draw succeeds");

        let go_hit = hit_map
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
            .expect("Go ahead button present");
        let stop_hit = hit_map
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
            .expect("Stop session button present");

        // Exact 4-button separation (4 * 3 rows = 12 rows: y=9 -> y=21).
        assert_eq!(go_hit.rect.y, 9);
        assert_eq!(stop_hit.rect.y, 21);
        assert_eq!(stop_hit.rect.y - go_hit.rect.y, 12);

        // Open agent must NOT be clickable in HitMap, while the unavailable slot occupies rows 15..18.
        assert!(
            !hit_map.entries().iter().any(|h| matches!(
                h.target,
                HitTarget::DetailsAction {
                    action: DetailsActionKind::OpenAgent { .. },
                    ..
                }
            )),
            "Open agent must not have an interactive HitTarget when can_attach == false"
        );
        assert!(
            hit_map.hit_test(20, 16).is_none(),
            "disabled Open agent slot must not accept pointer hits"
        );
        let slot_row = buffer_row_string(&buf, 16);
        assert!(
            slot_row.contains("Open agent (unavailable)"),
            "expected disabled Open agent slot on row 16, got: {slot_row:?}"
        );
    }

    #[test]
    fn desktop_scrolling_keeps_final_one_line_done_today_row_visible_at_80x28_and_120x20() {
        let snap = (*DemoBackend::new().current_snapshot()).clone();
        let theme = test_theme(false, true);

        for (w, h, expanded) in [
            (80u16, 28u16, false),
            (80, 28, true),
            (120, 20, false),
            (120, 20, true),
        ] {
            let (visible, _) = visible_board_items(&snap, 0, expanded);
            assert!(
                visible.len() >= 12,
                "demo must have enough open + Done today rows to force scrolling"
            );
            assert_eq!(
                visible.last().map(|it| it.group),
                Some(AttentionGroup::DoneToday),
                "last visible item must be a 1-line Done today row"
            );

            let mut list_scroll = 0usize;
            for item in &visible {
                let backend = ratatui::backend::TestBackend::new(w, h);
                let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
                let mut hit_map = HitMap::default();
                let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
                let mut layout =
                    compute_board_layout(Rect::new(0, 0, w, h), 0, false, PhoneSurface::List);

                terminal
                    .draw(|frame| {
                        let ctx = ViewContext {
                            active_team_index: 0,
                            selected_pr: Some(&item.key),
                            focused_pane: FocusedPane::List,
                            phone_surface: PhoneSurface::List,
                            list_scroll,
                            details_scroll: 0,
                            done_today_expanded: expanded,
                            theme: &theme,
                            time_zone: &TimeZone::UTC,
                        };
                        layout = render_dashboard(frame, &snap, &ctx, &mut hit_map);
                        buf = frame.buffer_mut().clone();
                    })
                    .expect("draw succeeds");
                list_scroll = layout.scroll.list_scroll;

                let list_text = buffer_rect_text(&buf, layout.list);
                let title_prefix: String = item.title.chars().take(12).collect();
                assert!(
                    list_text.contains('\u{25B8}') && list_text.contains(&title_prefix),
                    "desktop {w}x{h} (expanded={expanded}) lost selected item {} ({title_prefix:?}):\n{list_text}",
                    item.key.slug()
                );
                assert!(
                    hit_map.entries().iter().any(|hit| hit.target
                        == HitTarget::PrRow {
                            pr_key: item.key.clone()
                        }),
                    "desktop {w}x{h} missing HitRect for selected {}",
                    item.key.slug()
                );
            }
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn details_renders_pending_reviews_named_history_and_stopped_unconfirmed_recovery() {
        let demo = DemoBackend::new();
        let snap = demo.current_snapshot();
        let kit72 = PrKey::parse("acme/design-kit#72").expect("key");
        let theme = test_theme(false, true);

        // 1. Wide (120x36) shows Pending reviews before mergeability and named History events.
        let mut wide_buf = Buffer::empty(Rect::new(0, 0, 120, 36));
        let mut wide_layout =
            compute_board_layout(Rect::new(0, 0, 120, 36), 0, false, PhoneSurface::List);
        let mut wide_hits = HitMap::default();
        let mut term_wide =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 36)).expect("term");
        term_wide
            .draw(|frame| {
                let ctx = ViewContext {
                    active_team_index: 0,
                    selected_pr: Some(&kit72),
                    focused_pane: FocusedPane::Details,
                    phone_surface: PhoneSurface::List,
                    list_scroll: 0,
                    details_scroll: 0,
                    done_today_expanded: false,
                    theme: &theme,
                    time_zone: &TimeZone::UTC,
                };
                wide_layout = render_dashboard(frame, &snap, &ctx, &mut wide_hits);
                wide_buf = frame.buffer_mut().clone();
            })
            .expect("draw wide");
        let wide_details = buffer_rect_text(&wide_buf, wide_layout.details);
        let pos_pending = wide_details
            .find("Pending reviews (2)  Aiko, team WEB")
            .expect("pending reviews present in wide Details");
        let pos_merge = wide_details
            .find("No merge conflicts")
            .expect("mergeability present in wide Details");
        assert!(
            pos_pending < pos_merge,
            "Pending reviews must appear before mergeability in Wide Details:\n{wide_details}"
        );
        assert!(
            wide_details.contains("Asked Aiko to review")
                && wide_details.contains("Asked team WEB to review")
                && wide_details.contains("Mina's review dismissed by you"),
            "Wide Details missing named History events:\n{wide_details}"
        );

        // 2. Medium (80x28) places Pending reviews on its own full-width line and preserves named History.
        let mut med_buf = Buffer::empty(Rect::new(0, 0, 80, 28));
        let mut med_layout =
            compute_board_layout(Rect::new(0, 0, 80, 28), 0, false, PhoneSurface::List);
        let mut med_hits = HitMap::default();
        let mut term_med =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 28)).expect("term");
        term_med
            .draw(|frame| {
                let ctx = ViewContext {
                    active_team_index: 0,
                    selected_pr: Some(&kit72),
                    focused_pane: FocusedPane::Details,
                    phone_surface: PhoneSurface::List,
                    list_scroll: 0,
                    details_scroll: 0,
                    done_today_expanded: false,
                    theme: &theme,
                    time_zone: &TimeZone::UTC,
                };
                med_layout = render_dashboard(frame, &snap, &ctx, &mut med_hits);
                med_buf = frame.buffer_mut().clone();
            })
            .expect("draw med");
        let med_details = buffer_rect_text(&med_buf, med_layout.details);
        assert!(
            med_details.contains("Pending reviews (2)  Aiko, team WEB"),
            "Medium Details missing full-width pending reviews:\n{med_details}"
        );
        assert!(
            med_details.contains("Asked Aiko to review")
                && med_details.contains("Asked team WEB to review"),
            "Medium Details missing named History:\n{med_details}"
        );

        // 3. Phone (38x16) wraps Pending reviews cleanly with 2-cell hanging indent without truncating names.
        let mut phone_buf = Buffer::empty(Rect::new(0, 0, 38, 16));
        let mut phone_layout =
            compute_board_layout(Rect::new(0, 0, 38, 16), 0, false, PhoneSurface::Details);
        let mut phone_hits = HitMap::default();
        let mut term_phone =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(38, 16)).expect("term");
        term_phone
            .draw(|frame| {
                let ctx = ViewContext {
                    active_team_index: 0,
                    selected_pr: Some(&kit72),
                    focused_pane: FocusedPane::Details,
                    phone_surface: PhoneSurface::Details,
                    list_scroll: 0,
                    details_scroll: 0,
                    done_today_expanded: false,
                    theme: &theme,
                    time_zone: &TimeZone::UTC,
                };
                phone_layout = render_dashboard(frame, &snap, &ctx, &mut phone_hits);
                phone_buf = frame.buffer_mut().clone();
            })
            .expect("draw phone");
        let phone_details = buffer_rect_text(&phone_buf, phone_layout.details);
        assert!(
            phone_details.contains("Pending reviews (2)")
                && phone_details.contains("Aiko,")
                && phone_details.contains("team WEB"),
            "Phone 38x16 Details must preserve full pending reviewer names:\n{phone_details}"
        );

        // 4. Stopped recovery (non-attachable) and Unconfirmed session notices render exact copy.
        let item_kit72 = snap
            .board
            .items
            .iter()
            .find(|i| i.key == kit72)
            .expect("item");
        let base_sess = snap
            .pr_details
            .get(&PrKey::parse("acme/web-app#95").expect("k"))
            .and_then(|d| d.session.clone())
            .expect("demo session");

        let mut stopped_sess = base_sess.clone();
        stopped_sess.can_attach = false;
        stopped_sess.signal = SessionSignal::Stopped {
            provider: AgentProvider::Claude,
            since: snap.captured_at,
        };
        assert_eq!(
            session_recovery_notice(item_kit72, Some(&stopped_sess), snap.captured_at),
            Some((
                "Claude stopped. Start Defend again to continue.".to_owned(),
                ThemeRole::Bad
            ))
        );

        let mut unconf_sess = base_sess;
        unconf_sess.signal = SessionSignal::Unconfirmed {
            provider: AgentProvider::Claude,
            since: Timestamp::from_second(snap.captured_at.as_second() - 18 * 60).expect("ts"),
        };
        assert_eq!(
            session_recovery_notice(item_kit72, Some(&unconf_sess), snap.captured_at),
            Some((
                "Claude activity unknown. Last update 18m ago.".to_owned(),
                ThemeRole::Quiet
            ))
        );
    }
}

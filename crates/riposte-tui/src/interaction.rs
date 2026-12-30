//! Interactive dashboard state machine, modal stack, and no-accidents guards.
//!
//! Covers grapheme-safe text editing, whitespace-tokenized grapheme-subsequence Find filtering,
//! press-release pointer capture with 500 ms layout-shift and cross-layer double-tap guards,
//! 1,000 ms motion highlights, 3,000 ms feedback banner, and in-flight submission deduplication
//! with 2 s Quit flush.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use ratatui::layout::Rect;
use riposte_core::agent::{
    AgentProvider, HoldReadinessEvidence, HoldRecord, HoldVerification, MergeMethod,
    QuestionRecord, Role, TerminalPrompt,
};
use riposte_core::board::{AttentionGroup, BoardItem};
use riposte_core::clean::{clean_multiline, clean_single_line};
use riposte_core::pull::PrKey;
use tokio::time::Instant;
use unicode_segmentation::UnicodeSegmentation;

use crate::views::{FocusedPane, HitLayer, HitMap, HitRect, HitTarget, PhoneSurface};

/// Layout-shift stability guard window (`500 ms`, `docs/design.md#hit-testing-and-safe-decisions`).
pub const POINTER_STABILITY_GUARD: Duration = Duration::from_millis(500);

/// Cross-layer double-tap guard window (`500 ms`, `docs/design.md#hit-testing-and-safe-decisions`).
pub const DOUBLE_TAP_GUARD: Duration = Duration::from_millis(500);

/// Visible group-transition title highlight duration (`1,000 ms`, `docs/design.md#motion-and-feedback`).
pub const MOTION_HIGHLIGHT_DURATION: Duration = Duration::from_millis(1_000);

/// Transient feedback banner duration (`3,000 ms`, `docs/design.md#motion-and-feedback`).
pub const FEEDBACK_BANNER_DURATION: Duration = Duration::from_millis(3_000);

/// Maximum wait on `Quit` while a decision/answer dispatch is in flight (`2 s`).
pub const QUIT_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

/// Mouse wheel scroll step in lines (`docs/design.md#hit-testing-and-safe-decisions`).
pub const WHEEL_SCROLL_LINES: usize = 3;

/// Preset notes offered in the Not-yet dialog (`docs/design.md#not-yet--64x11`).
pub const NOT_YET_PRESETS: [&str; 3] = ["Wait for me", "After the release", "I want to look first"];

// ---------------------------------------------------------------------------
// Grapheme-safe TextEditorState (Editor & Search input)
// ---------------------------------------------------------------------------

/// Single-line grapheme-safe text editor isolating printable input and bracketed paste strictly as
/// sanitized plain text data.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextEditorState {
    text: String,
}

impl TextEditorState {
    /// Creates an empty editor.
    pub const fn new() -> Self {
        Self {
            text: String::new(),
        }
    }

    /// Creates an editor pre-populated with sanitized text.
    pub fn with_text(initial: &str) -> Self {
        let mut editor = Self::new();
        editor.insert_sanitized(initial);
        editor
    }

    /// Returns the current buffer text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns the cleaned submission text (trimmed single line).
    pub fn cleaned_submission(&self) -> String {
        clean_single_line(&self.text)
    }

    /// Returns `true` when the cleaned text is empty.
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }

    /// Clears all text in the editor.
    pub fn clear(&mut self) {
        self.text.clear();
    }

    /// Inserts a single typed printable character (or ASCII space), stripping control/BiDi/escape
    /// characters. Returns `true` if the buffer changed.
    pub fn push_char(&mut self, ch: char) -> bool {
        if ch == ' ' {
            self.text.push(' ');
            return true;
        }
        let mut buf = [0u8; 4];
        let encoded = ch.encode_utf8(&mut buf);
        self.insert_sanitized(encoded)
    }

    /// Inserts bracketed-paste or external text strictly as sanitized plain text data: strips all
    /// ANSI/CSI/OSC escapes, C0/C1 controls, `BiDi` overrides, and invisible formatters, converting
    /// newlines into ASCII spaces without triggering shortcuts or Enter.
    pub fn insert_sanitized(&mut self, raw: &str) -> bool {
        let cleaned = clean_multiline(raw);
        let before_len = self.text.len();
        for ch in cleaned.chars() {
            if ch == '\n' {
                self.text.push(' ');
            } else {
                self.text.push(ch);
            }
        }
        self.text.len() != before_len
    }

    /// Removes strictly one extended Unicode grapheme cluster from the end of the buffer.
    /// Returns `true` if a grapheme was removed.
    pub fn backspace(&mut self) -> bool {
        let Some((last_idx, _)) = self.text.grapheme_indices(true).next_back() else {
            return false;
        };
        self.text.truncate(last_idx);
        true
    }
}

// ---------------------------------------------------------------------------
// Live Find Filter (ordered grapheme subsequence matching & span extraction)
// ---------------------------------------------------------------------------

/// Active whitespace-tokenized Find filter matching ordered grapheme subsequences across PR fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FindFilter {
    raw_query: String,
    tokens: Vec<String>,
}

impl FindFilter {
    /// Parses `query` by trimming, lowercasing, and splitting on whitespace.
    pub fn parse(query: &str) -> Self {
        let raw_query = clean_single_line(query);
        let tokens = raw_query
            .to_lowercase()
            .split_whitespace()
            .map(ToOwned::to_owned)
            .collect();
        Self { raw_query, tokens }
    }

    /// Returns `true` when no filter tokens are active.
    pub const fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }

    /// Returns the cleaned query string displayed in the Find field / active indicator.
    pub fn query(&self) -> &str {
        &self.raw_query
    }

    /// Returns the lowercase whitespace-split query tokens.
    pub fn tokens(&self) -> &[String] {
        &self.tokens
    }

    /// Returns `true` when EVERY token matches as an ordered grapheme subsequence in at least one
    /// complete cleaned lowercase source field of `item` (title, team, repository name/slug, PR
    /// slug, `#number`, author login, displayed byline, linked/unconfirmed provider, standalone
    /// status, compact primary/secondary clauses, activity labels including `watching`, or
    /// underlying overview facts).
    pub fn matches_item(&self, item: &BoardItem) -> bool {
        if self.tokens.is_empty() {
            return true;
        }
        let title = clean_single_line(&item.title);
        let team = item.team.as_deref().unwrap_or("");
        let repo_name = item.key.repo();
        let repo_slug = item.key.repo_slug();
        let pr_slug = item.key.slug();
        let pr_num = format!("#{}", item.key.number());
        let author = clean_single_line(&item.author);
        let byline = match item.role {
            Role::Author => "by you".to_owned(),
            Role::Lander => "by bot".to_owned(),
            Role::Reviewer if item.is_bot => "by bot".to_owned(),
            Role::Reviewer => format!("by @{author}"),
        };
        let provider = item
            .session_provider
            .map_or("", AgentProvider::display_name);
        let unconfirmed_provider = item
            .unconfirmed_agent
            .map_or("", AgentProvider::display_name);
        let status = clean_single_line(&item.status_sentence);
        let primary_text = clean_single_line(&item.row_status.primary.text);
        let primary_compact = item
            .row_status
            .primary
            .compact_text
            .as_deref()
            .map_or_default(clean_single_line);
        let secondary_text = item
            .row_status
            .secondary
            .as_ref()
            .map_or_default(|c| clean_single_line(&c.text));
        let secondary_compact = item
            .row_status
            .secondary
            .as_ref()
            .and_then(|c| c.compact_text.as_deref())
            .map_or_default(clean_single_line);
        let activity_display = item
            .row_status
            .activity
            .as_ref()
            .map_or_default(riposte_core::board::RowActivity::dashboard_text);
        let overview_texts: Vec<String> = item
            .overview_facts
            .iter()
            .map(|f| clean_single_line(&f.text))
            .collect();

        let mut fields: Vec<&str> = Vec::with_capacity(18 + overview_texts.len());
        fields.extend([
            title.as_str(),
            team,
            repo_name,
            repo_slug.as_str(),
            pr_slug.as_str(),
            pr_num.as_str(),
            author.as_str(),
            byline.as_str(),
            provider,
            unconfirmed_provider,
            status.as_str(),
            primary_text.as_str(),
            primary_compact.as_str(),
            secondary_text.as_str(),
            secondary_compact.as_str(),
            activity_display.as_str(),
            item.group.label(),
        ]);
        for fact in &overview_texts {
            fields.push(fact.as_str());
        }

        self.tokens.iter().all(|token| {
            fields
                .iter()
                .any(|field| is_grapheme_subsequence(field, token))
        })
    }

    /// Computes a per-grapheme highlight mask for `visible_text`, marking the first ordered
    /// grapheme subsequence match for every token that matches `visible_text`.
    pub fn matched_grapheme_mask(&self, visible_text: &str) -> Vec<bool> {
        let graphemes: Vec<&str> = visible_text.graphemes(true).collect();
        let mut mask = vec![false; graphemes.len()];
        if self.tokens.is_empty() || graphemes.is_empty() {
            return mask;
        }
        let lowered: Vec<String> = graphemes.iter().map(|g| g.to_lowercase()).collect();
        for token in &self.tokens {
            if let Some(indices) = first_subsequence_indices(&lowered, token) {
                for idx in indices {
                    if let Some(slot) = mask.get_mut(idx) {
                        *slot = true;
                    }
                }
            }
        }
        mask
    }
}

/// Returns `true` when every grapheme of lowercase `token` appears in order inside `haystack`.
pub fn is_grapheme_subsequence(haystack: &str, lower_token: &str) -> bool {
    if lower_token.is_empty() {
        return true;
    }
    let lowered: Vec<String> = haystack.graphemes(true).map(str::to_lowercase).collect();
    first_subsequence_indices(&lowered, lower_token).is_some()
}

fn first_subsequence_indices(lowered_haystack: &[String], lower_token: &str) -> Option<Vec<usize>> {
    let needle: Vec<&str> = lower_token.graphemes(true).collect();
    if needle.is_empty() {
        return Some(Vec::new());
    }
    let mut matched = Vec::with_capacity(needle.len());
    let mut ni = 0usize;
    for (hi, hg) in lowered_haystack.iter().enumerate() {
        if hg == needle[ni] {
            matched.push(hi);
            ni += 1;
            if ni == needle.len() {
                return Some(matched);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Modal layer stack & modal states
// ---------------------------------------------------------------------------

/// Actions exposed in the keyboard-free Phone Menu sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PhoneMenuAction {
    /// Open live Find sheet.
    Find,
    /// Open Week view.
    Week,
    /// Open dynamic keybinding Help sheet.
    Help,
    /// Trigger immediate board refresh.
    Refresh,
    /// Toggle `Done today` expansion past the 5-item cap.
    ToggleDoneToday,
    /// Open complete Notices sheet.
    Notices,
    /// Quit Riposte (honoring 2 s pending-decision flush).
    Quit,
}

/// Captured caller state restored when a modal layer pops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModalCaller {
    /// Selected PR key at the time this modal was pushed.
    pub selected_pr: Option<PrKey>,
    /// Desktop focused pane at push time.
    pub focused_pane: FocusedPane,
    /// Phone surface at push time.
    pub phone_surface: PhoneSurface,
    /// List scroll anchor at push time.
    pub list_scroll: usize,
    /// Details scroll anchor at push time.
    pub details_scroll: usize,
}

/// Frozen invalidation detail shown inside Go-ahead when evidence or SHA changes while open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrozenHoldInfo {
    /// Plain-English invalidation sentence (`"New commit. Nothing sent."`, etc.).
    pub sentence: String,
    /// Latest full 40-char SHA if a new commit superseded the pinned commit.
    pub latest_sha: Option<String>,
}

/// State of the calling-you-in Question modal (plus terminal prompt / stopped session view).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionModalState {
    /// Target pull request key.
    pub pr_key: PrKey,
    /// Asking coding agent provider.
    pub provider: AgentProvider,
    /// Session identifier owning this question or terminal prompt.
    pub session_id: String,
    /// Frozen snapshot of the displayed question (`None` for permission/sign-in/stopped-only prompts).
    pub question: Option<QuestionRecord>,
    /// Native terminal permission or sign-in prompt blocking this session.
    pub terminal_prompt: Option<TerminalPrompt>,
    /// `true` when opened for a stopped session needing recovery.
    pub session_stopped: bool,
    /// Whether an attachable destination exists (controls whether `Open agent` is offered).
    pub can_attach: bool,
    /// Suggested workflow to restart when a stopped session has no attachable resume handle.
    pub recovery_workflow: Option<riposte_core::agent::WorkflowKind>,
    /// Non-`None` once answered, settled, replaced, or session ended while open (never auto-closes!).
    pub frozen_reason: Option<String>,
    /// Active custom reply editor (`r Write reply`), rendered inline on desktop or as a sheet on phone.
    pub editor: Option<TextEditorState>,
}

impl QuestionModalState {
    /// Returns `true` when this modal only exposes `Open agent` (permission, sign-in, or stopped).
    pub const fn is_terminal_prompt_only(&self) -> bool {
        self.terminal_prompt.is_some() || self.session_stopped
    }

    /// Returns `true` when answer controls are disabled because the question settled or ended.
    pub const fn is_frozen(&self) -> bool {
        self.frozen_reason.is_some()
    }
}

/// Layout wrapping parameters governing scroll-gated modals (`Notices`, `GoAhead`).
///
/// Whenever wrapping changes while scroll-to-acknowledge / scroll-to-confirm progress is still
/// incomplete, progress restarts from the top so reflow can never skip unseen scopes or plan lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModalWrapLayout {
    /// Available wrapped content width in terminal cells.
    pub content_width: u16,
    /// `true` when rendered as a phone sheet (`38..=69`), `false` for desktop (`>= 70`).
    pub is_phone: bool,
    /// Active emoji mode affecting wrapped glyph widths.
    pub emoji: bool,
    /// Ambiguous-wide ASCII chrome and CJK width mode affecting wrapped glyph widths.
    pub ambiguous_wide: bool,
}

/// State of the commit-pinned Go-ahead confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoAheadModalState {
    /// Target pull request key.
    pub pr_key: PrKey,
    /// Holding coding agent provider.
    pub provider: AgentProvider,
    /// Frozen snapshot of the displayed hold record (never retargeted to a new revision/SHA!).
    pub hold: HoldRecord,
    /// Current backend verification state for this exact `(hold_id, revision, session_id, head_sha)`.
    pub verification: HoldVerification,
    /// Frozen invalidation reason if superseded, stale, changed, or ended while open.
    pub frozen: Option<FrozenHoldInfo>,
    /// `true` once the user has seen the end of the verified plan (always required before confirm).
    pub seen_end: bool,
    /// Cancel starts underlined on entry (`docs/design.md#focus-and-input`).
    pub cancel_underlined: bool,
    /// Last rendered wrapping layout (`None` before first render) to prevent reflow scroll skips.
    pub wrap_layout: Option<ModalWrapLayout>,
}

impl GoAheadModalState {
    /// Returns `true` ONLY when this exact viewed hold revision is verified, unfrozen, valid for
    /// go-ahead, and the user has scrolled to the end of the verified plan.
    pub fn can_confirm_now(&self) -> bool {
        self.frozen.is_none()
            && self.verification.can_confirm()
            && self.seen_end
            && self
                .hold
                .validate_for_go(
                    &self.hold.id,
                    self.hold.revision,
                    &self.hold.session_id,
                    &self.hold.head_sha,
                )
                .is_ok()
    }
}

/// State of the commit-pinned direct Merge confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectMergeModalState {
    /// Target pull request key.
    pub pr_key: PrKey,
    /// Exact 40-character commit SHA captured when opening.
    pub head_sha: String,
    /// Target base branch captured when opening.
    pub base_branch: String,
    /// Whether the target branch requires a merge queue.
    pub merge_queue: bool,
    /// Selected merge method (`None` for merge queue or while loading repository merge methods).
    pub method: Option<MergeMethod>,
    /// Allowed merge methods captured from the repository detail snapshot.
    pub allowed_methods: Vec<MergeMethod>,
    /// Frozen invalidation reason if commit, target, or readiness changed while open.
    pub frozen_reason: Option<String>,
    /// Latest commit SHA observed when frozen due to a new commit.
    pub latest_sha: Option<String>,
    /// Sanitized error returned by `gh pr merge` (offers `d Start Defend` fallback).
    pub error_fallback: Option<String>,
    /// `true` once the user has seen the end of the modal (required before confirm).
    pub seen_end: bool,
    /// Cancel starts underlined on entry (`docs/design.md#focus-and-input`).
    pub cancel_underlined: bool,
    /// Last rendered wrapping layout (`None` before first render) to prevent reflow scroll skips.
    pub wrap_layout: Option<ModalWrapLayout>,
}

impl DirectMergeModalState {
    /// Returns `true` ONLY when unfrozen, scrolled to the end, and a valid merge strategy (or
    /// merge queue) is ready to submit.
    pub const fn can_confirm_now(&self) -> bool {
        self.frozen_reason.is_none() && self.seen_end && (self.merge_queue || self.method.is_some())
    }
}

/// State of the Not-yet deferral dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotYetModalState {
    /// Target pull request key.
    pub pr_key: PrKey,
    /// Holding coding agent provider.
    pub provider: AgentProvider,
    /// Exact viewed hold identifier.
    pub hold_id: String,
    /// Exact viewed hold revision.
    pub revision: u64,
    /// Owning session identifier.
    pub session_id: String,
    /// Exact viewed full 40-char commit SHA.
    pub head_sha: String,
    /// Current backend verification state for this exact viewed hold.
    pub verification: HoldVerification,
    /// Snapshot of readiness evidence captured when opening (or verifying) this hold.
    pub readiness_evidence: Option<HoldReadinessEvidence>,
    /// Frozen reason if the hold changed or ended while open (draft preserved, never auto-closed).
    pub frozen_reason: Option<String>,
    /// Active custom note editor (`r Write note`).
    pub editor: Option<TextEditorState>,
}

/// State of the Coding Agent Picker modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerModalState {
    /// Pull request whose next launch provider is being chosen.
    pub pr_key: PrKey,
    /// Optional trigger rectangle used on desktop to anchor below/above trigger when fitting.
    pub anchor_rect: Option<Rect>,
    /// Optional remediation message shown in place after selecting an unavailable provider.
    pub remedy_notice: Option<String>,
}

/// State of the live Find filter modal/sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchModalState {
    /// Active query editor.
    pub editor: TextEditorState,
    /// Prior applied filter query restored on `Esc`.
    pub prior_query: String,
    /// Prior board selection restored on `Esc`.
    pub prior_selected_pr: Option<PrKey>,
    /// Live preview selection navigated with `↑`/`↓` without leaving the query field.
    pub preview_selected_pr: Option<PrKey>,
    /// Requests scrolling the Find viewport to reveal `preview_selected_pr` on the next render
    /// (set on keyboard `↑`/`↓` preview movement; cleared after render or manual paging).
    pub reveal_preview: bool,
}

/// State of the dynamic Keybinding Help modal/sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpModalState {
    /// Origin context label (`"board"` or `"week"`).
    pub origin_label: String,
}

/// State of the Stop session confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopModalState {
    /// Target pull request key.
    pub pr_key: PrKey,
    /// Sanitized pull request title.
    pub title: String,
    /// Active session provider.
    pub provider: AgentProvider,
    /// Exact local session identifier.
    pub session_id: String,
    /// Plain-English description of what the agent will stop doing (e.g. `"checking fixes"`).
    pub activity_phrase: String,
    /// Frozen reason if the session ended while open (`"Session ended. Nothing stopped."`).
    pub frozen_reason: Option<String>,
    /// Cancel starts underlined on entry.
    pub cancel_underlined: bool,
}

/// State of the complete Notices sheet (including multi-scope `finish = "auto"` acknowledgement).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticesModalState {
    /// `exposure_id` currently viewed inside this sheet (a newer ID resets scroll & `seen_auto_end`).
    pub seen_exposure_id: Option<u64>,
    /// `true` once the user has viewed/scrolled past every newly exposed `finish = "auto"` scope.
    pub seen_auto_scopes_end: bool,
    /// Optional full feedback text when opened by tapping the phone feedback banner.
    pub full_feedback_text: Option<String>,
    /// Last rendered wrapping layout (`None` before first render) to prevent reflow scroll skips.
    pub wrap_layout: Option<ModalWrapLayout>,
}

/// Clean Week surface state ready for `#17` drop-in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WeekModalState;

/// Active modal/overlay kind on the layer stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalKind {
    /// Calling-you-in question (and optional inline/sheet custom reply editor).
    Question(QuestionModalState),
    /// Commit-pinned go-ahead confirmation.
    GoAhead(GoAheadModalState),
    /// Commit-pinned direct merge confirmation for an idle ready author pull request.
    DirectMerge(DirectMergeModalState),
    /// Not-yet deferral with presets and optional custom note editor.
    NotYet(NotYetModalState),
    /// Coding agent provider picker.
    Picker(PickerModalState),
    /// Live Find filter panel/sheet.
    Search(SearchModalState),
    /// Dynamic keybinding Help modal/sheet.
    Help(HelpModalState),
    /// Stop session confirmation dialog.
    Stop(StopModalState),
    /// Complete Notices sheet with scroll-to-acknowledge `finish = "auto"` warning.
    Notices(NoticesModalState),
    /// Keyboard-free Phone Menu sheet.
    PhoneMenu,
    /// Week navigation surface (`#17` handoff).
    Week(WeekModalState),
}

impl ModalKind {
    /// Discriminant tag used to detect intentional modal transitions vs same-surface layout shifts.
    pub const fn surface_tag(&self) -> u8 {
        match self {
            Self::Question(q) if q.editor.is_some() => 11,
            Self::Question(_) => 1,
            Self::GoAhead(_) => 2,
            Self::DirectMerge(_) => 14,
            Self::NotYet(n) if n.editor.is_some() => 13,
            Self::NotYet(_) => 3,
            Self::Picker(_) => 4,
            Self::Search(_) => 5,
            Self::Help(_) => 6,
            Self::Stop(_) => 7,
            Self::Notices(_) => 8,
            Self::PhoneMenu => 9,
            Self::Week(_) => 10,
        }
    }
}

/// Single entry on the modal layer stack retaining caller state and scroll bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModalFrame {
    /// Caller state restored when popping this layer.
    pub caller: ModalCaller,
    /// Vertical scroll offset inside this modal/sheet.
    pub scroll: usize,
    /// Maximum valid scroll offset from the latest render pass.
    pub max_scroll: usize,
    /// Suggested page step from the latest render pass.
    pub page_step: usize,
    /// Next aligned page-down offset (phone sheet buttons).
    pub next_page: Option<usize>,
    /// Previous aligned page-up offset (phone sheet buttons).
    pub prev_page: Option<usize>,
    /// Modal-specific state.
    pub kind: ModalKind,
}

impl ModalFrame {
    /// Constructs a new modal frame starting at scroll offset `0`.
    pub const fn new(caller: ModalCaller, kind: ModalKind) -> Self {
        Self {
            caller,
            scroll: 0,
            max_scroll: 0,
            page_step: 1,
            next_page: None,
            prev_page: None,
            kind,
        }
    }

    /// Scrolls by `delta` lines clamped to `0..=max_scroll`. Returns `true` if offset changed.
    pub fn scroll_by(&mut self, delta: isize) -> bool {
        let next = if delta < 0 {
            self.scroll.saturating_sub(delta.unsigned_abs())
        } else {
            self.scroll
                .saturating_add(delta.unsigned_abs())
                .min(self.max_scroll)
        };
        if next == self.scroll {
            false
        } else {
            self.scroll = next;
            true
        }
    }

    /// Pages up or down inside this modal. Returns `true` if offset changed.
    pub fn page(&mut self, forward: bool) -> bool {
        let next = if forward {
            self.next_page
                .unwrap_or_else(|| self.scroll.saturating_add(self.page_step.max(1)))
                .min(self.max_scroll)
        } else {
            self.prev_page
                .unwrap_or_else(|| self.scroll.saturating_sub(self.page_step.max(1)))
        };
        if next == self.scroll {
            false
        } else {
            self.scroll = next;
            true
        }
    }
}

// ---------------------------------------------------------------------------
// Pointer capture, 500 ms layout-shift stability guard, & 500 ms double-tap guard
// ---------------------------------------------------------------------------

/// Active pointer press captured on mouse down and awaiting matching release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointerCapture {
    /// Layer of the captured hit target.
    pub layer: HitLayer,
    /// Stable identity of the captured hit target.
    pub target: HitTarget,
    /// Half-open cell bounds at press time.
    pub rect: Rect,
    /// Initial pointer coordinate `(col, row)`.
    pub origin: (u16, u16),
    /// Monotonic press timestamp.
    pub pressed_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ChangedRectEntry {
    rect: Rect,
    changed_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LastActivation {
    rect: Rect,
    at: Instant,
}

/// Surface signature distinguishing intentional view transitions from background layout shifts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceSignature {
    /// Active phone surface (`List`/`Details`/`History`).
    pub phone_surface: PhoneSurface,
    /// Active team tab index.
    pub active_team_index: usize,
    /// Number of layers on the modal stack.
    pub modal_depth: usize,
    /// Top modal kind tag (`0` when no modal is open).
    pub top_modal_tag: u8,
    /// Height of the top notice band (`0` when no notices are shown).
    pub notices_height: u16,
}

/// Outcome of releasing a pointer press or receiving a normalized single-tap event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointerActivation {
    /// Validated activation of `target` with its rendered `rect`.
    Activate {
        /// Target identity to dispatch.
        target: HitTarget,
        /// Rendered rectangle (used to anchor overlays like the Agent picker).
        rect: Rect,
    },
    /// Blocked because a hit rectangle at this coordinate changed `< 500 ms` ago.
    BlockedLayoutChanged,
    /// Ignored (miss, cancelled capture, or `< 500 ms` double-tap in previous footprint).
    Ignored,
}

/// Manages press-release capture, 500 ms layout-shift history, and 500 ms cross-layer double-tap
/// protection using monotonic [`tokio::time::Instant`].
#[derive(Debug, Clone, Default)]
pub struct PointerTracker {
    capture: Option<PointerCapture>,
    /// Prevents the release of a cancelled press/drag gesture from firing as a standalone tap on
    /// tap-only hosts.
    suppress_next_up: bool,
    last_hit_map: Vec<HitRect>,
    last_surface: Option<SurfaceSignature>,
    changed_rects: Vec<ChangedRectEntry>,
    last_activation: Option<LastActivation>,
}

impl PointerTracker {
    /// Returns the currently captured pointer press, if any.
    pub const fn active_capture(&self) -> Option<&PointerCapture> {
        self.capture.as_ref()
    }

    /// Discards any in-flight pointer capture (on resize, scroll, drag, or modal push/pop).
    ///
    /// When an active press capture was cancelled, marks the upcoming `Up` event as suppressed so
    /// a tap-only host never reinterprets the release of a cancelled press as a fresh tap.
    pub fn cancel_capture(&mut self) {
        if self.capture.take().is_some() {
            self.suppress_next_up = true;
        }
    }

    /// Updates layout-change history after rendering a frame at monotonic instant `now`.
    ///
    /// - Preserves any active capture ONLY if the exact `(layer, target, rect)` still exists.
    /// - Records changed/moved/newly-appeared hit rectangles for 500 ms whenever the active
    ///   surface stayed the same (refresh, reorder, verification update, resize) OR when the top
    ///   notice band changed height (shifting everything underneath).
    /// - Leaves unchanged targets completely unaffected across refreshes.
    pub fn record_rendered_hit_map(
        &mut self,
        hit_map: &HitMap,
        surface: SurfaceSignature,
        now: Instant,
    ) {
        self.prune_expired(now);

        let new_entries = hit_map.entries();

        // Cancel active capture if its exact target identity or bounds changed.
        if let Some(cap) = &self.capture {
            let still_identical = new_entries.iter().any(|entry| {
                entry.layer == cap.layer && entry.target == cap.target && entry.rect == cap.rect
            });
            if !still_identical {
                self.capture = None;
                self.suppress_next_up = true;
            }
        }

        if let Some(prev_surface) = self.last_surface {
            let same_surface = prev_surface.phone_surface == surface.phone_surface
                && prev_surface.active_team_index == surface.active_team_index
                && prev_surface.modal_depth == surface.modal_depth
                && prev_surface.top_modal_tag == surface.top_modal_tag;
            let notices_shifted = prev_surface.notices_height != surface.notices_height;

            if same_surface || notices_shifted {
                // Record every new/moved rectangle not identically present in the prior frame.
                for entry in new_entries {
                    let unchanged = self.last_hit_map.iter().any(|prev| {
                        prev.layer == entry.layer
                            && prev.target == entry.target
                            && prev.rect == entry.rect
                    });
                    if !unchanged {
                        self.push_changed_rect(entry.rect, now);
                    }
                }
                // Also record vacated/replaced rectangles from the prior frame.
                let vacated: Vec<Rect> = self
                    .last_hit_map
                    .iter()
                    .filter(|prev| {
                        !new_entries.iter().any(|entry| {
                            entry.layer == prev.layer
                                && entry.target == prev.target
                                && entry.rect == prev.rect
                        })
                    })
                    .map(|prev| prev.rect)
                    .collect();
                for rect in vacated {
                    self.push_changed_rect(rect, now);
                }
            }
        }

        self.last_hit_map = new_entries.to_vec();
        self.last_surface = Some(surface);
    }

    /// Handles left-button press at `(col, row)` against the active `hit_map`.
    pub fn on_press(&mut self, col: u16, row: u16, hit_map: &HitMap, now: Instant) {
        self.prune_expired(now);
        let Some(hit) = hit_map.hit_test(col, row) else {
            self.capture = None;
            // A press on empty space is still a press gesture: never reinterpret its release as a
            // standalone tap on tap-only hosts.
            self.suppress_next_up = true;
            return;
        };
        self.suppress_next_up = false;
        self.capture = Some(PointerCapture {
            layer: hit.layer,
            target: hit.target.clone(),
            rect: hit.rect,
            origin: (col, row),
            pressed_at: now,
        });
    }

    /// Handles any pointer drag event, cancelling active capture unconditionally even if the drag
    /// stays inside the same button rectangle and suppressing the subsequent `Up` event.
    pub fn on_drag(&mut self, _col: u16, _row: u16, _hit_map: &HitMap) {
        self.capture = None;
        self.suppress_next_up = true;
    }

    /// Handles left-button release at `(col, row)`.
    ///
    /// - If a prior press capture was cancelled (by drag, scroll, resize, or target change), the
    ///   release is ignored and never reinterpreted as a standalone tap.
    /// - If a matching `PointerCapture` exists: activates ONLY when released over the exact same
    ///   `(layer, target)` and passing both the 500 ms cross-layer double-tap guard and 500 ms
    ///   layout-shift stability guard.
    /// - If `tap_only_host == true` and no prior `Down` was captured (nor suppressed): normalizes
    ///   a standalone tap-only release event to one activation subject to the exact same guards.
    pub fn on_release(
        &mut self,
        col: u16,
        row: u16,
        hit_map: &HitMap,
        now: Instant,
        tap_only_host: bool,
    ) -> PointerActivation {
        self.prune_expired(now);
        let suppressed = std::mem::take(&mut self.suppress_next_up);
        let captured = self.capture.take();
        if suppressed {
            return PointerActivation::Ignored;
        }

        let hit = match captured {
            Some(cap) => {
                let Some(hit) = hit_map.hit_test(col, row) else {
                    return PointerActivation::Ignored;
                };
                if hit.layer != cap.layer || hit.target != cap.target {
                    return PointerActivation::Ignored;
                }
                hit.clone()
            }
            None if tap_only_host => {
                let Some(hit) = hit_map.hit_test(col, row) else {
                    return PointerActivation::Ignored;
                };
                hit.clone()
            }
            None => return PointerActivation::Ignored,
        };

        self.evaluate_activation(col, row, hit, now)
    }

    /// Evaluates a normalized single-tap event (for tap-only hosts) through both 500 ms guards.
    pub fn on_single_tap(
        &mut self,
        col: u16,
        row: u16,
        hit_map: &HitMap,
        now: Instant,
    ) -> PointerActivation {
        self.capture = None;
        self.suppress_next_up = false;
        self.prune_expired(now);
        let Some(hit) = hit_map.hit_test(col, row).cloned() else {
            return PointerActivation::Ignored;
        };
        self.evaluate_activation(col, row, hit, now)
    }

    fn evaluate_activation(
        &mut self,
        col: u16,
        row: u16,
        hit: HitRect,
        now: Instant,
    ) -> PointerActivation {
        // 1. 500 ms cross-layer double-tap guard: ignore second activation < 500 ms inside the
        //    previous target's footprint, even across a layer/modal boundary (no click-through!).
        if let Some(last) = self.last_activation
            && now.saturating_duration_since(last.at) < DOUBLE_TAP_GUARD
            && rect_contains(last.rect, col, row)
        {
            return PointerActivation::Ignored;
        }

        // 2. 500 ms layout-change stability guard: if a hit rectangle covering (col, row) changed
        //    < 500 ms ago, cancel with "Layout changed. Tap again."
        let unstable = self.changed_rects.iter().any(|entry| {
            now.saturating_duration_since(entry.changed_at) < POINTER_STABILITY_GUARD
                && rect_contains(entry.rect, col, row)
        });
        if unstable {
            return PointerActivation::BlockedLayoutChanged;
        }

        self.last_activation = Some(LastActivation {
            rect: hit.rect,
            at: now,
        });
        PointerActivation::Activate {
            target: hit.target,
            rect: hit.rect,
        }
    }

    fn push_changed_rect(&mut self, rect: Rect, now: Instant) {
        if rect.width == 0 || rect.height == 0 {
            return;
        }
        if let Some(existing) = self.changed_rects.iter_mut().find(|e| e.rect == rect) {
            existing.changed_at = now;
        } else {
            self.changed_rects.push(ChangedRectEntry {
                rect,
                changed_at: now,
            });
        }
    }

    fn prune_expired(&mut self, now: Instant) {
        self.changed_rects.retain(|entry| {
            now.saturating_duration_since(entry.changed_at) < POINTER_STABILITY_GUARD
        });
        if let Some(last) = self.last_activation
            && now.saturating_duration_since(last.at) >= DOUBLE_TAP_GUARD
        {
            self.last_activation = None;
        }
    }
}

/// Returns `true` when `(col, row)` falls inside half-open `[x, x+w) × [y, y+h)`.
pub const fn rect_contains(rect: Rect, col: u16, row: u16) -> bool {
    let right = rect.x.saturating_add(rect.width);
    let bottom = rect.y.saturating_add(rect.height);
    col >= rect.x && col < right && row >= rect.y && row < bottom
}

// ---------------------------------------------------------------------------
// Motion highlights (1,000 ms) & Feedback banner (3,000 ms)
// ---------------------------------------------------------------------------

/// Tracks active 1,000 ms bold+underlined title highlights for visible PR group transitions.
#[derive(Debug, Clone, Default)]
pub struct MotionHighlightTracker {
    highlights: BTreeMap<PrKey, Instant>,
    last_rendered_groups: BTreeMap<PrKey, AttentionGroup>,
    has_baseline: bool,
    has_rendered: bool,
    suppress_next_diff: bool,
}

impl MotionHighlightTracker {
    /// Suppresses group-change highlighting on the next snapshot diff (e.g. after switching team
    /// tab or changing Find filter).
    pub const fn suppress_next(&mut self) {
        self.suppress_next_diff = true;
    }

    /// Clears all active highlights immediately (called when `look.motion = false`).
    /// Returns `true` if any active highlight was cleared.
    pub fn clear_all(&mut self) -> bool {
        let had = !self.highlights.is_empty();
        self.highlights.clear();
        had
    }

    /// Clears active highlights and discards the rendered-list baseline while the PR list is
    /// hidden (phone Details/History, full-surface phone modal, or `TooSmall`), preventing hidden
    /// group moves from triggering or repeatedly restarting motion highlight timers.
    ///
    /// Returns `true` if any active highlight was cleared.
    pub fn clear_hidden(&mut self) -> bool {
        let had = !self.highlights.is_empty();
        self.highlights.clear();
        self.last_rendered_groups.clear();
        self.has_baseline = false;
        self.has_rendered = false;
        self.suppress_next_diff = false;
        had
    }

    /// Records the exact PRs and groups rendered on screen in the latest list viewport so offscreen
    /// group moves are strictly skipped.
    pub fn record_rendered_prs(&mut self, rendered: &[(PrKey, AttentionGroup)]) {
        self.last_rendered_groups.clear();
        for (key, group) in rendered {
            self.last_rendered_groups.insert(key.clone(), *group);
        }
        // Drop any highlight for a PR that is no longer visible on screen.
        self.highlights
            .retain(|k, _| self.last_rendered_groups.contains_key(k));
        self.has_rendered = true;
        self.has_baseline = true;
    }

    /// Compares current visible PR groups against the prior rendered baseline and starts (or
    /// restarts) 1,000 ms highlights for already-visible PRs that moved groups.
    ///
    /// Updates stored baseline entries for observed keys as transitions are processed so a single
    /// group change can never be rediscovered on subsequent timer-driven syncs.
    ///
    /// Returns `true` if highlights visibly changed.
    pub fn update_from_visible(
        &mut self,
        visible_groups: &[(PrKey, AttentionGroup)],
        motion_enabled: bool,
        now: Instant,
    ) -> bool {
        let mut changed = self.expire(now);

        if !motion_enabled {
            changed |= self.clear_all();
            self.suppress_next_diff = false;
            if self.has_rendered {
                for (key, new_group) in visible_groups {
                    if let Some(old_group) = self.last_rendered_groups.get_mut(key) {
                        *old_group = *new_group;
                    }
                }
            } else {
                self.replace_baseline(visible_groups);
            }
            return changed;
        }

        if self.has_baseline {
            for (key, new_group) in visible_groups {
                if let Some(old_group) = self.last_rendered_groups.get_mut(key)
                    && *old_group != *new_group
                {
                    *old_group = *new_group;
                    if !self.suppress_next_diff {
                        let deadline = now + MOTION_HIGHLIGHT_DURATION;
                        self.highlights.insert(key.clone(), deadline);
                        changed = true;
                    }
                }
            }
        }

        self.suppress_next_diff = false;
        if !self.has_rendered {
            self.replace_baseline(visible_groups);
        }
        changed
    }

    fn replace_baseline(&mut self, visible_groups: &[(PrKey, AttentionGroup)]) {
        self.last_rendered_groups.clear();
        for (k, g) in visible_groups {
            self.last_rendered_groups.insert(k.clone(), *g);
        }
        self.has_baseline = true;
    }

    /// Expires highlights whose `1,000 ms` deadline has elapsed (`now >= expires_at`).
    /// Returns `true` if any highlight expired.
    pub fn expire(&mut self, now: Instant) -> bool {
        let before = self.highlights.len();
        self.highlights.retain(|_, &mut expires| now < expires);
        self.highlights.len() != before
    }

    /// Returns the set of PR keys currently highlighted at `now`.
    pub fn active_keys(&self, now: Instant) -> BTreeSet<PrKey> {
        self.highlights
            .iter()
            .filter_map(|(k, &expires)| (now < expires).then_some(k.clone()))
            .collect()
    }

    /// Returns `true` when `key` is actively highlighted at `now`.
    pub fn is_highlighted(&self, key: &PrKey, now: Instant) -> bool {
        self.highlights
            .get(key)
            .is_some_and(|&expires| now < expires)
    }

    /// Returns the earliest active highlight expiry deadline for one-shot `sleep_until` arming.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.highlights.values().copied().min()
    }
}

/// Tracks the 3,000 ms transient feedback banner message and one-shot expiry deadline.
#[derive(Debug, Clone, Default)]
pub struct FeedbackState {
    active: Option<(String, Instant)>,
}

impl FeedbackState {
    /// Sets or replaces the feedback message, restarting the 3,000 ms deadline even on repeats.
    pub fn show(&mut self, message: impl AsRef<str>, now: Instant) {
        let cleaned = clean_single_line(message.as_ref());
        if cleaned.is_empty() {
            return;
        }
        self.active = Some((cleaned, now + FEEDBACK_BANNER_DURATION));
    }

    /// Returns the currently visible feedback message at `now`, if unexpired (`now < expires_at`).
    pub fn current(&self, now: Instant) -> Option<&str> {
        self.active
            .as_ref()
            .and_then(|(msg, expires)| (now < *expires).then_some(msg.as_str()))
    }

    /// Expires the banner if `now >= expires_at`. Returns `true` if a visible banner cleared.
    pub fn expire(&mut self, now: Instant) -> bool {
        if let Some((_, expires)) = &self.active
            && now >= *expires
        {
            self.active = None;
            return true;
        }
        false
    }

    /// Returns the active one-shot expiry deadline, if any.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.active.as_ref().map(|(_, expires)| *expires)
    }
}

// ---------------------------------------------------------------------------
// In-flight submission deduplication & 2 s graceful Quit flush
// ---------------------------------------------------------------------------

/// Stable identity key for an in-flight backend dispatch preventing duplicate submissions.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InFlightActionKey {
    /// Answering a specific question revision.
    AnswerQuestion {
        /// Stable question ID.
        question_id: String,
        /// Question revision.
        revision: u64,
    },
    /// Confirming or deferring a specific hold revision.
    DecideHold {
        /// Stable hold ID.
        hold_id: String,
        /// Hold revision.
        revision: u64,
    },
    /// Executing a commit-pinned direct merge on a pull request.
    DirectMerge {
        /// Target PR key.
        pr_key: PrKey,
    },
    /// Stopping a specific linked session.
    StopSession {
        /// Local session ID.
        session_id: String,
    },
    /// Starting a workflow on a pull request.
    StartWorkflow {
        /// Target PR key.
        pr_key: PrKey,
    },
    /// Acknowledging a newly exposed `finish = "auto"` warning.
    AcknowledgeAutoExposure {
        /// Exposure ID.
        exposure_id: u64,
    },
    /// Other non-decision actions (Refresh, `OpenBrowser`, Week, etc.).
    Other(u64),
}

impl InFlightActionKey {
    /// Returns `true` for user decisions/answers that block `Quit` for up to 2 seconds to ensure
    /// local acknowledgement (`docs/design.md#hit-testing-and-safe-decisions` rule 5).
    pub const fn is_quit_blocking_decision(&self) -> bool {
        matches!(
            self,
            Self::AnswerQuestion { .. }
                | Self::DecideHold { .. }
                | Self::DirectMerge { .. }
                | Self::StopSession { .. }
                | Self::AcknowledgeAutoExposure { .. }
        )
    }
}

/// Tracks active asynchronous dispatches for deduplication and 2 s Quit flush waiting.
#[derive(Debug, Clone, Default)]
pub struct InFlightTracker {
    active: BTreeMap<u64, InFlightActionKey>,
    next_id: u64,
    quit_deadline: Option<Instant>,
}

impl InFlightTracker {
    /// Returns `true` if an action with `key` is already in flight (disabling duplicate dispatch).
    pub fn is_key_in_flight(&self, key: &InFlightActionKey) -> bool {
        self.active.values().any(|k| k == key)
    }

    /// Returns `true` if any decision/answer dispatch is currently awaiting local acknowledgement.
    pub fn has_pending_decision(&self) -> bool {
        self.active
            .values()
            .any(InFlightActionKey::is_quit_blocking_decision)
    }

    /// Registers a new in-flight dispatch, returning its monotonic dispatch ID, or `None` if an
    /// identical `key` is already in flight.
    pub fn begin(&mut self, key: InFlightActionKey) -> Option<u64> {
        if self.is_key_in_flight(&key) {
            return None;
        }
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        self.active.insert(id, key);
        Some(id)
    }

    /// Marks dispatch `id` complete, returning its key and whether a pending Quit may now exit
    /// cleanly (because all decision dispatches finished before the 2 s deadline).
    pub fn finish(&mut self, id: u64) -> (Option<InFlightActionKey>, bool) {
        let key = self.active.remove(&id);
        let can_complete_quit = self.quit_deadline.is_some() && !self.has_pending_decision();
        if can_complete_quit {
            self.quit_deadline = None;
        }
        (key, can_complete_quit)
    }

    /// Initiates a graceful Quit request at `now`.
    ///
    /// Returns `true` if the dashboard can quit immediately (no decision in flight), or `false` if
    /// Quit is deferred up to 2 seconds awaiting local acknowledgement.
    pub fn request_quit(&mut self, now: Instant) -> bool {
        if !self.has_pending_decision() {
            self.quit_deadline = None;
            return true;
        }
        if self.quit_deadline.is_none() {
            self.quit_deadline = Some(now + QUIT_FLUSH_TIMEOUT);
        }
        false
    }

    /// Returns `true` if the 2-second Quit flush deadline has elapsed while a decision is still
    /// unconfirmed, clearing `quit_deadline` so the UI stays open with the warning banner.
    pub fn check_quit_timeout(&mut self, now: Instant) -> bool {
        if let Some(deadline) = self.quit_deadline
            && now >= deadline
        {
            self.quit_deadline = None;
            return true;
        }
        false
    }

    /// Returns the active Quit flush deadline for `tokio::select!` one-shot arming.
    pub const fn quit_deadline(&self) -> Option<Instant> {
        self.quit_deadline
    }

    /// Returns `true` when currently waiting for an in-flight decision to flush before quitting.
    pub const fn is_waiting_for_quit(&self) -> bool {
        self.quit_deadline.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::DetailsActionKind;

    #[test]
    fn text_editor_grapheme_backspace_and_paste_sanitization() {
        let mut ed = TextEditorState::new();
        assert!(ed.push_char('H'));
        assert!(ed.insert_sanitized("ie\u{0301}"));
        assert_eq!(ed.text(), "Hie\u{0301}");

        // Backspace removes the entire `e\u{0301}` grapheme cluster in one step!
        assert!(ed.backspace());
        assert_eq!(ed.text(), "Hi");

        // Bracketed paste strips ANSI escapes, BiDi controls, and converts newlines to spaces.
        assert!(ed.insert_sanitized("\x1b[31m\ny\u{202E}ok\x1b[0m"));
        assert_eq!(ed.text(), "Hi yok");
        assert_eq!(ed.cleaned_submission(), "Hi yok");
    }

    #[test]
    fn find_filter_matches_ordered_grapheme_subsequences_and_highlights_first_span() {
        let filter = FindFilter::parse("  api  fix ");
        assert_eq!(filter.tokens(), &["api", "fix"]);

        assert!(is_grapheme_subsequence("API-402 Retry webhook", "api"));
        assert!(is_grapheme_subsequence("Codex is checking fixes", "fix"));
        assert!(!is_grapheme_subsequence("Codex is watching", "fix"));

        // Combining grapheme sequence matches as whole grapheme cluster.
        let mask = FindFilter::parse("ce\u{0301}").matched_grapheme_mask("Cafe\u{0301}!");
        // Graphemes: [0:'C', 1:'a', 2:'f', 3:'e\u{0301}', 4:'!'] -> matches 0 and 3!
        assert_eq!(mask, vec![true, false, false, true, false]);
    }

    #[tokio::test(start_paused = true)]
    async fn pointer_stability_guard_exact_499_500_501_ms_and_double_tap_across_layers() {
        let mut tracker = PointerTracker::default();
        let clip = Rect::new(0, 0, 80, 28);
        let key_a = PrKey::parse("acme/web-app#95").expect("valid key");
        let key_b = PrKey::parse("acme/api#121").expect("valid key");

        let mut map1 = HitMap::default();
        map1.push_clipped(
            HitLayer::Board,
            Rect::new(1, 3, 60, 2),
            clip,
            HitTarget::PrRow {
                pr_key: key_a.clone(),
            },
        );
        let surf = SurfaceSignature {
            phone_surface: PhoneSurface::List,
            active_team_index: 0,
            modal_depth: 0,
            top_modal_tag: 0,
            notices_height: 0,
        };
        let t0 = Instant::now();
        tracker.record_rendered_hit_map(&map1, surf, t0);

        // Unchanged refresh at t=100ms does NOT block clicking!
        tokio::time::advance(Duration::from_millis(100)).await;
        tracker.record_rendered_hit_map(&map1, surf, Instant::now());
        tracker.on_press(5, 3, &map1, Instant::now());
        assert!(matches!(
            tracker.on_release(5, 3, &map1, Instant::now(), false),
            PointerActivation::Activate { .. }
        ));

        // Advance past double-tap guard (600 ms) then shift layout: key_b moves into row 3..5!
        tokio::time::advance(Duration::from_millis(600)).await;
        let mut map2 = HitMap::default();
        map2.push_clipped(
            HitLayer::Board,
            Rect::new(1, 3, 60, 2),
            clip,
            HitTarget::PrRow {
                pr_key: key_b.clone(),
            },
        );
        tracker.record_rendered_hit_map(&map2, surf, Instant::now());

        // At 499 ms: BLOCKED with BlockedLayoutChanged!
        tokio::time::advance(Duration::from_millis(499)).await;
        tracker.on_press(5, 3, &map2, Instant::now());
        assert_eq!(
            tracker.on_release(5, 3, &map2, Instant::now(), false),
            PointerActivation::BlockedLayoutChanged
        );

        // At 500 ms (+1 ms): ALLOWED!
        tokio::time::advance(Duration::from_millis(1)).await;
        tracker.on_press(5, 3, &map2, Instant::now());
        assert!(matches!(
            tracker.on_release(5, 3, &map2, Instant::now(), false),
            PointerActivation::Activate {
                target: HitTarget::PrRow { .. },
                ..
            }
        ));

        // Cross-layer double-tap guard: modal closes revealing board button in same footprint.
        // Second tap 200 ms later (< 500 ms) MUST be ignored!
        tokio::time::advance(Duration::from_millis(200)).await;
        let mut map3 = HitMap::default();
        map3.push_clipped(
            HitLayer::Board,
            Rect::new(1, 3, 60, 2),
            clip,
            HitTarget::DetailsAction {
                pr_key: key_a,
                action: DetailsActionKind::OpenBrowser,
            },
        );
        let surf_after_pop = SurfaceSignature {
            modal_depth: 1,
            top_modal_tag: 2,
            ..surf
        };
        tracker.record_rendered_hit_map(&map3, surf_after_pop, Instant::now());
        tracker.on_press(5, 3, &map3, Instant::now());
        assert_eq!(
            tracker.on_release(5, 3, &map3, Instant::now(), false),
            PointerActivation::Ignored
        );

        // At 501 ms after the prior activation: ALLOWED!
        tokio::time::advance(Duration::from_millis(301)).await;
        tracker.on_press(5, 3, &map3, Instant::now());
        assert!(matches!(
            tracker.on_release(5, 3, &map3, Instant::now(), false),
            PointerActivation::Activate { .. }
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn motion_highlight_999_vs_1000_ms_and_feedback_2999_vs_3000_ms() {
        let key = PrKey::parse("acme/web-app#95").expect("valid key");
        let mut motion = MotionHighlightTracker::default();
        let t0 = Instant::now();
        // Initial population -> skipped.
        assert!(!motion.update_from_visible(&[(key.clone(), AttentionGroup::Waiting)], true, t0));
        assert!(!motion.is_highlighted(&key, t0));

        // Move group -> starts 1,000 ms highlight!
        assert!(motion.update_from_visible(&[(key.clone(), AttentionGroup::NeedsYou)], true, t0));
        assert!(motion.is_highlighted(&key, t0));

        tokio::time::advance(Duration::from_millis(999)).await;
        assert!(!motion.expire(Instant::now()));
        assert!(motion.is_highlighted(&key, Instant::now()));

        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(motion.expire(Instant::now()));
        assert!(!motion.is_highlighted(&key, Instant::now()));

        // Feedback banner: active at 2,999 ms, cleared at 3,000 ms.
        let mut fb = FeedbackState::default();
        fb.show("No go-ahead pending.", Instant::now());
        tokio::time::advance(Duration::from_millis(2_999)).await;
        assert_eq!(fb.current(Instant::now()), Some("No go-ahead pending."));
        assert!(!fb.expire(Instant::now()));

        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(fb.expire(Instant::now()));
        assert_eq!(fb.current(Instant::now()), None);
    }

    #[tokio::test(start_paused = true)]
    async fn in_flight_tracker_deduplicates_and_handles_2s_quit_timeout() {
        let mut tracker = InFlightTracker::default();
        let key = InFlightActionKey::DecideHold {
            hold_id: "h-1".to_owned(),
            revision: 1,
        };
        let id = tracker.begin(key.clone()).expect("first begin succeeds");
        assert!(tracker.begin(key).is_none(), "duplicate must be blocked");

        // Requesting Quit while decision in flight defers Quit for 2 s.
        assert!(!tracker.request_quit(Instant::now()));
        assert!(tracker.is_waiting_for_quit());

        tokio::time::advance(Duration::from_millis(1_999)).await;
        assert!(!tracker.check_quit_timeout(Instant::now()));

        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(tracker.check_quit_timeout(Instant::now()));
        assert!(!tracker.is_waiting_for_quit());

        // Completing the late dispatch afterward cleans up without forcing Quit.
        let (done_key, should_quit) = tracker.finish(id);
        assert!(done_key.is_some());
        assert!(!should_quit);
    }
}

//! Accessible dark, light, 256-color, ANSI 16, `NO_COLOR`, and native plain themes with WCAG 2.2
//! contrast enforcement, fixed 13-emoji vocabulary, and ambiguous-wide ASCII chrome substitutions.
//!
//! Matches every token, contrast minimum (`>= 5.0` normal, `>= 4.5` selected), selection tint
//! formula, ANSI bold-to-bright modifier swap, and glyph table in `docs/design.md#theme-and-contrast`
//! and `docs/design.md#fixed-emoji-vocabulary`.

use ratatui::style::{Color, Modifier, Style};
use riposte_app::host::{ColorDepth, HostCapabilities, RgbColor, TerminalAppearance};
use unicode_width::UnicodeWidthStr;

/// Minimum required WCAG 2.2 contrast ratio for normal text and UI chrome (`5.0:1`).
pub const MIN_NORMAL_CONTRAST: f64 = 5.0;

/// Minimum required WCAG 2.2 contrast ratio on a tinted selected row (`4.5:1`).
pub const MIN_SELECTED_CONTRAST: f64 = 4.5;

/// Pure black sRGB color (`#000000`).
pub const RGB_BLACK: RgbColor = RgbColor::new(0x00, 0x00, 0x00);

/// Pure white sRGB color (`#FFFFFF`).
pub const RGB_WHITE: RgbColor = RgbColor::new(0xFF, 0xFF, 0xFF);

/// Reference dark terminal backgrounds from `docs/design.md#verified-minima`.
pub const DARK_REFERENCE_BACKGROUNDS: [(&str, RgbColor); 4] = [
    ("Black #000000", RgbColor::new(0x00, 0x00, 0x00)),
    ("Catppuccin Mocha #1E1E2E", RgbColor::new(0x1E, 0x1E, 0x2E)),
    ("Dracula #282A36", RgbColor::new(0x28, 0x2A, 0x36)),
    ("Solarized Dark #002B36", RgbColor::new(0x00, 0x2B, 0x36)),
];

/// Reference light terminal backgrounds from `docs/design.md#verified-minima`.
pub const LIGHT_REFERENCE_BACKGROUNDS: [(&str, RgbColor); 4] = [
    ("White #FFFFFF", RgbColor::new(0xFF, 0xFF, 0xFF)),
    ("Catppuccin Latte #EFF1F5", RgbColor::new(0xEF, 0xF1, 0xF5)),
    ("One Light #FAFAFA", RgbColor::new(0xFA, 0xFA, 0xFA)),
    ("Solarized Light #FDF6E3", RgbColor::new(0xFD, 0xF6, 0xE3)),
];

/// Borderline dark background where all dark RGB roles pass `>= 5.0` normal contrast, but the
/// computed 8% selected-row tint drops `Lines` below `4.5` (triggering tint rejection).
pub const BORDERLINE_DARK_BG: RgbColor = RgbColor::new(0x34, 0x38, 0x44);

/// Borderline light background where all light RGB roles pass `>= 5.0` normal contrast, but the
/// computed 8% selected-row tint drops `Lines` below `4.5` (triggering tint rejection).
pub const BORDERLINE_LIGHT_BG: RgbColor = RgbColor::new(0xE5, 0xE7, 0xEC);

/// Reference ANSI 16 palette fixture from `docs/design.md#verified-minima`.
pub const REFERENCE_ANSI16_PALETTE: [RgbColor; 16] = [
    RgbColor::new(0x00, 0x00, 0x00), // 0  black
    RgbColor::new(0xCD, 0x00, 0x00), // 1  red
    RgbColor::new(0x00, 0xCD, 0x00), // 2  green
    RgbColor::new(0xCD, 0xCD, 0x00), // 3  yellow
    RgbColor::new(0x00, 0x00, 0xEE), // 4  blue
    RgbColor::new(0xCD, 0x00, 0xCD), // 5  magenta
    RgbColor::new(0x00, 0xCD, 0xCD), // 6  cyan
    RgbColor::new(0xE5, 0xE5, 0xE5), // 7  white
    RgbColor::new(0x7F, 0x7F, 0x7F), // 8  bright black
    RgbColor::new(0xFF, 0x00, 0x00), // 9  bright red
    RgbColor::new(0x00, 0xFF, 0x00), // 10 bright green
    RgbColor::new(0xFF, 0xFF, 0x00), // 11 bright yellow
    RgbColor::new(0x5C, 0x5C, 0xFF), // 12 bright blue
    RgbColor::new(0xFF, 0x00, 0xFF), // 13 bright magenta
    RgbColor::new(0x00, 0xFF, 0xFF), // 14 bright cyan
    RgbColor::new(0xFF, 0xFF, 0xFF), // 15 bright white
];

// ---------------------------------------------------------------------------
// Fixed 13-emoji vocabulary & ambiguous-wide ASCII chrome
// ---------------------------------------------------------------------------

/// Riposte brand symbol (`🤺`).
pub const EMOJI_RIPOSTE: &str = "\u{1F93A}";
/// Needs you attention group symbol (`🔔`).
pub const EMOJI_NEEDS_YOU: &str = "\u{1F514}";
/// Delegated attention group symbol (`🤖`).
pub const EMOJI_WITH_AGENT: &str = "\u{1F916}";
/// Waiting attention group symbol (`⏳`).
pub const EMOJI_WAITING: &str = "\u{23F3}";
/// Done today attention group symbol (`🎉`).
pub const EMOJI_DONE_TODAY: &str = "\u{1F389}";
/// Stuck pull requests symbol (`🧊`).
pub const EMOJI_STUCK: &str = "\u{1F9CA}";
/// Merged timeline event symbol (`🚀`).
pub const EMOJI_MERGED: &str = "\u{1F680}";
/// Calling-you-in question symbol (`🙋`).
pub const EMOJI_ASKS: &str = "\u{1F64B}";
/// Approved timeline event symbol (`✅`).
pub const EMOJI_APPROVED: &str = "\u{2705}";
/// Changes requested timeline event symbol (`❌`).
pub const EMOJI_CHANGES_REQUESTED: &str = "\u{274C}";
/// Reviewed timeline event symbol (`👀`).
pub const EMOJI_REVIEWED: &str = "\u{1F440}";
/// Fixed or pushed timeline event symbol (`🔧`).
pub const EMOJI_FIXED: &str = "\u{1F527}";
/// Commented timeline event symbol (`💬`).
pub const EMOJI_COMMENTED: &str = "\u{1F4AC}";

/// Complete fixed 13-emoji vocabulary with plain labels (`docs/design.md#fixed-emoji-vocabulary`).
pub const FIXED_EMOJIS: [(&str, &str); 13] = [
    (EMOJI_RIPOSTE, "Riposte"),
    (EMOJI_NEEDS_YOU, "Needs you"),
    (
        EMOJI_WITH_AGENT,
        riposte_core::board::AttentionGroup::WithAgent.label(),
    ),
    (EMOJI_WAITING, "Waiting"),
    (EMOJI_DONE_TODAY, "Done today"),
    (EMOJI_STUCK, "Stuck"),
    (EMOJI_MERGED, "Merged"),
    (EMOJI_ASKS, "asks"),
    (EMOJI_APPROVED, "Approved"),
    (EMOJI_CHANGES_REQUESTED, "Changes requested"),
    (EMOJI_REVIEWED, "Reviewed"),
    (EMOJI_FIXED, "Fixed or pushed"),
    (EMOJI_COMMENTED, "Commented"),
];

/// UI chrome glyphs switching cleanly between rounded Unicode and single-cell ASCII substitutions
/// on ambiguous-wide hosts (`docs/design.md#fixed-emoji-vocabulary`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChromeGlyphs {
    /// Pass readiness mark (`✓` or `+`).
    pub pass: &'static str,
    /// Fail readiness mark (`✗` or `!`).
    pub fail: &'static str,
    /// Pending readiness mark (`○` or `o`).
    pub pending: &'static str,
    /// Horizontal rule (`─` or `-`).
    pub h_rule: &'static str,
    /// Heavy active-tab underline (`━` or `=`).
    pub h_heavy: &'static str,
    /// Vertical rule (`│` or `|`).
    pub v_rule: &'static str,
    /// Top-left corner (`╭` or `+`).
    pub top_left: &'static str,
    /// Top-right corner (`╮` or `+`).
    pub top_right: &'static str,
    /// Bottom-left corner (`╰` or `+`).
    pub bottom_left: &'static str,
    /// Bottom-right corner (`╯` or `+`).
    pub bottom_right: &'static str,
    /// Left T-join (`├` or `+`).
    pub tee_left: &'static str,
    /// Right T-join (`┤` or `+`).
    pub tee_right: &'static str,
    /// Top T-join (`┬` or `+`).
    pub tee_top: &'static str,
    /// Bottom T-join (`┴` or `+`).
    pub tee_bottom: &'static str,
    /// Selection cursor (`▸` or `>`).
    pub cursor: &'static str,
    /// Page-up indicator (`▲` or `^`).
    pub page_up: &'static str,
    /// Page-down indicator (`▼` or `v`).
    pub page_down: &'static str,
    /// Editor insertion caret (`▏` or `|`).
    pub caret: &'static str,
    /// Left arrow (`←` or `<`).
    pub arrow_left: &'static str,
    /// Up arrow (`↑` or `^`).
    pub arrow_up: &'static str,
    /// Right arrow (`→` or `>`).
    pub arrow_right: &'static str,
    /// Down arrow (`↓` or `v`).
    pub arrow_down: &'static str,
    /// Filled progress bar cell (`█` or `#`).
    pub bar_filled: &'static str,
    /// Empty progress bar cell (`░` or `.`).
    pub bar_empty: &'static str,
    /// Eight sparkline levels (`▁▂▃▄▅▆▇█` or `12345678`).
    pub sparkline: [&'static str; 8],
    /// Middle dot separator (`·` or `.`).
    pub mid_dot: &'static str,
    /// Title ellipsis (`…` or `~`).
    pub ellipsis: &'static str,
    /// Em dash (`—` or `-`).
    pub em_dash: &'static str,
    /// En dash (`–` or `-`).
    pub en_dash: &'static str,
    /// Dimension cross (`×` or `x`).
    pub times: &'static str,
    /// Right single quote (`’` or `'`).
    pub apostrophe: &'static str,
}

impl ChromeGlyphs {
    /// Returns Unicode box/UI glyphs when `ambiguous_wide == false`, or strict single-cell ASCII
    /// substitutions when `ambiguous_wide == true`.
    pub const fn new(ambiguous_wide: bool) -> Self {
        if ambiguous_wide {
            Self::ASCII
        } else {
            Self::UNICODE
        }
    }

    /// Standard single-cell Unicode chrome glyphs (`docs/design.md`).
    pub const UNICODE: Self = Self {
        pass: "\u{2713}",         // ✓
        fail: "\u{2717}",         // ✗
        pending: "\u{25CB}",      // ○
        h_rule: "\u{2500}",       // ─
        h_heavy: "\u{2501}",      // ━
        v_rule: "\u{2502}",       // │
        top_left: "\u{256D}",     // ╭
        top_right: "\u{256E}",    // ╮
        bottom_left: "\u{2570}",  // ╰
        bottom_right: "\u{256F}", // ╯
        tee_left: "\u{251C}",     // ├
        tee_right: "\u{2524}",    // ┤
        tee_top: "\u{252C}",      // ┬
        tee_bottom: "\u{2534}",   // ┴
        cursor: "\u{25B8}",       // ▸
        page_up: "\u{25B2}",      // ▲
        page_down: "\u{25BC}",    // ▼
        caret: "\u{258F}",        // ▏
        arrow_left: "\u{2190}",   // ←
        arrow_up: "\u{2191}",     // ↑
        arrow_right: "\u{2192}",  // →
        arrow_down: "\u{2193}",   // ↓
        bar_filled: "\u{2588}",   // █
        bar_empty: "\u{2591}",    // ░
        sparkline: [
            "\u{2581}", "\u{2582}", "\u{2583}", "\u{2584}", "\u{2585}", "\u{2586}", "\u{2587}",
            "\u{2588}",
        ],
        mid_dot: "\u{00B7}",    // ·
        ellipsis: "\u{2026}",   // …
        em_dash: "\u{2014}",    // —
        en_dash: "\u{2013}",    // –
        times: "\u{00D7}",      // ×
        apostrophe: "\u{2019}", // ’
    };

    /// Single-cell ASCII equivalents for ambiguous-wide terminal hosts.
    pub const ASCII: Self = Self {
        pass: "+",
        fail: "!",
        pending: "o",
        h_rule: "-",
        h_heavy: "=",
        v_rule: "|",
        top_left: "+",
        top_right: "+",
        bottom_left: "+",
        bottom_right: "+",
        tee_left: "+",
        tee_right: "+",
        tee_top: "+",
        tee_bottom: "+",
        cursor: ">",
        page_up: "^",
        page_down: "v",
        caret: "|",
        arrow_left: "<",
        arrow_up: "^",
        arrow_right: ">",
        arrow_down: "v",
        bar_filled: "#",
        bar_empty: ".",
        sparkline: ["1", "2", "3", "4", "5", "6", "7", "8"],
        mid_dot: ".",
        ellipsis: "~",
        em_dash: "-",
        en_dash: "-",
        times: "x",
        apostrophe: "'",
    };

    /// Replaces UI punctuation chrome (`·`, `…`, `—`, `–`, `×`, `’`) in a **Riposte-generated UI
    /// chrome string** when ambiguous-wide ASCII mode is active.
    ///
    /// NEVER call this on external user text (PR titles, authors, branch names, statuses, hold
    /// text, or history summaries) — user text must remain verbatim and be measured with
    /// [`Theme::display_width`] (`width_cjk` when `ambiguous_wide == true`).
    pub fn sanitize_chrome_text(&self, text: &str) -> String {
        if self.mid_dot == "\u{00B7}" {
            return text.to_owned();
        }
        text.replace('\u{00B7}', self.mid_dot)
            .replace('\u{2026}', self.ellipsis)
            .replace('\u{2014}', self.em_dash)
            .replace('\u{2013}', self.en_dash)
            .replace('\u{00D7}', self.times)
            .replace('\u{2019}', self.apostrophe)
    }
}

// ---------------------------------------------------------------------------
// Semantic roles, modes, and WCAG 2.2 luminance / contrast math
// ---------------------------------------------------------------------------

/// The 9 semantic foreground roles defined in `docs/design.md#theme-and-contrast`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ThemeRole {
    /// Attention count, `Needs you` heading, and pinned `finish = "auto"` warning ONLY.
    NeedsYou = 0,
    /// Coding agent provider names (`Claude`, `Antigravity`, `Codex`, `Grok`).
    Agent = 1,
    /// Your own PR numbers / identity.
    Yours = 2,
    /// Teammate author names.
    Others = 3,
    /// Passing checks, filled progress bars, and positive trends.
    Good = 4,
    /// Failures, overdue badges, and reload/auth errors.
    Bad = 5,
    /// Ages, quiet metadata, role labels, and waiting sentences.
    Quiet = 6,
    /// Primary titles and body copy.
    Text = 7,
    /// Borders, dividers, and decorative rules.
    Lines = 8,
}

impl ThemeRole {
    /// All 9 semantic roles in canonical table order.
    pub const ALL: [Self; 9] = [
        Self::NeedsYou,
        Self::Agent,
        Self::Yours,
        Self::Others,
        Self::Good,
        Self::Bad,
        Self::Quiet,
        Self::Text,
        Self::Lines,
    ];

    const fn index(self) -> usize {
        self as usize
    }
}

/// Active resolved theme depth and polarity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    /// 24-bit sRGB palette on a dark terminal background.
    TrueColorDark,
    /// 24-bit sRGB palette on a light terminal background.
    TrueColorLight,
    /// 256-color indexed palette on a dark terminal background.
    Indexed256Dark,
    /// 256-color indexed palette on a light terminal background.
    Indexed256Light,
    /// Verified 16-color ANSI palette on a dark terminal background.
    Ansi16Dark,
    /// Verified 16-color ANSI palette on a light terminal background.
    Ansi16Light,
    /// Explicit `NO_COLOR` mode (unset foreground and background, non-color cues only).
    NoColor,
    /// Native plain fallback when background or palette is unknown or fails contrast verification.
    NativePlain,
}

impl ThemeMode {
    /// Returns `true` when foreground and background colors are intentionally left unset.
    pub const fn is_uncolored(self) -> bool {
        matches!(self, Self::NoColor | Self::NativePlain)
    }
}

/// Exact dark RGB palette from `docs/design.md#theme-and-contrast`.
pub const DARK_RGB_TABLE: [RgbColor; 9] = [
    RgbColor::new(0xFF, 0xD2, 0x70), // NeedsYou  #FFD270
    RgbColor::new(0x98, 0xBE, 0xFF), // Agent     #98BEFF
    RgbColor::new(0x68, 0xDB, 0xDE), // Yours     #68DBDE
    RgbColor::new(0xFC, 0xA5, 0xDD), // Others    #FCA5DD
    RgbColor::new(0x76, 0xD8, 0x9B), // Good      #76D89B
    RgbColor::new(0xFF, 0x92, 0x8D), // Bad       #FF928D
    RgbColor::new(0xB5, 0xBD, 0xCA), // Quiet     #B5BDCA
    RgbColor::new(0xEB, 0xED, 0xF2), // Text      #EBEDF2
    RgbColor::new(0xA3, 0xAC, 0xBA), // Lines     #A3ACBA
];

/// Exact light RGB palette from `docs/design.md#theme-and-contrast`.
pub const LIGHT_RGB_TABLE: [RgbColor; 9] = [
    RgbColor::new(0x78, 0x50, 0x00), // NeedsYou  #785000
    RgbColor::new(0x23, 0x4F, 0x9F), // Agent     #234F9F
    RgbColor::new(0x00, 0x5E, 0x67), // Yours     #005E67
    RgbColor::new(0x90, 0x20, 0x5F), // Others    #90205F
    RgbColor::new(0x13, 0x63, 0x39), // Good      #136339
    RgbColor::new(0xAD, 0x22, 0x1D), // Bad       #AD221D
    RgbColor::new(0x51, 0x5A, 0x67), // Quiet     #515A67
    RgbColor::new(0x1C, 0x20, 0x28), // Text      #1C2028
    RgbColor::new(0x59, 0x60, 0x6C), // Lines     #59606C
];

/// Exact dark 256-color table from `docs/design.md#theme-and-contrast`.
pub const DARK_256_TABLE: [u8; 9] = [221, 111, 80, 218, 114, 210, 250, 255, 247];

/// Exact light 256-color table from `docs/design.md#theme-and-contrast`.
pub const LIGHT_256_TABLE: [u8; 9] = [94, 25, 23, 125, 22, 124, 240, 235, 241];

/// Exact dark ANSI 16 table from `docs/design.md#theme-and-contrast`.
pub const DARK_ANSI16_TABLE: [u8; 9] = [11, 15, 14, 7, 10, 15, 7, 15, 7];

/// Exact light ANSI 16 table from `docs/design.md#theme-and-contrast`.
pub const LIGHT_ANSI16_TABLE: [u8; 9] = [0, 4, 0, 0, 0, 0, 0, 0, 0];

/// Computes WCAG 2.2 relative luminance (`0.0` black ..= `1.0` white) matching
/// `docs/design.md#verified-minima`.
pub fn relative_luminance(rgb: RgbColor) -> f64 {
    fn linearize(channel: u8) -> f64 {
        let c = f64::from(channel) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    let r = linearize(rgb.r);
    let g = linearize(rgb.g);
    let b = linearize(rgb.b);
    0.0722f64.mul_add(b, 0.7152f64.mul_add(g, 0.2126 * r))
}

/// Computes the WCAG 2.2 contrast ratio `(max(Y1, Y2) + 0.05) / (min(Y1, Y2) + 0.05)`.
pub fn wcag_contrast_ratio(fg: RgbColor, bg: RgbColor) -> f64 {
    let fg_lum = relative_luminance(fg);
    let bg_lum = relative_luminance(bg);
    (fg_lum.max(bg_lum) + 0.05) / (fg_lum.min(bg_lum) + 0.05)
}

/// Decodes an xterm 256-color index (`0..=255`) into 8-bit sRGB per `docs/design.md#verified-minima`.
pub const fn indexed256_to_rgb(index: u8, ansi16_palette: &[RgbColor; 16]) -> RgbColor {
    const CUBE_LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];

    if index < 16 {
        return ansi16_palette[index as usize];
    }
    if index <= 231 {
        let offset = index - 16;
        let r = CUBE_LEVELS[(offset / 36) as usize];
        let g = CUBE_LEVELS[((offset % 36) / 6) as usize];
        let b = CUBE_LEVELS[(offset % 6) as usize];
        return RgbColor::new(r, g, b);
    }
    let gray = 8 + 10 * (index - 232);
    RgbColor::new(gray, gray, gray)
}

/// Computes the truecolor selected-row background tint per encoded sRGB byte:
/// `floor((92 * background + 8 * text + 50) / 100)`.
pub const fn compute_selected_tint(background: RgbColor, text: RgbColor) -> RgbColor {
    #[allow(clippy::cast_possible_truncation)]
    const fn blend(bg: u8, fg: u8) -> u8 {
        let num = 92u16 * (bg as u16) + 8u16 * (fg as u16) + 50;
        let res = num / 100;
        if res > 255 { 255 } else { res as u8 }
    }

    RgbColor::new(
        blend(background.r, text.r),
        blend(background.g, text.g),
        blend(background.b, text.b),
    )
}

/// Inputs governing runtime theme resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeInput {
    /// Probed terminal and host capabilities from `riposte-app::host`.
    pub capabilities: HostCapabilities,
    /// Whether `Modifier::BOLD` brightens ANSI colors `0..=7`.
    /// `None` (unknown) is conservatively treated as `true`, replacing `BOLD` on indices `0..=7`
    /// with `UNDERLINED`.
    pub bold_brightens_ansi: Option<bool>,
    /// Verified ANSI 16 palette colors when known. When `None` on an `Ansi16` terminal, the
    /// palette is unverified and resolution falls back to [`ThemeMode::NativePlain`].
    pub ansi16_palette: Option<[RgbColor; 16]>,
    /// Whether ambiguous-width Unicode characters render 2 cells wide (enables ASCII chrome).
    pub ambiguous_wide: bool,
    /// Whether fixed 2-cell UI emojis are enabled (`[look].emoji` intersected with host support).
    pub emoji: bool,
}

/// Detects whether the terminal host should use ambiguous-wide ASCII UI chrome and CJK width
/// measurement from environment variables (`RIPOSTE_AMBIGUOUS_WIDE`, `LC_ALL`, `LC_CTYPE`, `LANG`).
///
/// Precedence:
/// 1. `RIPOSTE_AMBIGUOUS_WIDE` set to `1` or `true` (case-insensitive) enables ambiguous-wide mode.
/// 2. `RIPOSTE_AMBIGUOUS_WIDE` set to `0` or `false` (case-insensitive) disables it, overriding
///    any East Asian locale.
/// 3. Otherwise, the first non-empty variable in POSIX locale priority (`LC_ALL`, `LC_CTYPE`,
///    `LANG`) starting with `ja_`, `ko_`, or `zh_` (case-insensitive) enables ambiguous-wide mode.
pub fn detect_ambiguous_wide_with_env<F>(mut get_var: F) -> bool
where
    F: FnMut(&str) -> Option<String>,
{
    if let Some(raw) = get_var("RIPOSTE_AMBIGUOUS_WIDE") {
        let trimmed = raw.trim().to_ascii_lowercase();
        match trimmed.as_str() {
            "1" | "true" => return true,
            "0" | "false" => return false,
            _ => {}
        }
    }

    for key in ["LC_ALL", "LC_CTYPE", "LANG"] {
        if let Some(val) = get_var(key) {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            return lower.starts_with("ja_")
                || lower.starts_with("ko_")
                || lower.starts_with("zh_");
        }
    }

    false
}

/// Detects ambiguous-wide mode from the live process environment.
pub fn detect_ambiguous_wide_from_env() -> bool {
    detect_ambiguous_wide_with_env(|key| std::env::var(key).ok())
}

impl ThemeInput {
    /// Builds a pure [`ThemeInput`] from probed [`HostCapabilities`] and `[look].emoji` with
    /// `ambiguous_wide = false`.
    pub const fn from_capabilities(capabilities: HostCapabilities, emoji: bool) -> Self {
        Self {
            capabilities,
            bold_brightens_ansi: None,
            ansi16_palette: None,
            ambiguous_wide: false,
            emoji,
        }
    }

    /// Builds a [`ThemeInput`] from probed [`HostCapabilities`], `[look].emoji`, and the live
    /// environment/locale ambiguous-wide detection (`RIPOSTE_AMBIGUOUS_WIDE`, `LC_ALL`,
    /// `LC_CTYPE`, `LANG`).
    pub fn from_capabilities_with_env(capabilities: HostCapabilities, emoji: bool) -> Self {
        Self {
            capabilities,
            bold_brightens_ansi: None,
            ansi16_palette: None,
            ambiguous_wide: detect_ambiguous_wide_from_env(),
            emoji,
        }
    }

    /// Overrides `ambiguous_wide` on this [`ThemeInput`].
    #[must_use]
    pub const fn with_ambiguous_wide(mut self, ambiguous_wide: bool) -> Self {
        self.ambiguous_wide = ambiguous_wide;
        self
    }
}

/// Resolved accessible dashboard theme mapping all 9 semantic roles to Ratatui [`Style`]s.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    mode: ThemeMode,
    role_styles: [Style; 9],
    role_rgbs: [Option<RgbColor>; 9],
    background_rgb: Option<RgbColor>,
    selected_bg: Option<Color>,
    selected_bg_rgb: Option<RgbColor>,
    cursor_reversed: bool,
    avoid_bold_on_ansi_low: bool,
    ansi16_palette: Option<[RgbColor; 16]>,
    emoji: bool,
    ambiguous_wide: bool,
    glyphs: ChromeGlyphs,
}

#[derive(Clone, Copy)]
struct ResolveFlags {
    emoji: bool,
    ambiguous_wide: bool,
    avoid_bold_on_ansi_low: bool,
}

impl Theme {
    /// Resolves the highest-contrast accessible [`Theme`] permitted by `input` according to
    /// `docs/design.md#theme-and-contrast` and `docs/design.md#verified-minima`.
    pub fn resolve(input: &ThemeInput) -> Self {
        let glyphs = ChromeGlyphs::new(input.ambiguous_wide);
        let flags = ResolveFlags {
            emoji: input.emoji,
            ambiguous_wide: input.ambiguous_wide,
            avoid_bold_on_ansi_low: input.bold_brightens_ansi.unwrap_or(true),
        };

        // 1. Honor NO_COLOR unconditionally first.
        if input.capabilities.no_color || input.capabilities.color_depth == ColorDepth::NoColor {
            return Self::uncolored(ThemeMode::NoColor, flags, &glyphs);
        }

        // 2. Require a known background RGB for any colored depth; otherwise native plain mode.
        let background = match input.capabilities.appearance {
            TerminalAppearance::Dark { background } | TerminalAppearance::Light { background } => {
                background
            }
            TerminalAppearance::Unknown => {
                return Self::uncolored(ThemeMode::NativePlain, flags, &glyphs);
            }
        };

        // Choose polarity with higher black/white contrast (white wins ties).
        let is_dark = background.is_dark();

        match input.capabilities.color_depth {
            ColorDepth::TrueColor => Self::resolve_truecolor(background, is_dark, flags, &glyphs),
            ColorDepth::Ansi256 => Self::resolve_indexed256(background, is_dark, flags, &glyphs),
            ColorDepth::Ansi16 => {
                let Some(palette) = input.ansi16_palette else {
                    // Unprobed ANSI terminal palette cannot be verified -> NativePlain fallback.
                    return Self::uncolored(ThemeMode::NativePlain, flags, &glyphs);
                };
                Self::resolve_ansi16(background, is_dark, palette, flags, &glyphs)
            }
            ColorDepth::NoColor => Self::uncolored(ThemeMode::NoColor, flags, &glyphs),
        }
    }

    fn resolve_truecolor(
        background: RgbColor,
        is_dark: bool,
        flags: ResolveFlags,
        glyphs: &ChromeGlyphs,
    ) -> Self {
        let table = if is_dark {
            &DARK_RGB_TABLE
        } else {
            &LIGHT_RGB_TABLE
        };
        let text_rgb = table[ThemeRole::Text.index()];
        let bw_best = best_bw_rgb(background);

        let mut role_styles = [Style::default(); 9];
        let mut role_rgbs = [None; 9];

        for role in ThemeRole::ALL {
            let idx = role.index();
            let chosen = pick_passing_rgb(table[idx], text_rgb, bw_best, background);
            let Some(rgb) = chosen else {
                return Self::uncolored(ThemeMode::NativePlain, flags, glyphs);
            };
            role_rgbs[idx] = Some(rgb);
            role_styles[idx] = Style::default().fg(Color::Rgb(rgb.r, rgb.g, rgb.b));
        }

        // Compute truecolor selected-row tint and drop it if ANY resolved semantic role falls
        // below 4.5:1 against the tinted background.
        let resolved_text_rgb = role_rgbs[ThemeRole::Text.index()].unwrap_or(text_rgb);
        let tint = compute_selected_tint(background, resolved_text_rgb);
        let tint_valid = role_rgbs
            .iter()
            .flatten()
            .all(|fg| wcag_contrast_ratio(*fg, tint) >= MIN_SELECTED_CONTRAST);

        let (selected_bg, selected_bg_rgb, cursor_reversed) = if tint_valid {
            (Some(Color::Rgb(tint.r, tint.g, tint.b)), Some(tint), false)
        } else {
            (None, None, true)
        };

        Self {
            mode: if is_dark {
                ThemeMode::TrueColorDark
            } else {
                ThemeMode::TrueColorLight
            },
            role_styles,
            role_rgbs,
            background_rgb: Some(background),
            selected_bg,
            selected_bg_rgb,
            cursor_reversed,
            avoid_bold_on_ansi_low: flags.avoid_bold_on_ansi_low,
            ansi16_palette: None,
            emoji: flags.emoji,
            ambiguous_wide: flags.ambiguous_wide,
            glyphs: *glyphs,
        }
    }

    fn resolve_indexed256(
        background: RgbColor,
        is_dark: bool,
        flags: ResolveFlags,
        glyphs: &ChromeGlyphs,
    ) -> Self {
        let table = if is_dark {
            &DARK_256_TABLE
        } else {
            &LIGHT_256_TABLE
        };
        let text_idx = table[ThemeRole::Text.index()];
        let bw_best_idx = if wcag_contrast_ratio(RGB_WHITE, background)
            >= wcag_contrast_ratio(RGB_BLACK, background)
        {
            231u8 // #FFFFFF in 6x6x6 cube
        } else {
            16u8 // #000000 in 6x6x6 cube
        };

        let mut role_styles = [Style::default(); 9];
        let mut role_rgbs = [None; 9];

        for role in ThemeRole::ALL {
            let idx = role.index();
            let candidates = [table[idx], text_idx, bw_best_idx];
            let chosen = candidates.into_iter().find_map(|code| {
                let rgb = indexed256_to_rgb(code, &REFERENCE_ANSI16_PALETTE);
                (wcag_contrast_ratio(rgb, background) >= MIN_NORMAL_CONTRAST).then_some((code, rgb))
            });
            let Some((code, rgb)) = chosen else {
                return Self::uncolored(ThemeMode::NativePlain, flags, glyphs);
            };
            role_rgbs[idx] = Some(rgb);
            role_styles[idx] = Style::default().fg(Color::Indexed(code));
        }

        Self {
            mode: if is_dark {
                ThemeMode::Indexed256Dark
            } else {
                ThemeMode::Indexed256Light
            },
            role_styles,
            role_rgbs,
            background_rgb: Some(background),
            selected_bg: None,
            selected_bg_rgb: None,
            cursor_reversed: true,
            avoid_bold_on_ansi_low: flags.avoid_bold_on_ansi_low,
            ansi16_palette: None,
            emoji: flags.emoji,
            ambiguous_wide: flags.ambiguous_wide,
            glyphs: *glyphs,
        }
    }

    fn resolve_ansi16(
        background: RgbColor,
        is_dark: bool,
        palette: [RgbColor; 16],
        flags: ResolveFlags,
        glyphs: &ChromeGlyphs,
    ) -> Self {
        let table = if is_dark {
            &DARK_ANSI16_TABLE
        } else {
            &LIGHT_ANSI16_TABLE
        };
        let text_idx = table[ThemeRole::Text.index()];
        let bw_best_idx = if wcag_contrast_ratio(palette[15], background)
            >= wcag_contrast_ratio(palette[0], background)
        {
            15u8
        } else {
            0u8
        };

        let mut role_styles = [Style::default(); 9];
        let mut role_rgbs = [None; 9];

        for role in ThemeRole::ALL {
            let idx = role.index();
            let candidates = [table[idx], text_idx, bw_best_idx];
            let chosen = candidates.into_iter().find_map(|code| {
                let rgb = palette[usize::from(code)];
                (wcag_contrast_ratio(rgb, background) >= MIN_NORMAL_CONTRAST).then_some((code, rgb))
            });
            let Some((code, rgb)) = chosen else {
                return Self::uncolored(ThemeMode::NativePlain, flags, glyphs);
            };
            role_rgbs[idx] = Some(rgb);
            role_styles[idx] = Style::default().fg(Color::Indexed(code));
        }

        Self {
            mode: if is_dark {
                ThemeMode::Ansi16Dark
            } else {
                ThemeMode::Ansi16Light
            },
            role_styles,
            role_rgbs,
            background_rgb: Some(background),
            selected_bg: None,
            selected_bg_rgb: None,
            cursor_reversed: true,
            avoid_bold_on_ansi_low: flags.avoid_bold_on_ansi_low,
            ansi16_palette: Some(palette),
            emoji: flags.emoji,
            ambiguous_wide: flags.ambiguous_wide,
            glyphs: *glyphs,
        }
    }

    fn uncolored(mode: ThemeMode, flags: ResolveFlags, glyphs: &ChromeGlyphs) -> Self {
        // Non-color cues from `docs/design.md#theme-and-contrast`:
        // - NeedsYou / Agent / Good / Bad -> BOLD
        // - Yours -> UNDERLINED (for your PR number)
        // - Lines -> DIM (rules ONLY, never text/readiness/cursor)
        // - Others / Quiet / Text -> plain
        let mut role_styles = [Style::default(); 9];
        role_styles[ThemeRole::NeedsYou.index()] = Style::default().add_modifier(Modifier::BOLD);
        role_styles[ThemeRole::Agent.index()] = Style::default().add_modifier(Modifier::BOLD);
        role_styles[ThemeRole::Yours.index()] = Style::default().add_modifier(Modifier::UNDERLINED);
        role_styles[ThemeRole::Others.index()] = Style::default();
        role_styles[ThemeRole::Good.index()] = Style::default().add_modifier(Modifier::BOLD);
        role_styles[ThemeRole::Bad.index()] = Style::default().add_modifier(Modifier::BOLD);
        role_styles[ThemeRole::Quiet.index()] = Style::default();
        role_styles[ThemeRole::Text.index()] = Style::default();
        role_styles[ThemeRole::Lines.index()] = Style::default().add_modifier(Modifier::DIM);

        Self {
            mode,
            role_styles,
            role_rgbs: [None; 9],
            background_rgb: None,
            selected_bg: None,
            selected_bg_rgb: None,
            cursor_reversed: true,
            avoid_bold_on_ansi_low: flags.avoid_bold_on_ansi_low,
            ansi16_palette: None,
            emoji: flags.emoji,
            ambiguous_wide: flags.ambiguous_wide,
            glyphs: *glyphs,
        }
    }

    /// Returns the resolved [`ThemeMode`].
    pub const fn mode(&self) -> ThemeMode {
        self.mode
    }

    /// Returns the selected-row tint color when truecolor tint verification succeeded (`None` on
    /// rejected tint, lower color depths, `NO_COLOR`, or `NativePlain`).
    pub const fn selected_bg(&self) -> Option<Color> {
        self.selected_bg
    }

    /// Returns the selected-row tint RGB value, if active.
    pub const fn selected_bg_rgb(&self) -> Option<RgbColor> {
        self.selected_bg_rgb
    }

    /// Returns the probed terminal background RGB value, if known.
    pub const fn background_rgb(&self) -> Option<RgbColor> {
        self.background_rgb
    }

    /// Returns `true` when selection uses cursor-only `REVERSED` instead of row background tinting.
    pub const fn uses_cursor_reversed(&self) -> bool {
        self.cursor_reversed
    }

    /// Returns `true` when `Modifier::BOLD` on ANSI indices `0..=7` is replaced with `UNDERLINED`.
    pub const fn avoids_bold_on_ansi_low(&self) -> bool {
        self.avoid_bold_on_ansi_low
    }

    /// Returns `true` when fixed 2-cell UI emojis are enabled.
    pub const fn emoji_enabled(&self) -> bool {
        self.emoji
    }

    /// Returns `true` when ambiguous-wide ASCII chrome substitutions are enabled.
    pub const fn ambiguous_wide(&self) -> bool {
        self.ambiguous_wide
    }

    /// Returns the active [`ChromeGlyphs`] set.
    pub const fn glyphs(&self) -> &ChromeGlyphs {
        &self.glyphs
    }

    /// Measures display width in terminal cells using narrow or ambiguous-wide CJK mode.
    pub fn display_width(&self, text: &str) -> usize {
        if self.ambiguous_wide {
            UnicodeWidthStr::width_cjk(text)
        } else {
            UnicodeWidthStr::width(text)
        }
    }

    /// Returns `"{glyph} "` when emojis are enabled, or `""` when disabled (dropping glyph and
    /// trailing space cleanly per `docs/design.md#fixed-emoji-vocabulary`).
    pub fn emoji_prefix(&self, glyph: &'static str) -> String {
        if self.emoji {
            format!("{glyph} ")
        } else {
            String::new()
        }
    }

    /// Sanitizes any [`Style`] before drawing:
    /// - If ANSI bold brightening is enabled or unknown (`avoid_bold_on_ansi_low`), replaces
    ///   `Modifier::BOLD` with `Modifier::UNDERLINED` whenever `fg` is an ANSI index `0..=7`.
    pub fn sanitize_style(&self, mut style: Style) -> Style {
        if self.avoid_bold_on_ansi_low
            && is_ansi_low_color(style.fg)
            && style.add_modifier.contains(Modifier::BOLD)
        {
            style.add_modifier.remove(Modifier::BOLD);
            style.add_modifier.insert(Modifier::UNDERLINED);
        }
        style
    }

    /// Returns the resolved normal [`Style`] for `role`.
    pub fn style(&self, role: ThemeRole) -> Style {
        self.sanitize_style(self.role_styles[role.index()])
    }

    /// Returns the resolved [`Style`] for `role` with `BOLD` applied (automatically swapped to
    /// `UNDERLINED` on ANSI indices `0..=7` when bold brightening is enabled or unknown).
    pub fn bold(&self, role: ThemeRole) -> Style {
        let base = self.role_styles[role.index()].add_modifier(Modifier::BOLD);
        self.sanitize_style(base)
    }

    /// Returns the resolved [`Style`] for `role` with `UNDERLINED` applied.
    pub fn underlined(&self, role: ThemeRole) -> Style {
        let base = self.role_styles[role.index()].add_modifier(Modifier::UNDERLINED);
        self.sanitize_style(base)
    }

    /// Returns the resolved [`Style`] for `role` inside a selected row (applying `selected_bg`
    /// only when truecolor tint verification succeeded).
    pub fn selected_style(&self, role: ThemeRole) -> Style {
        let mut s = self.style(role);
        if let Some(bg) = self.selected_bg {
            s = s.bg(bg);
        }
        s
    }

    /// Returns the resolved bold [`Style`] for `role` inside a selected row (used for selected PR
    /// titles, sanitized against ANSI bold brightening).
    pub fn selected_bold(&self, role: ThemeRole) -> Style {
        let mut s = self.bold(role);
        if let Some(bg) = self.selected_bg {
            s = s.bg(bg);
        }
        s
    }

    /// Returns the exact [`Style`] for the single selection cursor cell (`▸` or `>`).
    ///
    /// Applies `REVERSED` ONLY to the cursor cell when no row tint is active (lower depths,
    /// unknown background, `NO_COLOR`, `NativePlain`, or rejected tint); NEVER reverses an entire
    /// row or dialog.
    pub fn cursor_style(&self) -> Style {
        if self.cursor_reversed {
            let mut base = self.style(ThemeRole::Text);
            // Never apply DIM to the cursor.
            base.add_modifier.remove(Modifier::DIM);
            base.add_modifier(Modifier::REVERSED)
        } else {
            self.selected_style(ThemeRole::Text)
        }
    }

    /// Returns the resolved foreground sRGB color for `role`, if this theme is colored.
    pub const fn role_rgb(&self, role: ThemeRole) -> Option<RgbColor> {
        self.role_rgbs[role.index()]
    }

    /// Computes the effective rendered foreground sRGB color of a finalized [`Style`], explicitly
    /// modeling terminal bold-to-bright remapping (`idx -> idx + 8` when `bold_brightens_ansi` is
    /// `true` and `Modifier::BOLD` is set on ANSI `0..=7`).
    ///
    /// Used by automated contrast verification tests to check final drawn styles under both
    /// `bold_brightens_ansi = true` and `false`.
    pub fn effective_fg_rgb_for_style(
        &self,
        style: Style,
        terminal_bold_brightens_ansi: bool,
    ) -> Option<RgbColor> {
        let fg = style.fg?;
        match fg {
            Color::Rgb(r, g, b) => Some(RgbColor::new(r, g, b)),
            Color::Indexed(code) => {
                let effective_code = if terminal_bold_brightens_ansi
                    && code < 8
                    && style.add_modifier.contains(Modifier::BOLD)
                {
                    code + 8
                } else {
                    code
                };
                let palette = self
                    .ansi16_palette
                    .as_ref()
                    .unwrap_or(&REFERENCE_ANSI16_PALETTE);
                Some(indexed256_to_rgb(effective_code, palette))
            }
            _ => None,
        }
    }
}

const fn is_ansi_low_color(color: Option<Color>) -> bool {
    matches!(
        color,
        Some(
            Color::Indexed(0..=7)
                | Color::Black
                | Color::Red
                | Color::Green
                | Color::Yellow
                | Color::Blue
                | Color::Magenta
                | Color::Cyan
                | Color::Gray
        )
    )
}

fn best_bw_rgb(bg: RgbColor) -> RgbColor {
    if wcag_contrast_ratio(RGB_WHITE, bg) >= wcag_contrast_ratio(RGB_BLACK, bg) {
        RGB_WHITE
    } else {
        RGB_BLACK
    }
}

fn pick_passing_rgb(
    primary: RgbColor,
    text: RgbColor,
    bw_best: RgbColor,
    bg: RgbColor,
) -> Option<RgbColor> {
    [primary, text, bw_best]
        .into_iter()
        .find(|candidate| wcag_contrast_ratio(*candidate, bg) >= MIN_NORMAL_CONTRAST)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps_with(
        depth: ColorDepth,
        appearance: TerminalAppearance,
        no_color: bool,
    ) -> HostCapabilities {
        HostCapabilities {
            appearance,
            color_depth: depth,
            no_color,
            ..HostCapabilities::default()
        }
    }

    #[test]
    fn all_rgb_dark_and_light_reference_backgrounds_meet_wcag_minima() {
        for (name, bg) in DARK_REFERENCE_BACKGROUNDS {
            let input = ThemeInput {
                capabilities: caps_with(
                    ColorDepth::TrueColor,
                    TerminalAppearance::Dark { background: bg },
                    false,
                ),
                bold_brightens_ansi: Some(false),
                ansi16_palette: None,
                ambiguous_wide: false,
                emoji: true,
            };
            let theme = Theme::resolve(&input);
            assert_eq!(theme.mode(), ThemeMode::TrueColorDark, "{name}");
            let tint = theme
                .selected_bg_rgb()
                .expect("reference dark background must accept selected tint");
            assert!(!theme.uses_cursor_reversed());

            for role in ThemeRole::ALL {
                let fg = theme.role_rgb(role).expect("colored role");
                let normal = wcag_contrast_ratio(fg, bg);
                let selected = wcag_contrast_ratio(fg, tint);
                assert!(
                    normal >= MIN_NORMAL_CONTRAST,
                    "dark RGB {name} role {role:?} normal contrast {normal:.3} < 5.0"
                );
                assert!(
                    selected >= MIN_SELECTED_CONTRAST,
                    "dark RGB {name} role {role:?} selected contrast {selected:.3} < 4.5"
                );
            }
        }

        for (name, bg) in LIGHT_REFERENCE_BACKGROUNDS {
            let input = ThemeInput {
                capabilities: caps_with(
                    ColorDepth::TrueColor,
                    TerminalAppearance::Light { background: bg },
                    false,
                ),
                bold_brightens_ansi: Some(false),
                ansi16_palette: None,
                ambiguous_wide: false,
                emoji: true,
            };
            let theme = Theme::resolve(&input);
            assert_eq!(theme.mode(), ThemeMode::TrueColorLight, "{name}");
            let tint = theme
                .selected_bg_rgb()
                .expect("reference light background must accept selected tint");
            assert!(!theme.uses_cursor_reversed());

            for role in ThemeRole::ALL {
                let fg = theme.role_rgb(role).expect("colored role");
                let normal = wcag_contrast_ratio(fg, bg);
                let selected = wcag_contrast_ratio(fg, tint);
                assert!(
                    normal >= MIN_NORMAL_CONTRAST,
                    "light RGB {name} role {role:?} normal contrast {normal:.3} < 5.0"
                );
                assert!(
                    selected >= MIN_SELECTED_CONTRAST,
                    "light RGB {name} role {role:?} selected contrast {selected:.3} < 4.5"
                );
            }
        }
    }

    #[test]
    fn all_256_color_dark_and_light_reference_backgrounds_meet_wcag_minima() {
        for (is_dark, backgrounds) in [
            (true, DARK_REFERENCE_BACKGROUNDS),
            (false, LIGHT_REFERENCE_BACKGROUNDS),
        ] {
            for (name, bg) in backgrounds {
                let appearance = if is_dark {
                    TerminalAppearance::Dark { background: bg }
                } else {
                    TerminalAppearance::Light { background: bg }
                };
                let input = ThemeInput {
                    capabilities: caps_with(ColorDepth::Ansi256, appearance, false),
                    bold_brightens_ansi: Some(false),
                    ansi16_palette: None,
                    ambiguous_wide: false,
                    emoji: true,
                };
                let theme = Theme::resolve(&input);
                assert_eq!(
                    theme.mode(),
                    if is_dark {
                        ThemeMode::Indexed256Dark
                    } else {
                        ThemeMode::Indexed256Light
                    },
                    "{name}"
                );
                assert!(theme.selected_bg().is_none(), "256-color never tints rows");
                assert!(theme.uses_cursor_reversed());

                for role in ThemeRole::ALL {
                    let fg = theme.role_rgb(role).expect("256 role has RGB");
                    let ratio = wcag_contrast_ratio(fg, bg);
                    assert!(
                        ratio >= MIN_NORMAL_CONTRAST,
                        "256 {name} role {role:?} contrast {ratio:.3} < 5.0"
                    );
                }
            }
        }
    }

    #[test]
    fn all_ansi16_reference_backgrounds_meet_wcag_for_both_bold_brighten_settings() {
        for bold_brightens in [true, false] {
            for (is_dark, backgrounds) in [
                (true, DARK_REFERENCE_BACKGROUNDS),
                (false, LIGHT_REFERENCE_BACKGROUNDS),
            ] {
                for (name, bg) in backgrounds {
                    let appearance = if is_dark {
                        TerminalAppearance::Dark { background: bg }
                    } else {
                        TerminalAppearance::Light { background: bg }
                    };
                    let input = ThemeInput {
                        capabilities: caps_with(ColorDepth::Ansi16, appearance, false),
                        bold_brightens_ansi: Some(bold_brightens),
                        ansi16_palette: Some(REFERENCE_ANSI16_PALETTE),
                        ambiguous_wide: false,
                        emoji: true,
                    };
                    let theme = Theme::resolve(&input);
                    assert_eq!(
                        theme.mode(),
                        if is_dark {
                            ThemeMode::Ansi16Dark
                        } else {
                            ThemeMode::Ansi16Light
                        }
                    );
                    assert!(theme.selected_bg().is_none());
                    assert!(theme.uses_cursor_reversed());

                    for role in ThemeRole::ALL {
                        for final_style in [
                            theme.style(role),
                            theme.bold(role),
                            theme.selected_style(role),
                            theme.selected_bold(role),
                        ] {
                            let eff_fg = theme
                                .effective_fg_rgb_for_style(final_style, bold_brightens)
                                .expect("ANSI16 role must have effective fg");
                            let ratio = wcag_contrast_ratio(eff_fg, bg);
                            assert!(
                                ratio >= MIN_NORMAL_CONTRAST,
                                "ANSI16 {name} bold_brightens={bold_brightens} role {role:?} style {final_style:?} contrast {ratio:.3} < 5.0"
                            );
                        }
                    }

                    // Specifically verify light ANSI 16 bold-to-bright swaps BOLD -> UNDERLINED on 0..=7.
                    if !is_dark {
                        let bold_title = theme.selected_bold(ThemeRole::Text);
                        let bold_agent = theme.bold(ThemeRole::Agent);
                        if bold_brightens {
                            assert!(!bold_title.add_modifier.contains(Modifier::BOLD));
                            assert!(bold_title.add_modifier.contains(Modifier::UNDERLINED));
                            assert!(!bold_agent.add_modifier.contains(Modifier::BOLD));
                            assert!(bold_agent.add_modifier.contains(Modifier::UNDERLINED));
                        } else {
                            assert!(bold_title.add_modifier.contains(Modifier::BOLD));
                            assert!(bold_agent.add_modifier.contains(Modifier::BOLD));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn unknown_bold_brightens_conservatively_replaces_bold_on_ansi_low_indices() {
        let input = ThemeInput {
            capabilities: caps_with(
                ColorDepth::Ansi16,
                TerminalAppearance::Light {
                    background: RgbColor::new(0xFF, 0xFF, 0xFF),
                },
                false,
            ),
            bold_brightens_ansi: None,
            ansi16_palette: Some(REFERENCE_ANSI16_PALETTE),
            ambiguous_wide: false,
            emoji: true,
        };
        let theme = Theme::resolve(&input);
        assert!(theme.avoids_bold_on_ansi_low());
        let style = theme.bold(ThemeRole::Agent);
        assert!(!style.add_modifier.contains(Modifier::BOLD));
        assert!(style.add_modifier.contains(Modifier::UNDERLINED));
    }

    #[test]
    fn low_contrast_custom_ansi_index_4_falls_back_to_text_or_bw() {
        let mut custom = REFERENCE_ANSI16_PALETTE;
        // Make ANSI blue (index 4) too light against #FDF6E3 (Solarized Light).
        custom[4] = RgbColor::new(0x88, 0x99, 0xFF);
        let bg = RgbColor::new(0xFD, 0xF6, 0xE3);
        let input = ThemeInput {
            capabilities: caps_with(
                ColorDepth::Ansi16,
                TerminalAppearance::Light { background: bg },
                false,
            ),
            bold_brightens_ansi: Some(true),
            ansi16_palette: Some(custom),
            ambiguous_wide: false,
            emoji: true,
        };
        let theme = Theme::resolve(&input);
        assert_eq!(theme.mode(), ThemeMode::Ansi16Light);
        // Agent role (originally index 4) must fall back to index 0 (Text) to keep >= 5.0 contrast.
        assert_eq!(theme.style(ThemeRole::Agent).fg, Some(Color::Indexed(0)));
        let ratio = wcag_contrast_ratio(theme.role_rgb(ThemeRole::Agent).expect("rgb"), bg);
        assert!(ratio >= MIN_NORMAL_CONTRAST);
    }

    #[test]
    fn borderline_contrast_background_rejects_selected_tint_and_uses_cursor_reversed() {
        // Dark borderline background passes >= 5.0 normal for every role, but after 8% tint
        // toward #EBEDF2, Lines (#A3ACBA) drops below 4.5!
        let dark_borderline = BORDERLINE_DARK_BG;
        let lines_normal =
            wcag_contrast_ratio(DARK_RGB_TABLE[ThemeRole::Lines.index()], dark_borderline);
        let dark_tint =
            compute_selected_tint(dark_borderline, DARK_RGB_TABLE[ThemeRole::Text.index()]);
        let lines_tinted = wcag_contrast_ratio(DARK_RGB_TABLE[ThemeRole::Lines.index()], dark_tint);
        assert!(
            lines_normal >= MIN_NORMAL_CONTRAST,
            "normal must pass: {lines_normal:.3}"
        );
        assert!(
            lines_tinted < MIN_SELECTED_CONTRAST,
            "tinted must drop below 4.5: {lines_tinted:.3}"
        );

        let dark_theme = Theme::resolve(&ThemeInput {
            capabilities: caps_with(
                ColorDepth::TrueColor,
                TerminalAppearance::Dark {
                    background: dark_borderline,
                },
                false,
            ),
            bold_brightens_ansi: Some(false),
            ansi16_palette: None,
            ambiguous_wide: false,
            emoji: true,
        });
        assert_eq!(dark_theme.mode(), ThemeMode::TrueColorDark);
        assert!(dark_theme.selected_bg().is_none());
        assert!(dark_theme.uses_cursor_reversed());
        assert!(
            dark_theme
                .cursor_style()
                .add_modifier
                .contains(Modifier::REVERSED)
        );

        // Light borderline background passes >= 5.0 normal for every role, and drops below 4.5
        // after 8% tint toward #1C2028!
        let light_borderline = BORDERLINE_LIGHT_BG;
        let l_normal =
            wcag_contrast_ratio(LIGHT_RGB_TABLE[ThemeRole::Lines.index()], light_borderline);
        let l_tint =
            compute_selected_tint(light_borderline, LIGHT_RGB_TABLE[ThemeRole::Text.index()]);
        let l_tinted = wcag_contrast_ratio(LIGHT_RGB_TABLE[ThemeRole::Lines.index()], l_tint);
        assert!(
            l_normal >= MIN_NORMAL_CONTRAST,
            "light normal must pass: {l_normal:.3}"
        );
        assert!(
            l_tinted < MIN_SELECTED_CONTRAST,
            "light tinted must drop below 4.5: {l_tinted:.3}"
        );

        let light_theme = Theme::resolve(&ThemeInput {
            capabilities: caps_with(
                ColorDepth::TrueColor,
                TerminalAppearance::Light {
                    background: light_borderline,
                },
                false,
            ),
            bold_brightens_ansi: Some(false),
            ansi16_palette: None,
            ambiguous_wide: false,
            emoji: true,
        });
        assert_eq!(light_theme.mode(), ThemeMode::TrueColorLight);
        assert!(light_theme.selected_bg().is_none());
        assert!(light_theme.uses_cursor_reversed());
    }

    #[test]
    fn no_color_and_unknown_background_and_unprobed_ansi_resolve_safely() {
        // NO_COLOR always wins, leaving fg/bg unset and DIM only on Lines.
        let no_color = Theme::resolve(&ThemeInput {
            capabilities: caps_with(
                ColorDepth::TrueColor,
                TerminalAppearance::Dark {
                    background: RGB_BLACK,
                },
                true,
            ),
            bold_brightens_ansi: Some(false),
            ansi16_palette: Some(REFERENCE_ANSI16_PALETTE),
            ambiguous_wide: false,
            emoji: true,
        });
        assert_eq!(no_color.mode(), ThemeMode::NoColor);
        assert!(no_color.selected_bg().is_none());
        assert!(no_color.uses_cursor_reversed());
        for role in ThemeRole::ALL {
            let s = no_color.style(role);
            assert!(s.fg.is_none());
            assert!(s.bg.is_none());
            if role == ThemeRole::Lines {
                assert!(s.add_modifier.contains(Modifier::DIM));
            } else {
                assert!(!s.add_modifier.contains(Modifier::DIM));
            }
        }
        assert!(
            no_color
                .style(ThemeRole::Yours)
                .add_modifier
                .contains(Modifier::UNDERLINED)
        );
        assert!(!no_color.cursor_style().add_modifier.contains(Modifier::DIM));
        assert!(
            no_color
                .cursor_style()
                .add_modifier
                .contains(Modifier::REVERSED)
        );

        // Unknown background falls back to NativePlain.
        let unknown_bg = Theme::resolve(&ThemeInput {
            capabilities: caps_with(ColorDepth::TrueColor, TerminalAppearance::Unknown, false),
            bold_brightens_ansi: None,
            ansi16_palette: None,
            ambiguous_wide: false,
            emoji: true,
        });
        assert_eq!(unknown_bg.mode(), ThemeMode::NativePlain);
        assert!(unknown_bg.uses_cursor_reversed());

        // Unprobed ANSI 16 (no verified palette) falls back to NativePlain.
        let unprobed_ansi = Theme::resolve(&ThemeInput {
            capabilities: caps_with(
                ColorDepth::Ansi16,
                TerminalAppearance::Dark {
                    background: RGB_BLACK,
                },
                false,
            ),
            bold_brightens_ansi: None,
            ansi16_palette: None,
            ambiguous_wide: false,
            emoji: true,
        });
        assert_eq!(unprobed_ansi.mode(), ThemeMode::NativePlain);
    }

    #[test]
    fn fixed_13_emojis_measure_width_two_in_both_unicode_width_modes() {
        assert_eq!(FIXED_EMOJIS.len(), 13);
        for (glyph, label) in FIXED_EMOJIS {
            assert_eq!(
                UnicodeWidthStr::width(glyph),
                2,
                "emoji {glyph} ({label}) must measure 2 in narrow width mode"
            );
            assert_eq!(
                UnicodeWidthStr::width_cjk(glyph),
                2,
                "emoji {glyph} ({label}) must measure 2 in CJK ambiguous-wide mode"
            );
            assert_eq!(
                glyph.chars().count(),
                1,
                "emoji {glyph} ({label}) must be a single unmodified Unicode scalar"
            );
        }
    }

    #[test]
    fn ascii_chrome_substitutions_are_all_single_cell_in_both_width_modes() {
        let ascii = ChromeGlyphs::ASCII;
        let single_glyphs = [
            ascii.pass,
            ascii.fail,
            ascii.pending,
            ascii.h_rule,
            ascii.h_heavy,
            ascii.v_rule,
            ascii.top_left,
            ascii.top_right,
            ascii.bottom_left,
            ascii.bottom_right,
            ascii.tee_left,
            ascii.tee_right,
            ascii.tee_top,
            ascii.tee_bottom,
            ascii.cursor,
            ascii.page_up,
            ascii.page_down,
            ascii.caret,
            ascii.arrow_left,
            ascii.arrow_up,
            ascii.arrow_right,
            ascii.arrow_down,
            ascii.bar_filled,
            ascii.bar_empty,
            ascii.mid_dot,
            ascii.ellipsis,
            ascii.em_dash,
            ascii.en_dash,
            ascii.times,
            ascii.apostrophe,
        ];
        for g in single_glyphs {
            assert_eq!(UnicodeWidthStr::width(g), 1, "narrow width for {g:?}");
            assert_eq!(UnicodeWidthStr::width_cjk(g), 1, "cjk width for {g:?}");
        }
        for s in ascii.sparkline {
            assert_eq!(UnicodeWidthStr::width(s), 1);
            assert_eq!(UnicodeWidthStr::width_cjk(s), 1);
        }
    }

    #[test]
    fn ambiguous_wide_detection_honors_explicit_override_and_cjk_locale_precedence() {
        let from_pairs = |pairs: &[(&str, &str)]| -> bool {
            detect_ambiguous_wide_with_env(|key| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| (*v).to_owned())
            })
        };

        // Default / non-CJK locales -> false.
        assert!(!from_pairs(&[]));
        assert!(!from_pairs(&[("LANG", "en_US.UTF-8")]));
        assert!(!from_pairs(&[("LANG", "C.UTF-8")]));

        // Explicit RIPOSTE_AMBIGUOUS_WIDE=1|true enables even under en_US.
        assert!(from_pairs(&[
            ("RIPOSTE_AMBIGUOUS_WIDE", "1"),
            ("LANG", "en_US.UTF-8"),
        ]));
        assert!(from_pairs(&[
            ("RIPOSTE_AMBIGUOUS_WIDE", "true"),
            ("LANG", "en_US.UTF-8"),
        ]));
        assert!(from_pairs(&[("RIPOSTE_AMBIGUOUS_WIDE", " TRUE ")]));

        // East Asian CJK locales enable ambiguous_wide across LC_ALL / LC_CTYPE / LANG.
        assert!(from_pairs(&[("LANG", "ja_JP.UTF-8")]));
        assert!(from_pairs(&[("LC_CTYPE", "ko_KR.UTF-8")]));
        assert!(from_pairs(&[("LC_ALL", "zh_CN.UTF-8")]));
        assert!(from_pairs(&[("LANG", "zh_TW.UTF-8")]));

        // Explicit RIPOSTE_AMBIGUOUS_WIDE=0|false overrides CJK locale.
        assert!(!from_pairs(&[
            ("RIPOSTE_AMBIGUOUS_WIDE", "0"),
            ("LC_ALL", "ja_JP.UTF-8"),
        ]));
        assert!(!from_pairs(&[
            ("RIPOSTE_AMBIGUOUS_WIDE", "false"),
            ("LANG", "zh_CN.UTF-8"),
        ]));

        // Standard POSIX locale precedence: LC_ALL > LC_CTYPE > LANG.
        assert!(!from_pairs(&[
            ("LC_ALL", "C.UTF-8"),
            ("LANG", "ja_JP.UTF-8"),
        ]));
        assert!(from_pairs(&[
            ("LC_ALL", ""),
            ("LC_CTYPE", "ko_KR.UTF-8"),
            ("LANG", "en_US.UTF-8"),
        ]));
    }
}

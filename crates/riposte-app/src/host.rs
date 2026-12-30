//! Non-blocking terminal capability probing and single-channel host integration.
//!
//! Covers `OSC 11` / `OSC 7501` / `CSI c` startup probing, Rex `OSC 7501` status delivery,
//! signed `OSC 7577` resume sequences, safe `OSC 0` tab titles, argv-only OS notifications and
//! audio, SSH `BEL` fallback, and validated `PrKey::github_url()` browser opening.
//!
//! Zero UI/TUI crates and zero `unsafe` code live here. Every subprocess goes strictly through
//! [`crate::program::ProgramRunner`], every browser URL is built exclusively via
//! [`PrKey::github_url`], and every external string passes [`riposte_core::clean`].

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use riposte_core::alert::{AlertConfig, CoalescedAlert, format_tab_title};
use riposte_core::clean::clean_single_line;
use riposte_core::pull::PrKey;
use riposte_core::version::ReleaseVersion;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::debug;

use crate::agent::REX_BUNDLED_MACOS_PATH;
use crate::program::{BoxFuture, Clock, ProgramError, ProgramRunner, ProgramSpec};
use crate::skills::sha256_hex;

/// Hard maximum total deadline for interactive `/dev/tty` startup probing (`100 ms`).
pub const TTY_PROBE_DEADLINE: Duration = Duration::from_millis(100);

/// Maximum response bytes read from `/dev/tty` during capability probing.
const MAX_TTY_PROBE_BYTES: usize = 4_096;

/// Short timeout for OS notification, audio, and browser launcher commands (`5 s`).
const HOST_COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

/// Static `AppleScript` receiving sanitized title and message exclusively via `argv`
/// (zero string interpolation into `AppleScript` source).
const MACOS_NOTIFY_APPLESCRIPT: &str =
    "on run argv\n  display notification (item 2 of argv) with title (item 1 of argv)\nend run";

/// Built-in macOS system alert sound played by `afplay` when `[alerts].sound = true`.
const MACOS_SYSTEM_SOUND_PATH: &str = "/System/Library/Sounds/Glass.aiff";

/// Fallback Windows Explorer path accessible from WSL 2 when Windows `PATH` interop is absent.
pub const WSL_EXPLORER_FALLBACK_PATH: &str = "/mnt/c/Windows/explorer.exe";

static NEXT_TEMP_WAV_SEQ: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// Terminal appearance, RGB luminance, color depth, and host capabilities
// ---------------------------------------------------------------------------

/// 8-bit sRGB color parsed from terminal `OSC 11` background replies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RgbColor {
    /// Red channel (`0..=255`).
    pub r: u8,
    /// Green channel (`0..=255`).
    pub g: u8,
    /// Blue channel (`0..=255`).
    pub b: u8,
}

impl RgbColor {
    /// Constructs an 8-bit sRGB color.
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Computes WCAG 2.2 relative luminance (`0.0` black ..= `1.0` white) matching
    /// `docs/design.md#verified-minima`.
    pub fn relative_luminance(self) -> f64 {
        fn linearize(channel: u8) -> f64 {
            let c = f64::from(channel) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }

        let r = linearize(self.r);
        let g = linearize(self.g);
        let b = linearize(self.b);
        0.0722f64.mul_add(b, 0.7152f64.mul_add(g, 0.2126 * r))
    }

    /// Returns `true` when white foreground yields greater or equal WCAG contrast than black
    /// foreground against this background (`docs/design.md#theme-and-contrast`).
    pub fn is_dark(self) -> bool {
        let y = self.relative_luminance();
        let contrast_white = 1.05 / (y + 0.05);
        let contrast_black = (y + 0.05) / 0.05;
        contrast_white >= contrast_black
    }
}

/// Detected terminal background polarity from `OSC 11` probing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TerminalAppearance {
    /// Probed dark background color.
    Dark {
        /// Probed 8-bit sRGB background color.
        background: RgbColor,
    },
    /// Probed light background color.
    Light {
        /// Probed 8-bit sRGB background color.
        background: RgbColor,
    },
    /// Background could not be probed (non-TTY, multiplexer, timeout, or parse failure).
    #[default]
    Unknown,
}

impl TerminalAppearance {
    /// Classifies an [`RgbColor`] into [`Self::Dark`] or [`Self::Light`].
    pub fn from_rgb(background: RgbColor) -> Self {
        if background.is_dark() {
            Self::Dark { background }
        } else {
            Self::Light { background }
        }
    }
}

/// Terminal color capability detected from environment variables (`NO_COLOR`, `COLORTERM`, `TERM`,
/// `TERM_PROGRAM`, `WT_SESSION`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorDepth {
    /// `NO_COLOR` is set (non-empty) or `TERM=dumb`.
    NoColor,
    /// 24-bit RGB truecolor (`COLORTERM` contains `truecolor` or `24bit`).
    TrueColor,
    /// 256-color palette (`TERM` contains `256color`).
    Ansi256,
    /// Standard 16-color ANSI palette.
    #[default]
    Ansi16,
}

/// Host operating system family for notification, audio, and browser routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostPlatform {
    /// macOS (`osascript`, `afplay`, `open`).
    MacOs,
    /// Linux (`notify-send`, `pw-play`/`paplay`/`aplay`, `xdg-open`).
    Linux,
    /// Any other platform (falls back safely to terminal `BEL`).
    Other,
}

impl HostPlatform {
    /// Returns the compile-time target platform.
    pub const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "linux")]
        {
            Self::Linux
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            Self::Other
        }
    }
}

impl Default for HostPlatform {
    fn default() -> Self {
        Self::current()
    }
}

/// Terminal and host capability summary exposed in `DashboardSnapshot` (`docs/design.md#backend-handoff`).
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostCapabilities {
    /// Probed terminal background polarity (`Dark`, `Light`, or `Unknown`).
    pub appearance: TerminalAppearance,
    /// Effective color depth honoring `NO_COLOR` first.
    pub color_depth: ColorDepth,
    /// Whether `NO_COLOR` is set and non-empty.
    pub no_color: bool,
    /// Whether the host terminal supports Rex `OSC 7501` status protocol.
    pub osc7501_supported: bool,
    /// Whether `OSC7577_TOKEN` is set and non-empty (never exposes the token value).
    pub osc7577_enabled: bool,
    /// Whether `OSC 8` clickable links are safe to emit (verified Rex/status-protocol hosts only).
    pub osc8_hyperlinks: bool,
    /// Whether Riposte is running inside a Rex terminal pane (`REX_BLOCK` or `TERM=xterm-rex`).
    pub in_rex: bool,
    /// Whether a Rex client identifier (`REX_CLIENT`) is present in the environment.
    pub rex_client: bool,
    /// Whether Riposte is running over SSH (`SSH_CONNECTION`, `SSH_TTY`, or `SSH_CLIENT`).
    pub over_ssh: bool,
    /// Whether a terminal multiplexer (`tmux` or `screen`) is detected.
    pub in_multiplexer: bool,
    /// Whether stdin and stdout are attached to an interactive terminal.
    pub interactive_tty: bool,
    /// Whether non-Rex interactive child attach handoff is supported on this terminal.
    pub can_attach_interactive: bool,
    /// Whether Riposte is running on Linux inside Windows Subsystem for Linux (WSL).
    #[serde(default)]
    pub in_wsl: bool,
    /// Host operating system family.
    pub platform: HostPlatform,
}

impl Default for HostCapabilities {
    fn default() -> Self {
        Self {
            appearance: TerminalAppearance::Unknown,
            color_depth: ColorDepth::Ansi16,
            no_color: false,
            osc7501_supported: false,
            osc7577_enabled: false,
            osc8_hyperlinks: false,
            in_rex: false,
            rex_client: false,
            over_ssh: false,
            in_multiplexer: false,
            interactive_tty: false,
            can_attach_interactive: false,
            in_wsl: false,
            platform: HostPlatform::current(),
        }
    }
}

/// Residual `OSC` escape-sequence parser state left at the end of startup TTY probing.
///
/// Passed to the TUI input filter so any partial `OSC` sequence split across the probe boundary
/// (whether terminated by timeout or an interleaved `DA1` reply) is swallowed before reaching key
/// bindings.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PendingOscState {
    /// No unterminated escape or `OSC` introducer remained in the probe buffer.
    #[default]
    None,
    /// Probe ended immediately after reading a bare `ESC` (`0x1B`); a leading `]` in the next
    /// input burst starts a split `OSC` sequence.
    PendingEsc,
    /// Probe ended inside an unterminated `OSC` sequence (`ESC ] ...`), optionally after a
    /// trailing `ESC` that may be followed by `\` (`ST`).
    InOsc {
        /// `true` when the last consumed probe byte was `ESC` (`0x1B`) inside the `OSC` body.
        pending_esc: bool,
    },
}

/// Complete output of startup terminal capability probing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeResult {
    /// Detected terminal and host capabilities.
    pub capabilities: HostCapabilities,
    /// Wall elapsed milliseconds spent probing (`0` when skipped).
    pub probe_duration_ms: u64,
    /// `true` when `/dev/tty` probing reached the hard `<= 100 ms` deadline before `CSI c`.
    pub timed_out: bool,
    /// Residual `OSC` parser state preserved across every probe exit so partial replies cannot
    /// leak into TUI keybindings.
    pub pending_osc: PendingOscState,
    /// Explanation when `/dev/tty` probing was skipped immediately (non-TTY, `tmux`/`screen`, etc.).
    pub skipped_reason: Option<String>,
}

// ---------------------------------------------------------------------------
// Injectable environment abstraction for probing & host routing
// ---------------------------------------------------------------------------

/// Injectable host environment abstracting env vars, TTY detection, platform, and binary lookup
/// so probing and host routing stay 100% deterministic in offline unit tests.
pub trait HostEnv: fmt::Debug + Send + Sync {
    /// Reads an environment variable by name.
    fn env_var(&self, key: &str) -> Option<String>;

    /// Returns `true` when both stdin and stdout are interactive terminals.
    fn is_stdio_tty(&self) -> bool;

    /// Returns `true` when stdout is an interactive terminal (used to guard escape writes on the
    /// default stdout sink so piped/redirected JSON output is never corrupted).
    fn is_stdout_tty(&self) -> bool {
        self.is_stdio_tty()
    }

    /// Returns the host operating system family.
    fn platform(&self) -> HostPlatform;

    /// Returns `true` when `binary` resolves to an executable file on `PATH`.
    fn has_binary_on_path(&self, binary: &str) -> bool;

    /// Resolves `rex` on `PATH` first, then [`REX_BUNDLED_MACOS_PATH`] (spike `#12`).
    fn resolve_rex_binary(&self) -> Option<String>;

    /// Resolves Windows `explorer.exe` for WSL 2 URL and local-file handoff (`explorer.exe` on
    /// `PATH` first, then [`WSL_EXPLORER_FALLBACK_PATH`]).
    fn resolve_wsl_explorer(&self) -> Option<String> {
        self.has_binary_on_path("explorer.exe")
            .then(|| "explorer.exe".to_owned())
    }
}

/// Production [`HostEnv`] backed by the real process environment, stdio TTY checks, and `PATH`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemHostEnv;

impl HostEnv for SystemHostEnv {
    fn env_var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }

    fn is_stdio_tty(&self) -> bool {
        io::stdin().is_terminal() && io::stdout().is_terminal()
    }

    fn is_stdout_tty(&self) -> bool {
        io::stdout().is_terminal()
    }

    fn platform(&self) -> HostPlatform {
        HostPlatform::current()
    }

    fn has_binary_on_path(&self, binary: &str) -> bool {
        let Some(path_var) = std::env::var_os("PATH") else {
            return false;
        };
        std::env::split_paths(&path_var).any(|dir| is_executable_file_fs(&dir.join(binary)))
    }

    fn resolve_rex_binary(&self) -> Option<String> {
        if self.has_binary_on_path("rex") {
            return Some("rex".to_owned());
        }
        if is_executable_file_fs(Path::new(REX_BUNDLED_MACOS_PATH)) {
            return Some(REX_BUNDLED_MACOS_PATH.to_owned());
        }
        None
    }

    fn resolve_wsl_explorer(&self) -> Option<String> {
        if self.has_binary_on_path("explorer.exe") {
            return Some("explorer.exe".to_owned());
        }
        if is_executable_file_fs(Path::new(WSL_EXPLORER_FALLBACK_PATH)) {
            return Some(WSL_EXPLORER_FALLBACK_PATH.to_owned());
        }
        None
    }
}

fn is_executable_file_fs(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Deterministic in-memory [`HostEnv`] for offline tests.
#[derive(Clone)]
pub struct StubHostEnv {
    /// Environment variables exposed to probing and host routing.
    pub vars: BTreeMap<String, String>,
    /// Simulated stdio TTY flag.
    pub stdio_tty: bool,
    /// Simulated platform.
    pub platform: HostPlatform,
    /// Simulated binaries available on `PATH`.
    pub binaries: Vec<String>,
    /// Optional explicit `rex` binary path override.
    pub rex_binary: Option<String>,
    /// Optional explicit WSL `explorer.exe` path override.
    pub wsl_explorer: Option<String>,
}

impl fmt::Debug for StubHostEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Redact OSC7577_TOKEN even in debug dumps.
        let redacted_vars: BTreeMap<&str, &str> = self
            .vars
            .iter()
            .map(|(k, v)| {
                let shown = if k == "OSC7577_TOKEN" {
                    "<redacted>"
                } else {
                    v.as_str()
                };
                (k.as_str(), shown)
            })
            .collect();
        f.debug_struct("StubHostEnv")
            .field("vars", &redacted_vars)
            .field("stdio_tty", &self.stdio_tty)
            .field("platform", &self.platform)
            .field("binaries", &self.binaries)
            .field("rex_binary", &self.rex_binary)
            .field("wsl_explorer", &self.wsl_explorer)
            .finish()
    }
}

impl Default for StubHostEnv {
    fn default() -> Self {
        Self {
            vars: BTreeMap::new(),
            stdio_tty: false,
            platform: HostPlatform::MacOs,
            binaries: Vec::new(),
            rex_binary: None,
            wsl_explorer: None,
        }
    }
}

impl StubHostEnv {
    /// Sets one environment variable in this stub environment.
    #[must_use]
    pub fn with_var(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.vars.insert(key.into(), value.into());
        self
    }

    /// Configures simulated binaries available on `PATH`.
    #[must_use]
    pub fn with_binaries(mut self, binaries: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.binaries = binaries.into_iter().map(Into::into).collect();
        self
    }

    /// Configures simulated host platform.
    #[must_use]
    pub const fn with_platform(mut self, platform: HostPlatform) -> Self {
        self.platform = platform;
        self
    }

    /// Configures simulated stdio TTY flag.
    #[must_use]
    pub const fn with_tty(mut self, is_tty: bool) -> Self {
        self.stdio_tty = is_tty;
        self
    }

    /// Configures an explicit WSL `explorer.exe` executable path override.
    #[must_use]
    pub fn with_wsl_explorer(mut self, path: impl Into<String>) -> Self {
        self.wsl_explorer = Some(path.into());
        self
    }
}

impl HostEnv for StubHostEnv {
    fn env_var(&self, key: &str) -> Option<String> {
        self.vars.get(key).cloned()
    }

    fn is_stdio_tty(&self) -> bool {
        self.stdio_tty
    }

    fn platform(&self) -> HostPlatform {
        self.platform
    }

    fn has_binary_on_path(&self, binary: &str) -> bool {
        self.binaries.iter().any(|b| b == binary)
    }

    fn resolve_rex_binary(&self) -> Option<String> {
        if let Some(explicit) = &self.rex_binary {
            return Some(explicit.clone());
        }
        self.has_binary_on_path("rex").then(|| "rex".to_owned())
    }

    fn resolve_wsl_explorer(&self) -> Option<String> {
        if let Some(explicit) = &self.wsl_explorer {
            return Some(explicit.clone());
        }
        self.has_binary_on_path("explorer.exe")
            .then(|| "explorer.exe".to_owned())
    }
}

// ---------------------------------------------------------------------------
// Pure terminal probe sequence builders & response parsers
// ---------------------------------------------------------------------------

/// Builds the startup terminal capability probe sequence:
/// `OSC 11 ; ? BEL` + `OSC 7501 ; ? ST` + `CSI c` (DA1 fast-fail sentinel).
pub const fn build_terminal_probe_query() -> &'static [u8] {
    b"\x1b]11;?\x07\x1b]7501;?\x1b\\\x1b[c"
}

/// Parses an `OSC 11` terminal background color reply into 8-bit sRGB.
///
/// Supports `rgb:R/G/B`, `rgba:R/G/B/A`, and `#RGB`/`#RRGGBB`/`#RRRGGGBBB`/`#RRRRGGGGBBBB` across
/// `BEL` (`\x07`) and `ST` (`\x1b\\`) terminators with 1..=4 hex-digit channels, skipping any
/// echoed `?` query before a valid color reply.
pub fn parse_osc11_rgb(buf: &[u8]) -> Option<RgbColor> {
    let mut offset = 0usize;
    while let Some((payload, next_offset)) = find_osc_payload_from(buf, b"11;", offset) {
        if let Ok(text) = std::str::from_utf8(payload)
            && let Some(rgb) = parse_osc11_color_spec(text.trim())
        {
            return Some(rgb);
        }
        offset = next_offset;
    }
    None
}

fn parse_osc11_color_spec(text: &str) -> Option<RgbColor> {
    if let Some(prefix) = text.get(..4)
        && prefix.eq_ignore_ascii_case("rgb:")
    {
        let mut channels = text.get(4..)?.split('/');
        let (Some(r_hex), Some(g_hex), Some(b_hex), None) = (
            channels.next(),
            channels.next(),
            channels.next(),
            channels.next(),
        ) else {
            return None;
        };
        return Some(RgbColor::new(
            parse_scaled_hex_channel(r_hex)?,
            parse_scaled_hex_channel(g_hex)?,
            parse_scaled_hex_channel(b_hex)?,
        ));
    }

    if let Some(prefix) = text.get(..5)
        && prefix.eq_ignore_ascii_case("rgba:")
    {
        let mut channels = text.get(5..)?.split('/');
        let (Some(r_hex), Some(g_hex), Some(b_hex), Some(a_hex), None) = (
            channels.next(),
            channels.next(),
            channels.next(),
            channels.next(),
            channels.next(),
        ) else {
            return None;
        };
        // Validate alpha syntax too so malformed payloads fail closed instead of partially parsing.
        let _alpha = parse_scaled_hex_channel(a_hex)?;
        return Some(RgbColor::new(
            parse_scaled_hex_channel(r_hex)?,
            parse_scaled_hex_channel(g_hex)?,
            parse_scaled_hex_channel(b_hex)?,
        ));
    }

    if let Some(hex) = text.strip_prefix('#') {
        if !hex.is_ascii() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let width = match hex.len() {
            3 => 1,
            6 => 2,
            9 => 3,
            12 => 4,
            _ => return None,
        };
        let r_hex = hex.get(0..width)?;
        let g_hex = hex.get(width..width * 2)?;
        let b_hex = hex.get(width * 2..width * 3)?;
        return Some(RgbColor::new(
            parse_scaled_hex_channel(r_hex)?,
            parse_scaled_hex_channel(g_hex)?,
            parse_scaled_hex_channel(b_hex)?,
        ));
    }

    None
}

fn parse_scaled_hex_channel(hex: &str) -> Option<u8> {
    if hex.is_empty() || hex.len() > 4 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let val = u32::from_str_radix(hex, 16).ok()?;
    let scaled = match hex.len() {
        1 => val * 0x11,
        2 => val,
        3 => (val * 255 + 0x7FF) / 0xFFF,
        4 => (val * 255 + 0x7FFF) / 0xFFFF,
        _ => return None,
    };
    u8::try_from(scaled).ok()
}

/// Detects a valid `OSC 7501` capability reply in raw terminal bytes (ignoring any echoed `?`
/// query).
pub fn parse_osc7501_response(buf: &[u8]) -> bool {
    let mut offset = 0usize;
    while let Some((payload, next_offset)) = find_osc_payload_from(buf, b"7501;", offset) {
        if let Ok(text) = std::str::from_utf8(payload) {
            let trimmed = text.trim();
            if !trimmed.is_empty() && trimmed != "?" {
                return true;
            }
        }
        offset = next_offset;
    }
    false
}

/// Computes the residual [`PendingOscState`] left at the end of a raw terminal probe byte buffer.
///
/// Tracks bare trailing `ESC` (`0x1B`), unterminated `OSC` sequences (`\x1b]...`), and trailing
/// `ESC` inside an unterminated `OSC` (split `ST`), regardless of whether `CSI c` also arrived.
pub const fn probe_pending_osc_state(buf: &[u8]) -> PendingOscState {
    let mut state = PendingOscState::None;
    let mut i = 0usize;
    while i < buf.len() {
        let b = buf[i];
        state = match state {
            PendingOscState::None => {
                if b == 0x1B {
                    PendingOscState::PendingEsc
                } else {
                    PendingOscState::None
                }
            }
            PendingOscState::PendingEsc => match b {
                b']' => PendingOscState::InOsc { pending_esc: false },
                0x1B => PendingOscState::PendingEsc,
                _ => PendingOscState::None,
            },
            PendingOscState::InOsc { pending_esc: false } => match b {
                0x07 => PendingOscState::None,
                0x1B => PendingOscState::InOsc { pending_esc: true },
                _ => PendingOscState::InOsc { pending_esc: false },
            },
            PendingOscState::InOsc { pending_esc: true } => match b {
                b'\\' => PendingOscState::None,
                0x1B => PendingOscState::InOsc { pending_esc: true },
                _ => PendingOscState::InOsc { pending_esc: false },
            },
        };
        i += 1;
    }
    state
}

/// Returns `true` when raw terminal probe bytes contain a Primary Device Attributes (`CSI ? ... c`)
/// reply to our `CSI c` sentinel, allowing immediate termination before the 100 ms deadline.
pub const fn has_csi_da1_response(buf: &[u8]) -> bool {
    let mut i = 0usize;
    while i + 2 < buf.len() {
        if buf[i] == 0x1B && buf[i + 1] == b'[' && buf[i + 2] == b'?' {
            let mut j = i + 3;
            while j < buf.len() && (buf[j].is_ascii_digit() || buf[j] == b';') {
                j += 1;
            }
            if j < buf.len() && buf[j] == b'c' {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn find_osc_payload_from<'a>(
    buf: &'a [u8],
    prefix: &[u8],
    start: usize,
) -> Option<(&'a [u8], usize)> {
    let mut i = start;
    while i + 2 + prefix.len() <= buf.len() {
        if buf[i] == 0x1B && buf[i + 1] == b']' && buf[i + 2..].starts_with(prefix) {
            let body_start = i + 2 + prefix.len();
            let mut j = body_start;
            while j < buf.len() {
                if buf[j] == 0x07 {
                    return Some((&buf[body_start..j], j + 1));
                }
                if buf[j] == 0x1B && j + 1 < buf.len() && buf[j + 1] == b'\\' {
                    return Some((&buf[body_start..j], j + 2));
                }
                j += 1;
            }
            return None;
        }
        i += 1;
    }
    None
}

fn is_known_truecolor_terminal(term: &str, term_program: &str) -> bool {
    matches!(
        term,
        "xterm-rex"
            | "xterm-ghostty"
            | "xterm-kitty"
            | "wezterm"
            | "alacritty"
            | "foot"
            | "foot-extra"
            | "rio"
    ) || term.ends_with("-direct")
        || matches!(
            term_program,
            "ghostty"
                | "iterm.app"
                | "wezterm"
                | "vscode"
                | "warpterminal"
                | "hyper"
                | "tabby"
                | "zed"
                | "rio"
                | "alacritty"
                | "rex"
                | "cmux"
        )
}

/// Returns `true` when running on Linux inside Windows Subsystem for Linux (WSL 2).
pub fn is_wsl_env(env: &dyn HostEnv) -> bool {
    env.platform() == HostPlatform::Linux
        && (env
            .env_var("WSL_DISTRO_NAME")
            .is_some_and(|val| !clean_single_line(&val).is_empty())
            || env
                .env_var("WSL_INTEROP")
                .is_some_and(|val| !clean_single_line(&val).is_empty()))
}

/// Windows `explorer.exe` commonly exits with status `1` even after handing off a URL or file path
/// cleanly from WSL 2.
pub(crate) const fn wsl_explorer_succeeded(status_code: i32) -> bool {
    status_code == 0 || status_code == 1
}

/// Derives baseline [`HostCapabilities`] purely from environment variables.
///
/// Inspects `NO_COLOR`, `COLORTERM`, `TERM`, `TERM_PROGRAM`, `WT_SESSION`, `WSL_DISTRO_NAME`,
/// `WSL_INTEROP`, `REX_BLOCK`, `REX_CLIENT`, `OSC7577_TOKEN`, `SSH_*`, `TMUX`, and `STY`.
pub fn detect_env_capabilities(env: &dyn HostEnv) -> HostCapabilities {
    let non_empty = |key: &str| env.env_var(key).is_some_and(|val| !val.is_empty());
    let clean_non_empty = |key: &str| {
        env.env_var(key)
            .is_some_and(|val| !clean_single_line(&val).is_empty())
    };

    let no_color = non_empty("NO_COLOR");
    let term = env
        .env_var("TERM")
        .map_or_default(|t| clean_single_line(&t).to_ascii_lowercase());
    let colorterm = env
        .env_var("COLORTERM")
        .map_or_default(|c| clean_single_line(&c).to_ascii_lowercase());
    let term_program = env
        .env_var("TERM_PROGRAM")
        .map_or_default(|p| clean_single_line(&p).to_ascii_lowercase());
    let wt_session = clean_non_empty("WT_SESSION");

    let color_depth = if no_color || term == "dumb" {
        ColorDepth::NoColor
    } else if colorterm.contains("truecolor")
        || colorterm.contains("24bit")
        || wt_session
        || is_known_truecolor_terminal(&term, &term_program)
    {
        ColorDepth::TrueColor
    } else if term.contains("256color") || term_program == "apple_terminal" {
        ColorDepth::Ansi256
    } else {
        ColorDepth::Ansi16
    };

    let rex_block = clean_non_empty("REX_BLOCK");
    let rex_client = clean_non_empty("REX_CLIENT");
    let is_xterm_rex = term == "xterm-rex";
    let in_rex = rex_block || is_xterm_rex;
    let osc7501_supported = is_xterm_rex || rex_block;
    let osc7577_enabled = non_empty("OSC7577_TOKEN");
    let over_ssh = clean_non_empty("SSH_CONNECTION")
        || clean_non_empty("SSH_TTY")
        || clean_non_empty("SSH_CLIENT");
    let in_multiplexer = clean_non_empty("TMUX")
        || clean_non_empty("STY")
        || term.starts_with("tmux")
        || term.starts_with("screen");
    let interactive_tty = env.is_stdio_tty();
    let in_wsl = is_wsl_env(env);

    HostCapabilities {
        appearance: TerminalAppearance::Unknown,
        color_depth,
        no_color,
        osc7501_supported,
        osc7577_enabled,
        osc8_hyperlinks: osc7501_supported,
        in_rex,
        rex_client,
        over_ssh,
        in_multiplexer,
        interactive_tty,
        can_attach_interactive: interactive_tty,
        in_wsl,
        platform: env.platform(),
    }
}

// ---------------------------------------------------------------------------
// TerminalProbe trait, zero-unsafe TtyProbe, and StubProbe
// ---------------------------------------------------------------------------

/// Startup terminal capability probe contract (abstracted so headless tests never touch `/dev/tty`).
pub trait TerminalProbe: fmt::Debug + Send + Sync {
    /// Probes terminal appearance and protocol capabilities within `<= 100 ms`.
    fn probe(&self) -> ProbeResult;
}

/// Deterministic [`TerminalProbe`] for offline tests and `--demo`.
#[derive(Debug, Clone)]
pub struct StubProbe {
    result: ProbeResult,
}

impl StubProbe {
    /// Creates a stub probe returning `result`.
    pub const fn new(result: ProbeResult) -> Self {
        Self { result }
    }

    /// Creates a stub probe returning `capabilities` with `0 ms` elapsed and no timeout.
    pub const fn with_capabilities(capabilities: HostCapabilities) -> Self {
        Self {
            result: ProbeResult {
                capabilities,
                probe_duration_ms: 0,
                timed_out: false,
                pending_osc: PendingOscState::None,
                skipped_reason: None,
            },
        }
    }
}

impl TerminalProbe for StubProbe {
    fn probe(&self) -> ProbeResult {
        self.result.clone()
    }
}

/// Production zero-`unsafe` interactive `/dev/tty` capability probe with RAII `termios`
/// restoration and a strict `<= 100 ms` total deadline.
#[derive(Debug, Clone)]
pub struct TtyProbe {
    env: Arc<dyn HostEnv>,
    deadline: Duration,
}

impl TtyProbe {
    /// Creates a probe using the real system environment and `100 ms` deadline.
    pub fn system() -> Self {
        Self {
            env: Arc::new(SystemHostEnv),
            deadline: TTY_PROBE_DEADLINE,
        }
    }

    /// Creates a probe with an injectable [`HostEnv`] and explicit deadline (clamped `<= 100 ms`).
    pub fn with_env(env: Arc<dyn HostEnv>, deadline: Duration) -> Self {
        Self {
            env,
            deadline: deadline.min(TTY_PROBE_DEADLINE),
        }
    }
}

impl TerminalProbe for TtyProbe {
    fn probe(&self) -> ProbeResult {
        let mut caps = detect_env_capabilities(self.env.as_ref());

        if !self.env.is_stdio_tty() {
            return ProbeResult {
                capabilities: caps,
                probe_duration_ms: 0,
                timed_out: false,
                pending_osc: PendingOscState::None,
                skipped_reason: Some("stdin/stdout is not a TTY".to_owned()),
            };
        }

        if caps.in_multiplexer {
            return ProbeResult {
                capabilities: caps,
                probe_duration_ms: 0,
                timed_out: false,
                pending_osc: PendingOscState::None,
                skipped_reason: Some("skipped raw probe inside tmux/screen".to_owned()),
            };
        }

        #[cfg(unix)]
        {
            probe_unix_tty(&mut caps, self.deadline)
        }
        #[cfg(not(unix))]
        {
            ProbeResult {
                capabilities: caps,
                probe_duration_ms: 0,
                timed_out: false,
                pending_osc: PendingOscState::None,
                skipped_reason: Some("TTY probing unsupported on non-Unix host".to_owned()),
            }
        }
    }
}

#[cfg(unix)]
struct TermiosGuard<'a> {
    fd: &'a rustix::fd::OwnedFd,
    original: rustix::termios::Termios,
}

#[cfg(unix)]
impl Drop for TermiosGuard<'_> {
    fn drop(&mut self) {
        let _ = rustix::termios::tcsetattr(
            self.fd,
            rustix::termios::OptionalActions::Now,
            &self.original,
        );
    }
}

#[cfg(unix)]
fn duration_to_timespec(duration: Duration) -> rustix::event::Timespec {
    rustix::event::Timespec {
        tv_sec: i64::try_from(duration.as_secs()).unwrap_or(0),
        tv_nsec: i64::from(duration.subsec_nanos()),
    }
}

#[cfg(unix)]
fn is_retryable_nonblocking_err(err: rustix::io::Errno) -> bool {
    err == rustix::io::Errno::INTR
        || err == rustix::io::Errno::AGAIN
        || err == rustix::io::Errno::WOULDBLOCK
}

#[cfg(unix)]
fn sleep_until_slice(deadline: Instant) {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if !remaining.is_zero() {
        std::thread::sleep(remaining.min(Duration::from_millis(1)));
    }
}

#[cfg(unix)]
fn probe_nonblocking_rw(
    write_fd: rustix::fd::BorrowedFd<'_>,
    read_fd: rustix::fd::BorrowedFd<'_>,
    deadline: Instant,
) -> (Vec<u8>, bool) {
    use rustix::event::{PollFd, PollFlags, poll};
    use rustix::io::{Errno, read, write};

    let query = build_terminal_probe_query();
    let mut written = 0usize;
    let mut timed_out = false;

    while written < query.len() {
        let now = Instant::now();
        if now >= deadline {
            timed_out = true;
            break;
        }
        let remaining = deadline.saturating_duration_since(now);
        let ts = duration_to_timespec(remaining);
        let mut fds = [PollFd::new(&write_fd, PollFlags::OUT)];
        match poll(&mut fds, Some(&ts)) {
            Ok(0) => {
                timed_out = true;
                break;
            }
            Ok(_) => {
                let revents = fds[0].revents();
                let nval_fallback = revents.contains(PollFlags::NVAL);
                if !nval_fallback && !revents.contains(PollFlags::OUT) {
                    break;
                }
                match write(write_fd, &query[written..]) {
                    Ok(0) => {
                        if nval_fallback {
                            sleep_until_slice(deadline);
                        } else {
                            break;
                        }
                    }
                    Ok(n) => written += n,
                    Err(err) if is_retryable_nonblocking_err(err) => {
                        if nval_fallback {
                            sleep_until_slice(deadline);
                        }
                    }
                    Err(_) => break,
                }
            }
            Err(Errno::INTR) => {}
            Err(_) => break,
        }
    }

    let mut response = Vec::with_capacity(256);
    while !timed_out && written == query.len() && response.len() < MAX_TTY_PROBE_BYTES {
        let now = Instant::now();
        if now >= deadline {
            timed_out = true;
            break;
        }
        let remaining = deadline.saturating_duration_since(now);
        let ts = duration_to_timespec(remaining);
        let mut fds = [PollFd::new(&read_fd, PollFlags::IN)];
        match poll(&mut fds, Some(&ts)) {
            Ok(0) => {
                timed_out = true;
                break;
            }
            Ok(_) => {
                let revents = fds[0].revents();
                let nval_fallback = revents.contains(PollFlags::NVAL);
                if !nval_fallback && !revents.intersects(PollFlags::IN | PollFlags::HUP) {
                    break;
                }
                let mut chunk = [0u8; 256];
                match read(read_fd, &mut chunk) {
                    Ok(0) => {
                        if nval_fallback {
                            sleep_until_slice(deadline);
                        } else {
                            break;
                        }
                    }
                    Ok(n) => {
                        let space = MAX_TTY_PROBE_BYTES.saturating_sub(response.len());
                        response.extend_from_slice(&chunk[..n.min(space)]);
                        if has_csi_da1_response(&response) {
                            break;
                        }
                    }
                    Err(err) if is_retryable_nonblocking_err(err) => {
                        if nval_fallback {
                            sleep_until_slice(deadline);
                        }
                    }
                    Err(_) => break,
                }
            }
            Err(Errno::INTR) => {}
            Err(_) => break,
        }
    }

    (response, timed_out)
}

#[cfg(unix)]
fn open_probe_tty_fd() -> Option<rustix::fd::OwnedFd> {
    use rustix::fs::{Mode, OFlags, open};
    use rustix::termios::{isatty, ttyname};

    let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::CLOEXEC;

    // On macOS, poll(2) returns POLLNVAL on `/dev/tty` directly, whereas opening the concrete
    // slave PTY path from ttyname(3) (e.g. `/dev/ttys004` on macOS or `/dev/pts/4` on Linux)
    // yields an independent O_NONBLOCK file description where poll(2) waits natively.
    for candidate in [
        ttyname(std::io::stdin(), Vec::new()).ok(),
        ttyname(std::io::stdout(), Vec::new()).ok(),
    ] {
        if let Some(path) = candidate
            && let Ok(fd) = open(path.as_c_str(), flags, Mode::empty())
            && isatty(&fd)
        {
            return Some(fd);
        }
    }

    open("/dev/tty", flags, Mode::empty())
        .ok()
        .filter(|fd| isatty(fd))
}

#[cfg(unix)]
fn probe_unix_tty(caps: &mut HostCapabilities, max_deadline: Duration) -> ProbeResult {
    use rustix::fd::AsFd;
    use rustix::termios::{LocalModes, OptionalActions, SpecialCodeIndex, tcgetattr, tcsetattr};

    let started = Instant::now();
    let deadline = started + max_deadline.min(TTY_PROBE_DEADLINE);

    let Some(fd) = open_probe_tty_fd() else {
        return ProbeResult {
            capabilities: caps.clone(),
            probe_duration_ms: 0,
            timed_out: false,
            pending_osc: PendingOscState::None,
            skipped_reason: Some("could not open controlling TTY".to_owned()),
        };
    };

    let Ok(original) = tcgetattr(&fd) else {
        return ProbeResult {
            capabilities: caps.clone(),
            probe_duration_ms: 0,
            timed_out: false,
            pending_osc: PendingOscState::None,
            skipped_reason: Some("could not read TTY termios".to_owned()),
        };
    };

    let mut raw = original.clone();
    raw.local_modes
        .remove(LocalModes::ICANON | LocalModes::ECHO);
    // Keep VMIN = 1 with O_NONBLOCK so empty nonblocking reads return EAGAIN instead of Ok(0)
    // (on BSD/macOS termios, VMIN = 0 returns Ok(0) immediately when no bytes are queued yet).
    raw.special_codes[SpecialCodeIndex::VMIN] = 1;
    raw.special_codes[SpecialCodeIndex::VTIME] = 0;
    if tcsetattr(&fd, OptionalActions::Now, &raw).is_err() {
        return ProbeResult {
            capabilities: caps.clone(),
            probe_duration_ms: 0,
            timed_out: false,
            pending_osc: PendingOscState::None,
            skipped_reason: Some("could not enter raw termios mode".to_owned()),
        };
    }

    // RAII guard guarantees original termios is restored on any return path or unwind.
    let termios_guard = TermiosGuard { fd: &fd, original };
    let (response, timed_out) = probe_nonblocking_rw(fd.as_fd(), fd.as_fd(), deadline);
    drop(termios_guard);

    if let Some(rgb) = parse_osc11_rgb(&response) {
        caps.appearance = TerminalAppearance::from_rgb(rgb);
    }
    if parse_osc7501_response(&response) {
        caps.osc7501_supported = true;
        caps.osc8_hyperlinks = true;
    }

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    // Always preserve residual OSC parser state across every probe exit — even when `timed_out`
    // is false because `CSI c` arrived alongside an incomplete `OSC` sequence.
    let pending_osc = probe_pending_osc_state(&response);
    debug!(
        elapsed_ms,
        timed_out,
        pending_osc = ?pending_osc,
        appearance = ?caps.appearance,
        osc7501 = caps.osc7501_supported,
        "completed TTY capability probe"
    );

    ProbeResult {
        capabilities: caps.clone(),
        probe_duration_ms: elapsed_ms,
        timed_out,
        pending_osc,
        skipped_reason: None,
    }
}

// ---------------------------------------------------------------------------
// Pure RFC 4648 base64 and OSC protocol sequence builders
// ---------------------------------------------------------------------------

const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Pure Rust RFC 4648 standard Base64 encoder (with `=` padding, zero external dependencies).
pub fn encode_base64(input: &[u8]) -> String {
    if input.is_empty() {
        return String::new();
    }
    let out_len = input.len().div_ceil(3) * 4;
    let mut out = String::with_capacity(out_len);

    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(char::from(BASE64_TABLE[((triple >> 18) & 0x3F) as usize]));
        out.push(char::from(BASE64_TABLE[((triple >> 12) & 0x3F) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(BASE64_TABLE[((triple >> 6) & 0x3F) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(BASE64_TABLE[(triple & 0x3F) as usize]));
        } else {
            out.push('=');
        }
    }

    out
}

/// Formats a Rex `OSC 7501` status/alert sequence with strictly sanitized single-line UTF-8
/// RFC 4648 base64 `title` and `msg` fields.
pub fn format_osc7501_alert(alert: &CoalescedAlert, id: &str) -> String {
    let safe_id: String = clean_single_line(id)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    let effective_id = if safe_id.is_empty() {
        "riposte"
    } else {
        safe_id.as_str()
    };
    let clean_title = clean_single_line(&alert.title);
    let clean_msg = clean_single_line(&alert.message);
    let title_b64 = encode_base64(clean_title.as_bytes());
    let msg_b64 = encode_base64(clean_msg.as_bytes());

    format!(
        "\x1b]7501;state={}:kind={}:app=riposte:id={effective_id}:title={title_b64}:msg={msg_b64}\x1b\\",
        alert.reason.protocol_state(),
        alert.reason.protocol_kind(),
    )
}

/// Formats a signed Rex Program Resume Protocol (`OSC 7577`) sequence using SHA-256 over
/// `<body_before_:mac=>:<token>`.
///
/// Returns `None` when `token` is empty; never includes the raw token in the returned sequence.
pub fn format_osc7577_resume(
    pid: u32,
    unix_secs: i64,
    argv: &[String],
    cwd: Option<&Path>,
    token: &str,
) -> Option<String> {
    if token.is_empty() {
        return None;
    }

    let argv_b64: Vec<String> = argv
        .iter()
        .map(|arg| {
            let sanitized = clean_single_line(arg);
            encode_base64(sanitized.as_bytes())
        })
        .collect();
    let mut body = format!("pid={pid}:time={unix_secs}:argv={}", argv_b64.join(","));
    if let Some(dir) = cwd {
        let sanitized_cwd = clean_single_line(&dir.to_string_lossy());
        let cwd_b64 = encode_base64(sanitized_cwd.as_bytes());
        body.push_str(":cwd=");
        body.push_str(&cwd_b64);
    }

    let mut signing_input = String::with_capacity(body.len() + 1 + token.len());
    signing_input.push_str(&body);
    signing_input.push(':');
    signing_input.push_str(token);
    let mac = sha256_hex(signing_input.as_bytes());

    Some(format!("\x1b]7577;{body}:mac={mac}\x1b\\"))
}

/// Formats the clean-exit `OSC 7577` clear sequence.
pub const fn format_osc7577_clear() -> &'static str {
    "\x1b]7577;clear=1\x1b\\"
}

/// Formats the safe `OSC 0` terminal title strictly from [`format_tab_title`] (zero untrusted
/// external strings).
pub fn format_osc0_tab_title(needs_you_count: usize, emoji: bool) -> String {
    let title = format_tab_title(needs_you_count, emoji);
    format!("\x1b]0;{title}\x07")
}

/// Synthesizes a short, clean 16-bit mono PCM WAV chime (~120 ms, 880 Hz with linear fade) for
/// Linux audio players (`pw-play`, `paplay`, `aplay`) without requiring external audio assets.
pub fn synthesize_chime_wav() -> Vec<u8> {
    const SAMPLE_RATE: u32 = 22_050;
    const NUM_SAMPLES: u32 = 2_646; // 120 ms
    const DATA_SIZE: u32 = NUM_SAMPLES * 2;
    const RIFF_SIZE: u32 = 36 + DATA_SIZE;

    let mut wav = Vec::with_capacity(44 + (NUM_SAMPLES as usize) * 2);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&RIFF_SIZE.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    wav.extend_from_slice(&1u16.to_le_bytes()); // Mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // Byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // Block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // Bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&DATA_SIZE.to_le_bytes());

    let tau = std::f64::consts::TAU;
    for i in 0..NUM_SAMPLES {
        let t = f64::from(i) / f64::from(SAMPLE_RATE);
        let progress = f64::from(i) / f64::from(NUM_SAMPLES);
        let envelope = if progress < 0.08 {
            progress / 0.08
        } else {
            (1.0 - progress).max(0.0)
        };
        let wave = (tau * 880.0 * t).sin();
        let amplitude = (wave * envelope * 9_000.0).clamp(-32_767.0, 32_767.0);
        #[allow(clippy::cast_possible_truncation)]
        let sample = amplitude as i16;
        wav.extend_from_slice(&sample.to_le_bytes());
    }

    wav
}

// ---------------------------------------------------------------------------
// Single-channel TerminalHost trait and implementations
// ---------------------------------------------------------------------------

/// The single channel chosen to deliver an alert (guaranteeing zero duplicate sounds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AlertDeliveryChannel {
    /// Delivered via Rex / terminal `OSC 7501` status protocol (no separate OS audio).
    Osc7501,
    /// Delivered via OS native notification tool (`osascript` or `notify-send`).
    OsNative {
        /// Whether an accompanying OS audio cue was also played.
        with_sound: bool,
    },
    /// Delivered via terminal `BEL` (`\x07`) fallback over SSH or headless hosts.
    TerminalBel,
    /// Delivery was intentionally suppressed (e.g., `notify = false` or muted BEL fallback).
    Suppressed {
        /// Plain-English reason for suppression.
        reason: String,
    },
}

impl AlertDeliveryChannel {
    /// Plain-English description for CLI output (`riposte alert`).
    pub fn describe(&self) -> String {
        match self {
            Self::Osc7501 => "Delivered via terminal OSC 7501 (Rex handles sound).".to_owned(),
            Self::OsNative { with_sound: true } => {
                "Delivered via OS notification with sound.".to_owned()
            }
            Self::OsNative { with_sound: false } => {
                "Delivered via OS notification (sound off).".to_owned()
            }
            Self::TerminalBel => "Delivered via terminal BEL fallback.".to_owned(),
            Self::Suppressed { reason } => {
                format!("Suppressed ({}).", clean_single_line(reason))
            }
        }
    }
}

/// Typed error produced by [`TerminalHost`] operations.
#[derive(Debug, Error)]
pub enum HostError {
    /// Failed to write escape sequences or temporary audio files.
    #[error("terminal host I/O error: {0}")]
    Io(#[from] io::Error),
    /// Subprocess execution failed.
    #[error(transparent)]
    Program(#[from] ProgramError),
    /// Browser opening failed across all available launchers.
    #[error("{0}")]
    BrowserFailed(String),
}

/// Frontend-agnostic terminal & OS integration trait for alerts, titles, resume, and browser links.
pub trait TerminalHost: fmt::Debug + Send + Sync {
    /// Probed terminal and host capabilities.
    fn capabilities(&self) -> &HostCapabilities;

    /// Optional host environment backing this terminal host (used by WSL-aware openers).
    fn host_env(&self) -> Option<&dyn HostEnv> {
        None
    }

    /// Dispatches one coalesced alert through strictly ONE channel in priority order:
    /// `OSC 7501` -> OS native (`osascript`/`notify-send`) -> SSH/headless `BEL`.
    fn dispatch_alert<'a>(
        &'a self,
        alert: &'a CoalescedAlert,
        config: AlertConfig,
    ) -> BoxFuture<'a, Result<AlertDeliveryChannel, HostError>>;

    /// Emits a safe `OSC 0` dynamic terminal tab title strictly from `(needs_you_count, emoji)`.
    ///
    /// # Errors
    /// Returns [`HostError::Io`] if writing to the terminal sink fails.
    fn set_tab_title(&self, needs_you_count: usize, emoji: bool) -> Result<(), HostError>;

    /// Emits a signed `OSC 7577` Program Resume sequence if `OSC7577_TOKEN` is present.
    /// Returns `Ok(true)` if emitted, `Ok(false)` if skipped silently.
    ///
    /// # Errors
    /// Returns [`HostError::Io`] if writing to the terminal sink fails.
    fn emit_resume(&self, pid: u32, argv: &[String], cwd: Option<&Path>)
    -> Result<bool, HostError>;

    /// Emits `OSC 7577 ; clear=1` on clean exit if `OSC7577_TOKEN` was present.
    ///
    /// # Errors
    /// Returns [`HostError::Io`] if writing to the terminal sink fails.
    fn clear_resume(&self) -> Result<bool, HostError>;

    /// Opens the validated canonical GitHub pull request URL (`PrKey::github_url()`) in the user's
    /// browser (`rex open` first inside Rex, falling back to `open` or `xdg-open`).
    fn open_pr_url<'a>(&'a self, pr_key: &'a PrKey) -> BoxFuture<'a, Result<String, HostError>>;

    /// Opens the validated canonical GitHub pull request commit URL (`PrKey::github_commit_url()`)
    /// in the user's browser (`rex open` first inside Rex, falling back to `open` or `xdg-open`).
    fn open_commit_url<'a>(
        &'a self,
        pr_key: &'a PrKey,
        sha: &'a str,
    ) -> BoxFuture<'a, Result<String, HostError>>;

    /// Opens the validated canonical GitHub release URL (`ReleaseVersion::github_release_url()`)
    /// in the user's browser (`rex open` first inside Rex, falling back to `open` or `xdg-open`).
    fn open_release_url<'a>(
        &'a self,
        version: &'a ReleaseVersion,
    ) -> BoxFuture<'a, Result<String, HostError>>;
}

/// Production [`TerminalHost`] routing escape sequences to an injectable writer and external
/// commands exclusively through [`ProgramRunner`].
pub struct SystemTerminalHost {
    capabilities: HostCapabilities,
    env: Arc<dyn HostEnv>,
    runner: Arc<dyn ProgramRunner>,
    clock: Arc<dyn Clock>,
    sink: Arc<Mutex<Box<dyn Write + Send>>>,
    require_stdout_tty: bool,
    osc7577_token: Option<String>,
    alert_seq: AtomicU64,
}

impl fmt::Debug for SystemTerminalHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemTerminalHost")
            .field("capabilities", &self.capabilities)
            .field("env", &self.env)
            .field(
                "osc7577_token",
                &self.osc7577_token.as_ref().map(|_| "<redacted>"),
            )
            .finish_non_exhaustive()
    }
}

impl SystemTerminalHost {
    /// Creates a [`SystemTerminalHost`] writing escape sequences to `sink` and routing subprocesses
    /// through `runner`.
    pub fn new(
        capabilities: HostCapabilities,
        env: Arc<dyn HostEnv>,
        runner: Arc<dyn ProgramRunner>,
        clock: Arc<dyn Clock>,
        sink: Box<dyn Write + Send>,
    ) -> Self {
        let osc7577_token = env.env_var("OSC7577_TOKEN").filter(|t| !t.is_empty());
        Self {
            capabilities,
            env,
            runner,
            clock,
            sink: Arc::new(Mutex::new(sink)),
            require_stdout_tty: false,
            osc7577_token,
            alert_seq: AtomicU64::new(1),
        }
    }

    /// Enables or disables guarding escape/BEL writes behind `env.is_stdout_tty()`.
    #[must_use]
    pub const fn with_stdout_tty_guard(mut self, require_stdout_tty: bool) -> Self {
        self.require_stdout_tty = require_stdout_tty;
        self
    }

    /// Creates a [`SystemTerminalHost`] backed by real stdout and [`SystemHostEnv`].
    ///
    /// Escape and BEL writes are automatically guarded by `stdout.is_terminal()` so redirected
    /// non-TTY stdout is never corrupted with terminal control sequences.
    pub fn stdout(
        capabilities: HostCapabilities,
        runner: Arc<dyn ProgramRunner>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self::new(
            capabilities,
            Arc::new(SystemHostEnv),
            runner,
            clock,
            Box::new(io::stdout()),
        )
        .with_stdout_tty_guard(true)
    }

    fn can_emit_escapes(&self) -> bool {
        !self.require_stdout_tty || self.env.is_stdout_tty()
    }

    fn write_escape(&self, bytes: &[u8]) -> Result<bool, HostError> {
        if !self.can_emit_escapes() {
            return Ok(false);
        }
        let mut guard = self
            .sink
            .lock()
            .map_err(|_| io::Error::other("terminal sink lock poisoned"))?;
        guard.write_all(bytes)?;
        guard.flush()?;
        drop(guard);
        Ok(true)
    }

    /// Plays the platform alert audio cue once without emitting an OS notification banner
    /// (`afplay` on macOS, synthesized chime via `pw-play`/`paplay`/`aplay` on Linux).
    ///
    /// Used by both [`SystemTerminalHost`] and the desktop GUI's native notification host so
    /// `[alerts].sound` is honored cleanly without double sound.
    pub async fn play_alert_sound(&self) -> bool {
        match self.capabilities.platform {
            HostPlatform::MacOs => {
                if !self.env.has_binary_on_path("afplay") {
                    return false;
                }
                let play_spec = ProgramSpec::new("afplay")
                    .arg(MACOS_SYSTEM_SOUND_PATH)
                    .timeout(Some(HOST_COMMAND_TIMEOUT));
                matches!(self.runner.run(&play_spec).await, Ok(out) if out.success())
            }
            HostPlatform::Linux => {
                let Some(player) = ["pw-play", "paplay", "aplay"]
                    .into_iter()
                    .find(|bin| self.env.has_binary_on_path(bin))
                else {
                    return false;
                };
                let Ok(temp_wav) = TempWavFile::create_0600(&synthesize_chime_wav()) else {
                    return false;
                };
                let play_spec = ProgramSpec::new(player)
                    .arg(temp_wav.path().to_string_lossy().into_owned())
                    .timeout(Some(HOST_COMMAND_TIMEOUT));
                let ok = matches!(self.runner.run(&play_spec).await, Ok(out) if out.success());
                drop(temp_wav);
                ok
            }
            HostPlatform::Other => false,
        }
    }

    /// Delivers a read-only OS notification via the platform fallback CLI (`osascript` on macOS,
    /// `notify-send` on Linux) and optionally plays the alert audio cue when delivery succeeds.
    ///
    /// Used by unbundled desktop development runs (such as `cargo run` on macOS where
    /// `UNUserNotificationCenter` is unavailable) so unfocused agent alerts still surface cleanly.
    pub async fn dispatch_os_notification_fallback(
        &self,
        title: &str,
        message: &str,
        sound: bool,
    ) -> bool {
        let clean_title = clean_single_line(title);
        let clean_message = clean_single_line(message);
        match self.capabilities.platform {
            HostPlatform::MacOs => matches!(
                self.dispatch_macos_native(&clean_title, &clean_message, sound)
                    .await,
                Ok(Some(_))
            ),
            HostPlatform::Linux => matches!(
                self.dispatch_linux_native(&clean_title, &clean_message, sound)
                    .await,
                Ok(Some(_))
            ),
            HostPlatform::Other => false,
        }
    }

    async fn dispatch_macos_native(
        &self,
        title: &str,
        message: &str,
        sound: bool,
    ) -> Result<Option<AlertDeliveryChannel>, HostError> {
        if !self.env.has_binary_on_path("osascript") {
            return Ok(None);
        }
        let spec = ProgramSpec::new("osascript")
            .args(["-e", MACOS_NOTIFY_APPLESCRIPT, "--", title, message])
            .timeout(Some(HOST_COMMAND_TIMEOUT));
        let succeeded = matches!(self.runner.run(&spec).await, Ok(out) if out.success());
        if !succeeded {
            return Ok(None);
        }

        let with_sound = if sound {
            self.play_alert_sound().await
        } else {
            false
        };
        Ok(Some(AlertDeliveryChannel::OsNative { with_sound }))
    }

    async fn dispatch_linux_native(
        &self,
        title: &str,
        message: &str,
        sound: bool,
    ) -> Result<Option<AlertDeliveryChannel>, HostError> {
        if !self.env.has_binary_on_path("notify-send") {
            return Ok(None);
        }
        let spec = ProgramSpec::new("notify-send")
            .args(["--", title, message])
            .timeout(Some(HOST_COMMAND_TIMEOUT));
        let succeeded = matches!(self.runner.run(&spec).await, Ok(out) if out.success());
        if !succeeded {
            return Ok(None);
        }

        let with_sound = if sound {
            self.play_alert_sound().await
        } else {
            false
        };
        Ok(Some(AlertDeliveryChannel::OsNative { with_sound }))
    }

    async fn open_pr_url_in_wsl(&self, url: &str) -> Result<String, HostError> {
        let has_browser_var = self
            .env
            .env_var("BROWSER")
            .is_some_and(|val| !clean_single_line(&val).is_empty());
        let has_xdg_open = self.env.has_binary_on_path("xdg-open");
        let mut tried_xdg_open = false;

        // 1. Honor an explicit BROWSER override via xdg-open first.
        if has_browser_var && has_xdg_open {
            tried_xdg_open = true;
            let spec = ProgramSpec::new("xdg-open")
                .arg(url)
                .timeout(Some(HOST_COMMAND_TIMEOUT));
            if let Ok(output) = self.runner.run(&spec).await
                && output.success()
            {
                return Ok(url.to_owned());
            }
        }

        // 2. Try wslview when available (for example wslu on older Ubuntu releases).
        if self.env.has_binary_on_path("wslview") {
            let spec = ProgramSpec::new("wslview")
                .arg(url)
                .timeout(Some(HOST_COMMAND_TIMEOUT));
            if let Ok(output) = self.runner.run(&spec).await
                && output.success()
            {
                return Ok(url.to_owned());
            }
        }

        // 3. Hand off directly to Windows explorer.exe (argv-only; status 0 or 1 means success).
        if let Some(explorer) = self.env.resolve_wsl_explorer() {
            let spec = ProgramSpec::new(explorer)
                .arg(url)
                .timeout(Some(HOST_COMMAND_TIMEOUT));
            if let Ok(output) = self.runner.run(&spec).await
                && wsl_explorer_succeeded(output.status_code)
            {
                return Ok(url.to_owned());
            }
        }

        // 4. Final fallback to xdg-open (for example WSLg with a Linux browser and interop off).
        if has_xdg_open && !tried_xdg_open {
            let spec = ProgramSpec::new("xdg-open")
                .arg(url)
                .timeout(Some(HOST_COMMAND_TIMEOUT));
            if let Ok(output) = self.runner.run(&spec).await
                && output.success()
            {
                return Ok(url.to_owned());
            }
        }

        Err(HostError::BrowserFailed(format!(
            "Could not open {url} from WSL 2; open {url} manually."
        )))
    }
}

struct TempWavFile {
    path: PathBuf,
}

impl TempWavFile {
    fn create_0600(bytes: &[u8]) -> io::Result<Self> {
        let seq = NEXT_TEMP_WAV_SEQ.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("riposte-chime-{}-{seq}.wav", std::process::id()));

        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&path)?
        };
        #[cfg(not(unix))]
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)?;

        // Construct the RAII cleanup guard immediately after exclusive creation succeeds so any
        // write_all or flush error still unlinks the temporary file on drop.
        let guard = Self { path };
        Self::write_guarded(guard, &mut file, bytes)
    }

    fn write_guarded(guard: Self, writer: &mut dyn Write, bytes: &[u8]) -> io::Result<Self> {
        writer.write_all(bytes)?;
        writer.flush()?;
        Ok(guard)
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempWavFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl SystemTerminalHost {
    async fn open_validated_url(&self, url: &str) -> Result<String, HostError> {
        if self.capabilities.in_rex
            && let Some(rex_bin) = self.env.resolve_rex_binary()
        {
            let rex_spec = ProgramSpec::new(rex_bin)
                .args(["open", url])
                .timeout(Some(HOST_COMMAND_TIMEOUT));
            if let Ok(output) = self.runner.run(&rex_spec).await
                && output.success()
            {
                return Ok(url.to_owned());
            }
        }

        if self.capabilities.platform == HostPlatform::Linux
            && (self.capabilities.in_wsl || is_wsl_env(self.env.as_ref()))
        {
            return self.open_pr_url_in_wsl(url).await;
        }

        let launcher = match self.capabilities.platform {
            HostPlatform::MacOs => "open",
            HostPlatform::Linux => "xdg-open",
            HostPlatform::Other => {
                return Err(HostError::BrowserFailed(format!(
                    "No browser launcher available; open {url} manually."
                )));
            }
        };

        let spec = ProgramSpec::new(launcher)
            .arg(url)
            .timeout(Some(HOST_COMMAND_TIMEOUT));
        let output = self.runner.run(&spec).await?;
        if output.success() {
            Ok(url.to_owned())
        } else {
            Err(HostError::BrowserFailed(format!(
                "Browser launcher `{launcher}` exited with status {} while opening {url}.",
                output.status_code
            )))
        }
    }
}

impl TerminalHost for SystemTerminalHost {
    fn capabilities(&self) -> &HostCapabilities {
        &self.capabilities
    }

    fn host_env(&self) -> Option<&dyn HostEnv> {
        Some(self.env.as_ref())
    }

    fn dispatch_alert<'a>(
        &'a self,
        alert: &'a CoalescedAlert,
        config: AlertConfig,
    ) -> BoxFuture<'a, Result<AlertDeliveryChannel, HostError>> {
        Box::pin(async move {
            if !config.notify {
                return Ok(AlertDeliveryChannel::Suppressed {
                    reason: "notifications disabled".to_owned(),
                });
            }

            // Priority 1: Rex / OSC 7501 status protocol (NEVER also play OS sound).
            if self.capabilities.osc7501_supported && self.can_emit_escapes() {
                let seq = self.alert_seq.fetch_add(1, Ordering::Relaxed);
                let id = format!("riposte-{seq}");
                let osc = format_osc7501_alert(alert, &id);
                if self.write_escape(osc.as_bytes())? {
                    return Ok(AlertDeliveryChannel::Osc7501);
                }
            }

            // Priority 2: OS native desktop notifications (local non-SSH hosts only).
            let title = clean_single_line(&alert.title);
            let message = clean_single_line(&alert.message);
            if !self.capabilities.over_ssh {
                let os_result = match self.capabilities.platform {
                    HostPlatform::MacOs => {
                        self.dispatch_macos_native(&title, &message, config.sound)
                            .await?
                    }
                    HostPlatform::Linux => {
                        self.dispatch_linux_native(&title, &message, config.sound)
                            .await?
                    }
                    HostPlatform::Other => None,
                };
                if let Some(channel) = os_result {
                    return Ok(channel);
                }
            }

            // Priority 3: Terminal BEL fallback over SSH or headless hosts (only when sound
            // enabled and stdout permits control sequences).
            if config.sound {
                if self.write_escape(b"\x07")? {
                    return Ok(AlertDeliveryChannel::TerminalBel);
                }
                return Ok(AlertDeliveryChannel::Suppressed {
                    reason: "stdout is not a TTY for terminal BEL fallback".to_owned(),
                });
            }

            Ok(AlertDeliveryChannel::Suppressed {
                reason: "sound disabled on terminal BEL fallback".to_owned(),
            })
        })
    }

    fn set_tab_title(&self, needs_you_count: usize, emoji: bool) -> Result<(), HostError> {
        let osc = format_osc0_tab_title(needs_you_count, emoji);
        let _ = self.write_escape(osc.as_bytes())?;
        Ok(())
    }

    fn emit_resume(
        &self,
        pid: u32,
        argv: &[String],
        cwd: Option<&Path>,
    ) -> Result<bool, HostError> {
        let Some(token) = self.osc7577_token.as_deref() else {
            return Ok(false);
        };
        let unix_secs = self.clock.now().as_second();
        let Some(seq) = format_osc7577_resume(pid, unix_secs, argv, cwd, token) else {
            return Ok(false);
        };
        self.write_escape(seq.as_bytes())
    }

    fn clear_resume(&self) -> Result<bool, HostError> {
        if self.osc7577_token.is_none() {
            return Ok(false);
        }
        self.write_escape(format_osc7577_clear().as_bytes())
    }

    fn open_pr_url<'a>(&'a self, pr_key: &'a PrKey) -> BoxFuture<'a, Result<String, HostError>> {
        Box::pin(async move {
            // Security invariant: browser URLs are built EXCLUSIVELY via PrKey::github_url().
            let url = pr_key.github_url();
            self.open_validated_url(&url).await
        })
    }

    fn open_commit_url<'a>(
        &'a self,
        pr_key: &'a PrKey,
        sha: &'a str,
    ) -> BoxFuture<'a, Result<String, HostError>> {
        Box::pin(async move {
            let Some(url) = pr_key.github_commit_url(sha) else {
                return Err(HostError::BrowserFailed(
                    "Invalid commit hash; refusing to open browser.".to_owned(),
                ));
            };
            self.open_validated_url(&url).await
        })
    }

    fn open_release_url<'a>(
        &'a self,
        version: &'a ReleaseVersion,
    ) -> BoxFuture<'a, Result<String, HostError>> {
        Box::pin(async move {
            // Security invariant: release URLs are built EXCLUSIVELY via ReleaseVersion::github_release_url().
            let url = version.github_release_url();
            self.open_validated_url(&url).await
        })
    }
}

// ---------------------------------------------------------------------------
// RecordingHost and NoopHost for deterministic tests and --demo
// ---------------------------------------------------------------------------

/// Recorded alert invocation captured by [`RecordingHost`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedAlert {
    /// Dispatched coalesced alert.
    pub alert: CoalescedAlert,
    /// Alert config active when dispatched.
    pub config: AlertConfig,
    /// Channel selected.
    pub channel: AlertDeliveryChannel,
}

#[derive(Debug, Default)]
struct RecordingHostState {
    alerts: Vec<RecordedAlert>,
    tab_titles: Vec<(usize, bool)>,
    resume_emissions: Vec<(u32, Vec<String>, Option<PathBuf>)>,
    clear_resume_count: usize,
    opened_prs: Vec<PrKey>,
    opened_releases: Vec<ReleaseVersion>,
}

/// Deterministic recording [`TerminalHost`] for unit and integration tests.
#[derive(Debug, Clone)]
pub struct RecordingHost {
    capabilities: HostCapabilities,
    state: Arc<Mutex<RecordingHostState>>,
}

impl RecordingHost {
    /// Creates a recording host advertising `capabilities`.
    pub fn new(capabilities: HostCapabilities) -> Self {
        Self {
            capabilities,
            state: Arc::new(Mutex::new(RecordingHostState::default())),
        }
    }

    /// Returns all dispatched alerts recorded so far.
    pub fn recorded_alerts(&self) -> Vec<RecordedAlert> {
        self.state
            .lock()
            .map_or_else(|_| Vec::new(), |g| g.alerts.clone())
    }

    /// Returns all `(needs_you_count, emoji)` tab title updates recorded so far.
    pub fn recorded_tab_titles(&self) -> Vec<(usize, bool)> {
        self.state
            .lock()
            .map_or_else(|_| Vec::new(), |g| g.tab_titles.clone())
    }

    /// Returns all `PrKey`s opened in the browser via [`TerminalHost::open_pr_url`].
    pub fn recorded_opened_prs(&self) -> Vec<PrKey> {
        self.state
            .lock()
            .map_or_else(|_| Vec::new(), |g| g.opened_prs.clone())
    }

    /// Returns all release versions opened in the browser via [`TerminalHost::open_release_url`].
    pub fn recorded_opened_releases(&self) -> Vec<ReleaseVersion> {
        self.state
            .lock()
            .map_or_else(|_| Vec::new(), |g| g.opened_releases.clone())
    }

    /// Returns the number of `clear_resume` calls recorded.
    pub fn clear_resume_count(&self) -> usize {
        self.state.lock().map_or(0, |g| g.clear_resume_count)
    }

    /// Returns recorded `emit_resume` tuples.
    pub fn recorded_resumes(&self) -> Vec<(u32, Vec<String>, Option<PathBuf>)> {
        self.state
            .lock()
            .map_or_else(|_| Vec::new(), |g| g.resume_emissions.clone())
    }
}

impl Default for RecordingHost {
    fn default() -> Self {
        Self::new(HostCapabilities::default())
    }
}

impl TerminalHost for RecordingHost {
    fn capabilities(&self) -> &HostCapabilities {
        &self.capabilities
    }

    fn dispatch_alert<'a>(
        &'a self,
        alert: &'a CoalescedAlert,
        config: AlertConfig,
    ) -> BoxFuture<'a, Result<AlertDeliveryChannel, HostError>> {
        Box::pin(async move {
            let channel = if !config.notify {
                AlertDeliveryChannel::Suppressed {
                    reason: "notifications disabled".to_owned(),
                }
            } else if self.capabilities.osc7501_supported {
                AlertDeliveryChannel::Osc7501
            } else if !self.capabilities.over_ssh
                && matches!(
                    self.capabilities.platform,
                    HostPlatform::MacOs | HostPlatform::Linux
                )
            {
                AlertDeliveryChannel::OsNative {
                    with_sound: config.sound,
                }
            } else if config.sound {
                AlertDeliveryChannel::TerminalBel
            } else {
                AlertDeliveryChannel::Suppressed {
                    reason: "sound disabled on terminal BEL fallback".to_owned(),
                }
            };

            if let Ok(mut guard) = self.state.lock() {
                guard.alerts.push(RecordedAlert {
                    alert: alert.clone(),
                    config,
                    channel: channel.clone(),
                });
            }
            Ok(channel)
        })
    }

    fn set_tab_title(&self, needs_you_count: usize, emoji: bool) -> Result<(), HostError> {
        if let Ok(mut guard) = self.state.lock() {
            guard.tab_titles.push((needs_you_count, emoji));
        }
        Ok(())
    }

    fn emit_resume(
        &self,
        pid: u32,
        argv: &[String],
        cwd: Option<&Path>,
    ) -> Result<bool, HostError> {
        if !self.capabilities.osc7577_enabled {
            return Ok(false);
        }
        if let Ok(mut guard) = self.state.lock() {
            guard
                .resume_emissions
                .push((pid, argv.to_vec(), cwd.map(Path::to_path_buf)));
        }
        Ok(true)
    }

    fn clear_resume(&self) -> Result<bool, HostError> {
        if !self.capabilities.osc7577_enabled {
            return Ok(false);
        }
        if let Ok(mut guard) = self.state.lock() {
            guard.clear_resume_count += 1;
        }
        Ok(true)
    }

    fn open_pr_url<'a>(&'a self, pr_key: &'a PrKey) -> BoxFuture<'a, Result<String, HostError>> {
        Box::pin(async move {
            if let Ok(mut guard) = self.state.lock() {
                guard.opened_prs.push(pr_key.clone());
            }
            Ok(pr_key.github_url())
        })
    }

    fn open_commit_url<'a>(
        &'a self,
        pr_key: &'a PrKey,
        sha: &'a str,
    ) -> BoxFuture<'a, Result<String, HostError>> {
        Box::pin(async move {
            pr_key.github_commit_url(sha).ok_or_else(|| {
                HostError::BrowserFailed(
                    "Invalid commit hash; refusing to open browser.".to_owned(),
                )
            })
        })
    }

    fn open_release_url<'a>(
        &'a self,
        version: &'a ReleaseVersion,
    ) -> BoxFuture<'a, Result<String, HostError>> {
        Box::pin(async move {
            if let Ok(mut guard) = self.state.lock() {
                guard.opened_releases.push(*version);
            }
            Ok(version.github_release_url())
        })
    }
}

/// Silent no-op [`TerminalHost`] performing zero I/O or subprocesses (used by `DemoBackend`).
#[derive(Debug, Clone, Default)]
pub struct NoopHost {
    capabilities: HostCapabilities,
}

impl NoopHost {
    /// Creates a silent no-op host with explicit `capabilities`.
    pub const fn new(capabilities: HostCapabilities) -> Self {
        Self { capabilities }
    }
}

impl TerminalHost for NoopHost {
    fn capabilities(&self) -> &HostCapabilities {
        &self.capabilities
    }

    fn dispatch_alert<'a>(
        &'a self,
        _alert: &'a CoalescedAlert,
        _config: AlertConfig,
    ) -> BoxFuture<'a, Result<AlertDeliveryChannel, HostError>> {
        Box::pin(async {
            Ok(AlertDeliveryChannel::Suppressed {
                reason: "noop host".to_owned(),
            })
        })
    }

    fn set_tab_title(&self, _needs_you_count: usize, _emoji: bool) -> Result<(), HostError> {
        Ok(())
    }

    fn emit_resume(
        &self,
        _pid: u32,
        _argv: &[String],
        _cwd: Option<&Path>,
    ) -> Result<bool, HostError> {
        Ok(false)
    }

    fn clear_resume(&self) -> Result<bool, HostError> {
        Ok(false)
    }

    fn open_pr_url<'a>(&'a self, pr_key: &'a PrKey) -> BoxFuture<'a, Result<String, HostError>> {
        Box::pin(async move { Ok(pr_key.github_url()) })
    }

    fn open_commit_url<'a>(
        &'a self,
        pr_key: &'a PrKey,
        sha: &'a str,
    ) -> BoxFuture<'a, Result<String, HostError>> {
        Box::pin(async move {
            pr_key.github_commit_url(sha).ok_or_else(|| {
                HostError::BrowserFailed(
                    "Invalid commit hash; refusing to open browser.".to_owned(),
                )
            })
        })
    }

    fn open_release_url<'a>(
        &'a self,
        version: &'a ReleaseVersion,
    ) -> BoxFuture<'a, Result<String, HostError>> {
        Box::pin(async move { Ok(version.github_release_url()) })
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use riposte_core::agent::{AgentProvider, HoldActionKind};
    use riposte_core::alert::{AlertEvent, PersonNeededKind, coalesce_alerts};
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::program::{FakeClock, ProgramOutput, ProgramStream};

    #[derive(Debug, Default)]
    struct FakeRunner {
        calls: Arc<Mutex<Vec<ProgramSpec>>>,
        fail_programs: Vec<String>,
        spawn_error_programs: Vec<String>,
        exit_codes: BTreeMap<String, i32>,
    }

    impl FakeRunner {
        fn new() -> Self {
            Self::default()
        }

        fn failing(programs: &[&str]) -> Self {
            Self {
                calls: Arc::new(Mutex::new(Vec::new())),
                fail_programs: programs.iter().map(|s| (*s).to_owned()).collect(),
                spawn_error_programs: Vec::new(),
                exit_codes: BTreeMap::new(),
            }
        }

        fn spawn_failing(programs: &[&str]) -> Self {
            Self {
                calls: Arc::new(Mutex::new(Vec::new())),
                fail_programs: Vec::new(),
                spawn_error_programs: programs.iter().map(|s| (*s).to_owned()).collect(),
                exit_codes: BTreeMap::new(),
            }
        }

        fn with_exit_code(mut self, program: &str, code: i32) -> Self {
            self.exit_codes.insert(program.to_owned(), code);
            self
        }

        fn recorded(&self) -> Vec<ProgramSpec> {
            self.calls.lock().map_or_else(|_| Vec::new(), |g| g.clone())
        }
    }

    impl ProgramRunner for FakeRunner {
        fn run<'a>(
            &'a self,
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            Box::pin(async move {
                if let Ok(mut guard) = self.calls.lock() {
                    guard.push(spec.clone());
                }
                if self.spawn_error_programs.iter().any(|p| p == &spec.program) {
                    return Err(ProgramError::BinaryNotFound {
                        program: spec.program.clone(),
                    });
                }
                let status_code =
                    self.exit_codes
                        .get(&spec.program)
                        .copied()
                        .unwrap_or_else(|| {
                            i32::from(self.fail_programs.iter().any(|p| p == &spec.program))
                        });
                Ok(ProgramOutput {
                    status_code,
                    stdout: Vec::new(),
                    stderr: if status_code != 0 {
                        b"simulated error".to_vec()
                    } else {
                        Vec::new()
                    },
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

    #[derive(Debug, Clone, Default)]
    struct SharedSink(Arc<Mutex<Vec<u8>>>);

    impl SharedSink {
        fn bytes(&self) -> Vec<u8> {
            self.0.lock().map_or_else(|_| Vec::new(), |g| g.clone())
        }

        fn text(&self) -> String {
            String::from_utf8_lossy(&self.bytes()).into_owned()
        }
    }

    impl Write for SharedSink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if let Ok(mut guard) = self.0.lock() {
                guard.extend_from_slice(buf);
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn sample_alert() -> CoalescedAlert {
        let ev = AlertEvent::person_needed(
            PrKey::parse("acme/web-app#95").expect("key"),
            "WEB-311 \"quoted\" \x1b[31mMark\x1b[0m months",
            "Claude asks to merge",
            "sess-1",
            AgentProvider::Claude,
            PersonNeededKind::Hold {
                hold_id: "h-1".to_owned(),
                revision: 1,
                action_kind: HoldActionKind::Merge,
            },
            Timestamp::from_second(1_774_000_000).expect("ts"),
        );
        coalesce_alerts(&[ev], false).expect("coalesced")
    }

    #[test]
    fn parses_osc11_rgb_across_bel_st_and_4_to_16_bit_channels() {
        // 16-bit Catppuccin Mocha dark (#1E1E2E) terminated by BEL.
        let bel_16 = b"\x1b]11;rgb:1e1e/1e1e/2e2e\x07\x1b[?62;22c";
        let rgb = parse_osc11_rgb(bel_16).expect("parse 16-bit BEL");
        assert_eq!(rgb, RgbColor::new(0x1E, 0x1E, 0x2E));
        assert!(rgb.is_dark());
        assert!(has_csi_da1_response(bel_16));

        // 16-bit Solarized Light (#FDF6E3) terminated by ST.
        let st_16 = b"\x1b]11;rgb:fdfd/f6f6/e3e3\x1b\\";
        let rgb_light = parse_osc11_rgb(st_16).expect("parse 16-bit ST");
        assert_eq!(rgb_light, RgbColor::new(0xFD, 0xF6, 0xE3));
        assert!(!rgb_light.is_dark());

        // 12-bit channels (0xFFF -> 255, 0x000 -> 0).
        let bit12 = b"\x1b]11;rgb:fff/000/800\x07";
        let c12 = parse_osc11_rgb(bit12).expect("parse 12-bit");
        assert_eq!(c12, RgbColor::new(255, 0, 128));

        // 8-bit and 4-bit channels.
        assert_eq!(
            parse_osc11_rgb(b"\x1b]11;rgb:28/2a/36\x1b\\"),
            Some(RgbColor::new(0x28, 0x2A, 0x36))
        );
        assert_eq!(
            parse_osc11_rgb(b"\x1b]11;rgb:f/0/f\x07"),
            Some(RgbColor::new(0xFF, 0x00, 0xFF))
        );

        // Malformed inputs fail safely to None.
        assert_eq!(parse_osc11_rgb(b"\x1b]11;rgb:12345/00/00\x07"), None);
        assert_eq!(parse_osc11_rgb(b"\x1b]11;rgb:gg/00/00\x07"), None);
        assert_eq!(parse_osc11_rgb(b"\x1b]11;rgb:ff/ff\x07"), None);
        assert_eq!(parse_osc11_rgb(b"\x1b]11;rgb:ff/ff/ff"), None);
    }

    #[test]
    fn parses_osc11_rgba_hex_and_ignores_echoed_query() {
        // Echoed query followed by real 16-bit dark reply.
        assert_eq!(
            parse_osc11_rgb(b"\x1b]11;?\x07\x1b]11;rgb:1e1e/1e1e/2e2e\x07"),
            Some(RgbColor::new(0x1E, 0x1E, 0x2E))
        );
        // Transparent terminal 4-channel rgba replies (16-bit and 8-bit, BEL and ST).
        assert_eq!(
            parse_osc11_rgb(b"\x1b]11;rgba:1e1e/1e1e/2e2e/e6e6\x07"),
            Some(RgbColor::new(0x1E, 0x1E, 0x2E))
        );
        assert_eq!(
            parse_osc11_rgb(b"\x1b]11;RGBA:ef/f1/f5/ff\x1b\\"),
            Some(RgbColor::new(0xEF, 0xF1, 0xF5))
        );
        // Hash-prefixed hex replies (#RGB, #RRGGBB, #RRRGGGBBB, #RRRRGGGGBBBB).
        assert_eq!(
            parse_osc11_rgb(b"\x1b]11;#f0f\x07"),
            Some(RgbColor::new(0xFF, 0x00, 0xFF))
        );
        assert_eq!(
            parse_osc11_rgb(b"\x1b]11;#1e1e2e\x1b\\"),
            Some(RgbColor::new(0x1E, 0x1E, 0x2E))
        );
        assert_eq!(
            parse_osc11_rgb(b"\x1b]11;#fff000800\x07"),
            Some(RgbColor::new(255, 0, 128))
        );
        assert_eq!(
            parse_osc11_rgb(b"\x1b]11;#fdfdf6f6e3e3\x1b\\"),
            Some(RgbColor::new(0xFD, 0xF6, 0xE3))
        );

        // Malformed alpha or hex lengths fail closed.
        assert_eq!(parse_osc11_rgb(b"\x1b]11;rgba:ff/00/00/zzzz\x07"), None);
        assert_eq!(parse_osc11_rgb(b"\x1b]11;rgba:ff/00/00\x07"), None);
        assert_eq!(parse_osc11_rgb(b"\x1b]11;#12345\x07"), None);
        assert_eq!(parse_osc11_rgb(b"\x1b]11;#12345g\x07"), None);
        assert_eq!(parse_osc11_rgb(b"\x1b]11;?\x07"), None);
    }

    #[test]
    fn tracks_pending_osc_state_across_bare_esc_split_st_and_interleaved_da1() {
        assert_eq!(
            probe_pending_osc_state(b"\x1b]11;rgb:1e1e/1e1e/2e2e\x07\x1b[?62;22c"),
            PendingOscState::None
        );
        assert_eq!(
            probe_pending_osc_state(b"\x1b]7501;ok\x1b\\\x1b[?62c"),
            PendingOscState::None
        );
        // Probe exited immediately after bare ESC before `]`.
        assert_eq!(
            probe_pending_osc_state(b"\x1b"),
            PendingOscState::PendingEsc
        );
        assert_eq!(
            probe_pending_osc_state(b"\x1b]11;rgb:1e1e/1e1e/2e2e\x07\x1b"),
            PendingOscState::PendingEsc
        );
        // Probe read incomplete OSC alongside interleaved DA1 (`timed_out == false`).
        assert_eq!(
            probe_pending_osc_state(b"\x1b]11;rgb:1a1a\x1b[?62;22c"),
            PendingOscState::InOsc { pending_esc: false }
        );
        // Probe stopped right after ESC inside OSC before ST backslash.
        assert_eq!(
            probe_pending_osc_state(b"\x1b]7501;version=1\x1b"),
            PendingOscState::InOsc { pending_esc: true }
        );
    }

    #[test]
    fn detects_truecolor_from_modern_term_and_term_program_while_honoring_no_color() {
        for term in [
            "xterm-rex",
            "xterm-ghostty",
            "xterm-kitty",
            "wezterm",
            "alacritty",
            "foot",
            "foot-extra",
            "rio",
            "xterm-direct",
        ] {
            let env = StubHostEnv::default().with_var("TERM", term);
            assert_eq!(
                detect_env_capabilities(&env).color_depth,
                ColorDepth::TrueColor,
                "expected TrueColor for TERM={term}"
            );
        }

        for program in [
            "Ghostty",
            "iTerm.app",
            "WezTerm",
            "vscode",
            "WarpTerminal",
            "cmux",
            "zed",
            "rex",
        ] {
            let env = StubHostEnv::default()
                .with_var("TERM", "xterm")
                .with_var("TERM_PROGRAM", program);
            assert_eq!(
                detect_env_capabilities(&env).color_depth,
                ColorDepth::TrueColor,
                "expected TrueColor for TERM_PROGRAM={program}"
            );
        }

        // Windows Terminal sets WT_SESSION (including inside WSL 2) without setting COLORTERM.
        let windows_terminal = StubHostEnv::default()
            .with_var("TERM", "xterm-256color")
            .with_var("WT_SESSION", "00000000-0000-0000-0000-000000000001");
        assert_eq!(
            detect_env_capabilities(&windows_terminal).color_depth,
            ColorDepth::TrueColor
        );

        let windows_terminal_native =
            StubHostEnv::default().with_var("WT_SESSION", "00000000-0000-0000-0000-000000000001");
        assert_eq!(
            detect_env_capabilities(&windows_terminal_native).color_depth,
            ColorDepth::TrueColor
        );

        // Empty or whitespace-only WT_SESSION must not promote color depth.
        for empty_wt in ["", "   ", "\x1b[31m  "] {
            let env = StubHostEnv::default()
                .with_var("TERM", "xterm-256color")
                .with_var("WT_SESSION", empty_wt);
            assert_eq!(
                detect_env_capabilities(&env).color_depth,
                ColorDepth::Ansi256,
                "empty/control-only WT_SESSION={empty_wt:?} must not force TrueColor"
            );
        }

        let apple_term = StubHostEnv::default()
            .with_var("TERM", "xterm")
            .with_var("TERM_PROGRAM", "Apple_Terminal");
        assert_eq!(
            detect_env_capabilities(&apple_term).color_depth,
            ColorDepth::Ansi256
        );

        // NO_COLOR and TERM=dumb still override all terminal hints (including WT_SESSION).
        let no_color = StubHostEnv::default()
            .with_var("TERM", "xterm-ghostty")
            .with_var("TERM_PROGRAM", "ghostty")
            .with_var("WT_SESSION", "00000000-0000-0000-0000-000000000001")
            .with_var("COLORTERM", "truecolor")
            .with_var("NO_COLOR", "1");
        assert_eq!(
            detect_env_capabilities(&no_color).color_depth,
            ColorDepth::NoColor
        );

        let dumb = StubHostEnv::default()
            .with_var("TERM", "dumb")
            .with_var("TERM_PROGRAM", "ghostty")
            .with_var("WT_SESSION", "00000000-0000-0000-0000-000000000001")
            .with_var("COLORTERM", "truecolor");
        assert_eq!(
            detect_env_capabilities(&dumb).color_depth,
            ColorDepth::NoColor
        );
    }

    #[test]
    fn parses_osc7501_reply_and_ignores_echoed_query() {
        assert!(!parse_osc7501_response(b"\x1b]7501;?\x1b\\"));
        assert!(!parse_osc7501_response(b"\x1b]7501;\x07"));
        assert!(parse_osc7501_response(b"\x1b]7501;version=1\x1b\\"));
        assert!(parse_osc7501_response(b"\x1b]7501;ok\x07"));
    }

    #[test]
    fn tty_probe_skips_non_tty_and_multiplexers_immediately() {
        let non_tty_env = Arc::new(
            StubHostEnv::default()
                .with_tty(false)
                .with_var("COLORTERM", "truecolor")
                .with_var("NO_COLOR", "1"),
        );
        let probe = TtyProbe::with_env(non_tty_env, TTY_PROBE_DEADLINE);
        let res = probe.probe();
        assert_eq!(res.capabilities.appearance, TerminalAppearance::Unknown);
        assert!(res.capabilities.no_color);
        assert_eq!(res.capabilities.color_depth, ColorDepth::NoColor);
        assert!(res.skipped_reason.is_some());
        assert!(!res.timed_out);

        let tmux_env = Arc::new(
            StubHostEnv::default()
                .with_tty(true)
                .with_var("TMUX", "/tmp/tmux-1000/default,123,0")
                .with_var("TERM", "tmux-256color"),
        );
        let tmux_res = TtyProbe::with_env(tmux_env, TTY_PROBE_DEADLINE).probe();
        assert!(tmux_res.capabilities.in_multiplexer);
        assert_eq!(
            tmux_res.capabilities.appearance,
            TerminalAppearance::Unknown
        );
        assert!(tmux_res.skipped_reason.is_some());
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        let input = b"foobar";
        assert_eq!(encode_base64(&input[..0]), "");
        assert_eq!(encode_base64(&input[..1]), "Zg==");
        assert_eq!(encode_base64(&input[..2]), "Zm8=");
        assert_eq!(encode_base64(&input[..3]), "Zm9v");
        assert_eq!(encode_base64(&input[..4]), "Zm9vYg==");
        assert_eq!(encode_base64(&input[..5]), "Zm9vYmE=");
        assert_eq!(encode_base64(&input[..6]), "Zm9vYmFy");
    }

    #[tokio::test]
    async fn single_channel_rex_osc7501_emits_base64_and_runs_no_os_sound() {
        let env = Arc::new(
            StubHostEnv::default()
                .with_platform(HostPlatform::MacOs)
                .with_var("REX_BLOCK", "blk-1")
                .with_binaries(["osascript", "afplay", "rex"]),
        );
        let caps = detect_env_capabilities(env.as_ref());
        assert!(caps.osc7501_supported);

        let runner = Arc::new(FakeRunner::new());
        let clock = Arc::new(FakeClock::new(
            Timestamp::from_second(1_774_000_000).expect("ts"),
        ));
        let sink = SharedSink::default();
        let host =
            SystemTerminalHost::new(caps, env, runner.clone(), clock, Box::new(sink.clone()));

        let alert = sample_alert();
        let channel = host
            .dispatch_alert(&alert, AlertConfig::default())
            .await
            .expect("dispatch");
        assert_eq!(channel, AlertDeliveryChannel::Osc7501);

        // Strictly zero OS notification or audio subprocesses invoked!
        assert_eq!(runner.recorded(), Vec::<ProgramSpec>::new());

        let emitted = sink.text();
        assert!(emitted.starts_with("\x1b]7501;state=needs_attention:kind=needed:app=riposte:"));
        assert!(emitted.ends_with("\x1b\\"));
        assert!(emitted.contains(&format!("title={}", encode_base64(alert.title.as_bytes()))));
        assert!(emitted.contains(&format!("msg={}", encode_base64(alert.message.as_bytes()))));

        // Respects notify = false even inside Rex.
        let suppressed = host
            .dispatch_alert(
                &alert,
                AlertConfig {
                    notify: false,
                    ..AlertConfig::default()
                },
            )
            .await
            .expect("suppressed");
        assert!(matches!(
            suppressed,
            AlertDeliveryChannel::Suppressed { .. }
        ));
    }

    #[tokio::test]
    async fn single_channel_macos_uses_argv_only_osascript_and_optional_afplay() {
        let env = Arc::new(
            StubHostEnv::default()
                .with_platform(HostPlatform::MacOs)
                .with_binaries(["osascript", "afplay"]),
        );
        let caps = detect_env_capabilities(env.as_ref());
        assert!(!caps.osc7501_supported);

        let runner = Arc::new(FakeRunner::new());
        let clock = Arc::new(FakeClock::new(
            Timestamp::from_second(1_774_000_000).expect("ts"),
        ));
        let sink = SharedSink::default();
        let host =
            SystemTerminalHost::new(caps, env, runner.clone(), clock, Box::new(sink.clone()));

        let alert = sample_alert();
        let ch = host
            .dispatch_alert(&alert, AlertConfig::default())
            .await
            .expect("dispatch macos");
        assert_eq!(ch, AlertDeliveryChannel::OsNative { with_sound: true });
        assert!(
            sink.bytes().is_empty(),
            "must not also emit BEL or OSC 7501"
        );

        let calls = runner.recorded();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].program, "osascript");
        // Verify AppleScript source is static and NEVER interpolates alert title/message!
        assert_eq!(calls[0].args[0], "-e");
        assert_eq!(calls[0].args[1], MACOS_NOTIFY_APPLESCRIPT);
        assert_eq!(calls[0].args[2], "--");
        assert_eq!(calls[0].args[3], alert.title);
        assert_eq!(calls[0].args[4], alert.message);
        assert_eq!(calls[1].program, "afplay");
        assert_eq!(calls[1].args, vec![MACOS_SYSTEM_SOUND_PATH]);
    }

    #[tokio::test]
    async fn single_channel_linux_uses_notify_send_and_pw_play_with_cleanup() {
        let env = Arc::new(
            StubHostEnv::default()
                .with_platform(HostPlatform::Linux)
                .with_binaries(["notify-send", "pw-play"]),
        );
        let caps = detect_env_capabilities(env.as_ref());
        let runner = Arc::new(FakeRunner::new());
        let clock = Arc::new(FakeClock::new(
            Timestamp::from_second(1_774_000_000).expect("ts"),
        ));
        let sink = SharedSink::default();
        let host =
            SystemTerminalHost::new(caps, env, runner.clone(), clock, Box::new(sink.clone()));

        let alert = sample_alert();
        let ch = host
            .dispatch_alert(&alert, AlertConfig::default())
            .await
            .expect("dispatch linux");
        assert_eq!(ch, AlertDeliveryChannel::OsNative { with_sound: true });

        let calls = runner.recorded();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].program, "notify-send");
        assert_eq!(calls[0].args, vec!["--", &alert.title, &alert.message]);
        assert_eq!(calls[1].program, "pw-play");
        let wav_path = PathBuf::from(&calls[1].args[0]);
        assert!(
            !wav_path.exists(),
            "temporary chime WAV must be deleted immediately after playback"
        );
    }

    #[tokio::test]
    async fn ssh_session_falls_back_strictly_to_terminal_bel_when_sound_enabled() {
        let env = Arc::new(
            StubHostEnv::default()
                .with_platform(HostPlatform::MacOs)
                .with_var("SSH_CONNECTION", "10.0.0.1 54321 10.0.0.2 22")
                .with_binaries(["osascript", "afplay"]),
        );
        let caps = detect_env_capabilities(env.as_ref());
        assert!(caps.over_ssh);

        let runner = Arc::new(FakeRunner::new());
        let clock = Arc::new(FakeClock::new(
            Timestamp::from_second(1_774_000_000).expect("ts"),
        ));
        let sink = SharedSink::default();
        let host =
            SystemTerminalHost::new(caps, env, runner.clone(), clock, Box::new(sink.clone()));

        let alert = sample_alert();
        let ch = host
            .dispatch_alert(&alert, AlertConfig::default())
            .await
            .expect("dispatch ssh");
        assert_eq!(ch, AlertDeliveryChannel::TerminalBel);
        assert!(
            runner.recorded().is_empty(),
            "must not call desktop tools over SSH"
        );
        assert_eq!(sink.bytes(), b"\x07");

        // Sound disabled over SSH suppresses BEL.
        let ch_quiet = host
            .dispatch_alert(
                &alert,
                AlertConfig {
                    sound: false,
                    ..AlertConfig::default()
                },
            )
            .await
            .expect("ssh sound off");
        assert!(matches!(ch_quiet, AlertDeliveryChannel::Suppressed { .. }));
        assert_eq!(sink.bytes(), b"\x07");
    }

    #[test]
    fn osc7577_resume_signs_with_sha256_redacts_token_and_skips_when_absent() {
        let token = "super-secret-resume-token-123";
        let env = Arc::new(StubHostEnv::default().with_var("OSC7577_TOKEN", token));
        let caps = detect_env_capabilities(env.as_ref());
        assert!(caps.osc7577_enabled);

        let runner = Arc::new(FakeRunner::new());
        let clock = Arc::new(FakeClock::new(
            Timestamp::from_second(1_774_000_000).expect("ts"),
        ));
        let sink = SharedSink::default();
        let host = SystemTerminalHost::new(caps, env, runner, clock, Box::new(sink.clone()));

        // Debug output MUST redact the token.
        let debug_repr = format!("{host:?}");
        assert!(!debug_repr.contains(token));
        assert!(debug_repr.contains("<redacted>"));

        let emitted = host
            .emit_resume(
                4242,
                &["riposte".to_owned(), "--demo".to_owned()],
                Some(Path::new("/tmp/acme")),
            )
            .expect("emit resume");
        assert!(emitted);

        let seq = sink.text();
        assert!(!seq.contains(token), "OSC 7577 must NEVER expose raw token");
        let expected_body = format!(
            "pid=4242:time=1774000000:argv={},{} :cwd={}",
            encode_base64(b"riposte"),
            encode_base64(b"--demo"),
            encode_base64(b"/tmp/acme"),
        )
        .replace(" :cwd=", ":cwd=");
        let expected_mac = sha256_hex(format!("{expected_body}:{token}").as_bytes());
        assert_eq!(
            seq,
            format!("\x1b]7577;{expected_body}:mac={expected_mac}\x1b\\")
        );

        assert!(host.clear_resume().expect("clear resume"));
        assert!(sink.text().ends_with("\x1b]7577;clear=1\x1b\\"));

        // Without OSC7577_TOKEN, skip silently.
        let no_token_env = Arc::new(StubHostEnv::default());
        let no_token_caps = detect_env_capabilities(no_token_env.as_ref());
        assert!(!no_token_caps.osc7577_enabled);
        let sink2 = SharedSink::default();
        let host2 = SystemTerminalHost::new(
            no_token_caps,
            no_token_env,
            Arc::new(FakeRunner::new()),
            Arc::new(FakeClock::new(Timestamp::UNIX_EPOCH)),
            Box::new(sink2.clone()),
        );
        assert!(
            !host2
                .emit_resume(1, &["riposte".to_owned()], None)
                .expect("skip")
        );
        assert!(!host2.clear_resume().expect("skip clear"));
        assert_eq!(sink2.bytes(), Vec::<u8>::new());
    }

    #[tokio::test]
    async fn browser_open_uses_pr_key_github_url_and_rex_open_with_os_fallback() {
        let pr = PrKey::parse("acme/web-app#95").expect("key");
        let expected_url = "https://github.com/acme/web-app/pull/95";

        // Inside Rex when `rex open` fails -> falls back to `open` on macOS.
        let env = Arc::new(
            StubHostEnv::default()
                .with_platform(HostPlatform::MacOs)
                .with_var("REX_BLOCK", "blk-9")
                .with_binaries(["rex", "open"]),
        );
        let caps = detect_env_capabilities(env.as_ref());
        let runner = Arc::new(FakeRunner::failing(&["rex"]));
        let host = SystemTerminalHost::new(
            caps,
            env,
            runner.clone(),
            Arc::new(FakeClock::new(Timestamp::UNIX_EPOCH)),
            Box::new(SharedSink::default()),
        );

        let opened = host.open_pr_url(&pr).await.expect("fallback open");
        assert_eq!(opened, expected_url);
        let calls = runner.recorded();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].program, "rex");
        assert_eq!(calls[0].args, vec!["open", expected_url]);
        assert_eq!(calls[1].program, "open");
        assert_eq!(calls[1].args, vec![expected_url]);

        // Outside Rex on Linux -> calls `xdg-open` directly.
        let linux_env = Arc::new(
            StubHostEnv::default()
                .with_platform(HostPlatform::Linux)
                .with_binaries(["xdg-open"]),
        );
        let linux_runner = Arc::new(FakeRunner::new());
        let linux_host = SystemTerminalHost::new(
            detect_env_capabilities(linux_env.as_ref()),
            linux_env,
            linux_runner.clone(),
            Arc::new(FakeClock::new(Timestamp::UNIX_EPOCH)),
            Box::new(SharedSink::default()),
        );
        assert_eq!(
            linux_host.open_pr_url(&pr).await.expect("xdg-open"),
            expected_url
        );
        assert_eq!(linux_runner.recorded()[0].program, "xdg-open");
        assert_eq!(linux_runner.recorded()[0].args, vec![expected_url]);
    }

    #[tokio::test]
    async fn wsl2_browser_open_uses_explorer_and_wslview_cleanly() {
        let pr = PrKey::parse("acme/web-app#95").expect("key");
        let expected_url = "https://github.com/acme/web-app/pull/95";

        // WSL detection requires Linux + non-empty WSL_DISTRO_NAME or WSL_INTEROP.
        let mac_with_wsl_var = StubHostEnv::default()
            .with_platform(HostPlatform::MacOs)
            .with_var("WSL_DISTRO_NAME", "Ubuntu-26.04");
        assert!(!detect_env_capabilities(&mac_with_wsl_var).in_wsl);
        let linux_blank_wsl = StubHostEnv::default()
            .with_platform(HostPlatform::Linux)
            .with_var("WSL_DISTRO_NAME", "   ");
        assert!(!detect_env_capabilities(&linux_blank_wsl).in_wsl);

        // Fresh WSL 2 (no BROWSER, no wslview, no xdg-open): uses explorer.exe fallback path
        // and treats Windows explorer.exe exit status 1 as success.
        let fresh_wsl_env = Arc::new(
            StubHostEnv::default()
                .with_platform(HostPlatform::Linux)
                .with_var("WSL_DISTRO_NAME", "Ubuntu-26.04")
                .with_wsl_explorer(WSL_EXPLORER_FALLBACK_PATH),
        );
        let fresh_caps = detect_env_capabilities(fresh_wsl_env.as_ref());
        assert!(fresh_caps.in_wsl);
        let fresh_runner =
            Arc::new(FakeRunner::new().with_exit_code(WSL_EXPLORER_FALLBACK_PATH, 1));
        let fresh_host = SystemTerminalHost::new(
            fresh_caps,
            fresh_wsl_env,
            fresh_runner.clone(),
            Arc::new(FakeClock::new(Timestamp::UNIX_EPOCH)),
            Box::new(SharedSink::default()),
        );
        assert_eq!(
            fresh_host.open_pr_url(&pr).await.expect("wsl explorer"),
            expected_url
        );
        let calls = fresh_runner.recorded();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].program, WSL_EXPLORER_FALLBACK_PATH);
        assert_eq!(calls[0].args, vec![expected_url]);

        // WSL 2 with wslview on PATH (no BROWSER): uses wslview directly.
        let wslview_env = Arc::new(
            StubHostEnv::default()
                .with_platform(HostPlatform::Linux)
                .with_var("WSL_INTEROP", "/run/WSL/12_interop")
                .with_binaries(["wslview", "explorer.exe"]),
        );
        let wslview_runner = Arc::new(FakeRunner::new());
        let wslview_host = SystemTerminalHost::new(
            detect_env_capabilities(wslview_env.as_ref()),
            wslview_env,
            wslview_runner.clone(),
            Arc::new(FakeClock::new(Timestamp::UNIX_EPOCH)),
            Box::new(SharedSink::default()),
        );
        assert_eq!(
            wslview_host.open_pr_url(&pr).await.expect("wslview"),
            expected_url
        );
        assert_eq!(wslview_runner.recorded().len(), 1);
        assert_eq!(wslview_runner.recorded()[0].program, "wslview");
        assert_eq!(wslview_runner.recorded()[0].args, vec![expected_url]);
    }

    #[tokio::test]
    async fn wsl2_browser_open_honors_browser_override_and_fallbacks() {
        let pr = PrKey::parse("acme/web-app#95").expect("key");
        let expected_url = "https://github.com/acme/web-app/pull/95";

        // Explicit BROWSER + xdg-open falls back cleanly: xdg-open -> wslview -> explorer.exe (exit 1).
        let chain_env = Arc::new(
            StubHostEnv::default()
                .with_platform(HostPlatform::Linux)
                .with_var("WSL_DISTRO_NAME", "Ubuntu-26.04")
                .with_var("BROWSER", "custom-browser")
                .with_binaries(["xdg-open", "wslview", "explorer.exe"]),
        );
        let chain_runner = Arc::new(
            FakeRunner::failing(&["xdg-open", "wslview"]).with_exit_code("explorer.exe", 1),
        );
        let chain_host = SystemTerminalHost::new(
            detect_env_capabilities(chain_env.as_ref()),
            chain_env,
            chain_runner.clone(),
            Arc::new(FakeClock::new(Timestamp::UNIX_EPOCH)),
            Box::new(SharedSink::default()),
        );
        assert_eq!(
            chain_host.open_pr_url(&pr).await.expect("chain fallback"),
            expected_url
        );
        let chain_programs: Vec<String> = chain_runner
            .recorded()
            .into_iter()
            .map(|c| c.program)
            .collect();
        assert_eq!(chain_programs, vec!["xdg-open", "wslview", "explorer.exe"]);

        // explorer.exe returning non-0/1 failure falls back to xdg-open (WSLg browser).
        let wslg_env = Arc::new(
            StubHostEnv::default()
                .with_platform(HostPlatform::Linux)
                .with_var("WSL_DISTRO_NAME", "Ubuntu-26.04")
                .with_binaries(["explorer.exe", "xdg-open"]),
        );
        let wslg_runner = Arc::new(FakeRunner::new().with_exit_code("explorer.exe", 2));
        let wslg_host = SystemTerminalHost::new(
            detect_env_capabilities(wslg_env.as_ref()),
            wslg_env,
            wslg_runner.clone(),
            Arc::new(FakeClock::new(Timestamp::UNIX_EPOCH)),
            Box::new(SharedSink::default()),
        );
        assert_eq!(
            wslg_host.open_pr_url(&pr).await.expect("wslg xdg-open"),
            expected_url
        );
        let wslg_programs: Vec<String> = wslg_runner
            .recorded()
            .into_iter()
            .map(|c| c.program)
            .collect();
        assert_eq!(wslg_programs, vec!["explorer.exe", "xdg-open"]);

        // No working opener fails cleanly with canonical URL.
        let no_opener_env = Arc::new(
            StubHostEnv::default()
                .with_platform(HostPlatform::Linux)
                .with_var("WSL_DISTRO_NAME", "Ubuntu-26.04"),
        );
        let no_opener_host = SystemTerminalHost::new(
            detect_env_capabilities(no_opener_env.as_ref()),
            no_opener_env,
            Arc::new(FakeRunner::new()),
            Arc::new(FakeClock::new(Timestamp::UNIX_EPOCH)),
            Box::new(SharedSink::default()),
        );
        let err = no_opener_host
            .open_pr_url(&pr)
            .await
            .expect_err("no opener");
        assert!(
            matches!(err, HostError::BrowserFailed(ref msg) if msg.contains(expected_url)),
            "expected BrowserFailed containing canonical URL, got: {err:?}"
        );
    }

    #[test]
    fn tab_title_osc0_never_contains_external_text() {
        let sink = SharedSink::default();
        let host = SystemTerminalHost::new(
            HostCapabilities::default(),
            Arc::new(StubHostEnv::default()),
            Arc::new(FakeRunner::new()),
            Arc::new(FakeClock::new(Timestamp::UNIX_EPOCH)),
            Box::new(sink.clone()),
        );
        host.set_tab_title(3, true).expect("title 3");
        host.set_tab_title(0, false).expect("title 0");
        assert_eq!(sink.text(), "\x1b]0;🤺 (3) Riposte\x07\x1b]0;Riposte\x07");
    }

    #[tokio::test]
    async fn stdout_tty_guard_blocks_osc_and_bel_when_stdout_is_not_a_tty() {
        let env = Arc::new(
            StubHostEnv::default()
                .with_tty(false)
                .with_platform(HostPlatform::MacOs)
                .with_var("REX_BLOCK", "blk-1")
                .with_var("OSC7577_TOKEN", "secret-token")
                .with_var("SSH_CONNECTION", "10.0.0.1 1 10.0.0.2 22"),
        );
        let caps = detect_env_capabilities(env.as_ref());
        let sink = SharedSink::default();
        let host = SystemTerminalHost::new(
            caps,
            env,
            Arc::new(FakeRunner::new()),
            Arc::new(FakeClock::new(
                Timestamp::from_second(1_774_000_000).expect("ts"),
            )),
            Box::new(sink.clone()),
        )
        .with_stdout_tty_guard(true);

        host.set_tab_title(4, true).expect("guarded tab title");
        assert!(
            !host
                .emit_resume(123, &["riposte".to_owned()], None)
                .expect("guarded resume")
        );
        assert!(!host.clear_resume().expect("guarded clear"));
        let ch = host
            .dispatch_alert(&sample_alert(), AlertConfig::default())
            .await
            .expect("guarded alert");
        assert!(matches!(ch, AlertDeliveryChannel::Suppressed { .. }));
        assert!(
            sink.bytes().is_empty(),
            "non-TTY guarded stdout must never receive OSC or BEL bytes"
        );
    }

    #[tokio::test]
    async fn failing_native_notifications_fall_back_without_reporting_os_native_or_playing_audio() {
        let alert = sample_alert();
        let clock = Arc::new(FakeClock::new(
            Timestamp::from_second(1_774_000_000).expect("ts"),
        ));

        // 1. Failing macOS `osascript` (exit 1) with sound enabled -> falls back to BEL, NEVER calls afplay.
        let mac_env = Arc::new(
            StubHostEnv::default()
                .with_platform(HostPlatform::MacOs)
                .with_binaries(["osascript", "afplay"]),
        );
        let mac_runner = Arc::new(FakeRunner::failing(&["osascript"]));
        let mac_sink = SharedSink::default();
        let mac_host = SystemTerminalHost::new(
            detect_env_capabilities(mac_env.as_ref()),
            mac_env.clone(),
            mac_runner.clone(),
            clock.clone(),
            Box::new(mac_sink.clone()),
        );
        let ch = mac_host
            .dispatch_alert(&alert, AlertConfig::default())
            .await
            .expect("macos fallback");
        assert_eq!(ch, AlertDeliveryChannel::TerminalBel);
        assert_eq!(mac_sink.bytes(), b"\x07");
        let mac_calls = mac_runner.recorded();
        assert_eq!(mac_calls.len(), 1);
        assert_eq!(mac_calls[0].program, "osascript");

        // 2. Failing macOS `osascript` with sound disabled -> Suppressed, no BEL, no afplay.
        let ch_muted = mac_host
            .dispatch_alert(
                &alert,
                AlertConfig {
                    sound: false,
                    ..AlertConfig::default()
                },
            )
            .await
            .expect("macos muted fallback");
        assert!(matches!(ch_muted, AlertDeliveryChannel::Suppressed { .. }));
        assert_eq!(mac_sink.bytes(), b"\x07");

        // 3. Spawn error on `osascript` -> falls back to BEL, never reports OsNative or calls afplay.
        let spawn_err_runner = Arc::new(FakeRunner::spawn_failing(&["osascript"]));
        let spawn_err_sink = SharedSink::default();
        let spawn_err_host = SystemTerminalHost::new(
            detect_env_capabilities(mac_env.as_ref()),
            mac_env,
            spawn_err_runner.clone(),
            clock.clone(),
            Box::new(spawn_err_sink.clone()),
        );
        let ch_spawn = spawn_err_host
            .dispatch_alert(&alert, AlertConfig::default())
            .await
            .expect("spawn error fallback");
        assert_eq!(ch_spawn, AlertDeliveryChannel::TerminalBel);
        assert_eq!(spawn_err_sink.bytes(), b"\x07");
        assert_eq!(spawn_err_runner.recorded().len(), 1);

        // 4. Failing Linux `notify-send` (exit 1) with sound enabled -> falls back to BEL, NEVER calls pw-play.
        let linux_env = Arc::new(
            StubHostEnv::default()
                .with_platform(HostPlatform::Linux)
                .with_binaries(["notify-send", "pw-play"]),
        );
        let linux_runner = Arc::new(FakeRunner::failing(&["notify-send"]));
        let linux_sink = SharedSink::default();
        let linux_host = SystemTerminalHost::new(
            detect_env_capabilities(linux_env.as_ref()),
            linux_env,
            linux_runner.clone(),
            clock,
            Box::new(linux_sink.clone()),
        );
        let ch_linux = linux_host
            .dispatch_alert(&alert, AlertConfig::default())
            .await
            .expect("linux fallback");
        assert_eq!(ch_linux, AlertDeliveryChannel::TerminalBel);
        assert_eq!(linux_sink.bytes(), b"\x07");
        let linux_calls = linux_runner.recorded();
        assert_eq!(linux_calls.len(), 1);
        assert_eq!(linux_calls[0].program, "notify-send");
    }

    #[test]
    fn osc7577_resume_sanitizes_ansi_bidi_and_control_bytes_before_base64() {
        let token = "resume-signing-secret";
        let hostile_argv = vec![
            "\x1b[31mriposte\x1b[0m".to_owned(),
            "--flag\u{202E}spoof\n\x07".to_owned(),
        ];
        let hostile_cwd = Path::new("/tmp/\x1b]0;evil\x07dir\u{202E}name\r\n");

        let seq =
            format_osc7577_resume(999, 1_774_000_000, &hostile_argv, Some(hostile_cwd), token)
                .expect("osc7577 sequence");

        let clean_arg0 = clean_single_line(&hostile_argv[0]);
        let clean_arg1 = clean_single_line(&hostile_argv[1]);
        let clean_cwd = clean_single_line(&hostile_cwd.to_string_lossy());
        assert_eq!(clean_arg0, "riposte");
        assert!(!clean_arg1.contains('\u{202E}'));
        assert!(!clean_arg1.contains('\x07'));
        assert!(!clean_cwd.contains('\x1b'));
        assert!(!clean_cwd.contains('\u{202E}'));

        let expected_body = format!(
            "pid=999:time=1774000000:argv={},{} :cwd={}",
            encode_base64(clean_arg0.as_bytes()),
            encode_base64(clean_arg1.as_bytes()),
            encode_base64(clean_cwd.as_bytes()),
        )
        .replace(" :cwd=", ":cwd=");
        let expected_mac = sha256_hex(format!("{expected_body}:{token}").as_bytes());
        assert_eq!(
            seq,
            format!("\x1b]7577;{expected_body}:mac={expected_mac}\x1b\\")
        );
    }

    #[cfg(unix)]
    #[test]
    fn nonblocking_tty_probe_enforces_hard_deadline_on_stalled_read_and_write() {
        use std::io::{Read as _, Write as _};
        use std::os::fd::AsFd;
        use std::os::unix::net::UnixStream;

        // 1. Silent peer (never sends a reply): read loop times out cleanly within hard deadline.
        let (local, _silent_peer) = UnixStream::pair().expect("socket pair");
        local.set_nonblocking(true).expect("nonblocking");
        let started = Instant::now();
        let (bytes, timed_out) = probe_nonblocking_rw(
            local.as_fd(),
            local.as_fd(),
            started + Duration::from_millis(30),
        );
        assert!(timed_out);
        assert_eq!(bytes, Vec::<u8>::new());
        assert!(started.elapsed() < Duration::from_millis(250));

        // 2. Responsive peer replies with OSC 11 + OSC 7501 + DA1 -> returns immediately without timeout.
        let (local2, mut peer2) = UnixStream::pair().expect("socket pair 2");
        local2.set_nonblocking(true).expect("nonblocking 2");
        let responder = std::thread::spawn(move || {
            let mut q = [0u8; 64];
            let _ = peer2.read(&mut q);
            let _ = peer2.write_all(b"\x1b]11;rgb:1e1e/1e1e/2e2e\x07\x1b]7501;ok\x1b\\\x1b[?62c");
        });
        let (reply, timed_out2) = probe_nonblocking_rw(
            local2.as_fd(),
            local2.as_fd(),
            Instant::now() + TTY_PROBE_DEADLINE,
        );
        responder.join().expect("join responder");
        assert!(!timed_out2);
        assert_eq!(
            parse_osc11_rgb(&reply),
            Some(RgbColor::new(0x1E, 0x1E, 0x2E))
        );
        assert!(parse_osc7501_response(&reply));

        // 3. Saturated send buffer: write loop hits PollFlags::OUT timeout without blocking.
        let (mut local3, _stalled_peer3) = UnixStream::pair().expect("socket pair 3");
        local3.set_nonblocking(true).expect("nonblocking 3");
        let filler = [0u8; 4096];
        loop {
            match local3.write(&filler) {
                Ok(0) => break,
                Ok(_) => {}
                Err(err) => {
                    assert_eq!(
                        err.kind(),
                        io::ErrorKind::WouldBlock,
                        "unexpected fill error: {err}"
                    );
                    break;
                }
            }
        }
        let started3 = Instant::now();
        let (_bytes3, timed_out3) = probe_nonblocking_rw(
            local3.as_fd(),
            local3.as_fd(),
            started3 + Duration::from_millis(30),
        );
        assert!(
            timed_out3,
            "stalled write must terminate cleanly at deadline"
        );
        assert!(started3.elapsed() < Duration::from_millis(250));

        // 4. Split reply chunks (OSC 11 arrives before DA1 in a separate write): collects both.
        let (local4, mut peer4) = UnixStream::pair().expect("socket pair 4");
        local4.set_nonblocking(true).expect("nonblocking 4");
        let split_responder = std::thread::spawn(move || {
            let mut q = [0u8; 64];
            let _ = peer4.read(&mut q);
            let _ = peer4.write_all(b"\x1b]11;rgb:1e1e/1e1e/2e2e\x07");
            std::thread::sleep(Duration::from_millis(10));
            let _ = peer4.write_all(b"\x1b[?62;22c");
        });
        let (reply4, timed_out4) = probe_nonblocking_rw(
            local4.as_fd(),
            local4.as_fd(),
            Instant::now() + TTY_PROBE_DEADLINE,
        );
        split_responder.join().expect("join split responder");
        assert!(!timed_out4);
        assert_eq!(
            parse_osc11_rgb(&reply4),
            Some(RgbColor::new(0x1E, 0x1E, 0x2E))
        );
    }

    #[test]
    fn temp_wav_file_unlinks_path_when_write_or_flush_fails() {
        struct FailOnWrite;
        impl Write for FailOnWrite {
            fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("simulated disk full"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        struct FailOnFlush;
        impl Write for FailOnFlush {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::Error::other("simulated flush failure"))
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");

        let p1 = dir.path().join("fail-write.wav");
        fs::write(&p1, b"").expect("create placeholder 1");
        let res1 =
            TempWavFile::write_guarded(TempWavFile { path: p1.clone() }, &mut FailOnWrite, b"RIFF");
        assert!(res1.is_err());
        assert!(!p1.exists(), "temp WAV must be unlinked when write fails");

        let p2 = dir.path().join("fail-flush.wav");
        fs::write(&p2, b"").expect("create placeholder 2");
        let res2 =
            TempWavFile::write_guarded(TempWavFile { path: p2.clone() }, &mut FailOnFlush, b"RIFF");
        assert!(res2.is_err());
        assert!(!p2.exists(), "temp WAV must be unlinked when flush fails");
    }

    #[tokio::test]
    async fn open_release_url_builds_validated_github_tag_url() {
        let version = ReleaseVersion::parse("v0.7.0").expect("valid version");
        let recording = RecordingHost::new(HostCapabilities::default());
        let url = recording
            .open_release_url(&version)
            .await
            .expect("recording host succeeds");
        assert_eq!(
            url,
            "https://github.com/zunh-dev/riposte/releases/tag/v0.7.0"
        );
        assert_eq!(recording.recorded_opened_releases(), vec![version]);
    }

    #[tokio::test]
    async fn play_alert_sound_runs_platform_audio_without_osascript_or_notify_send() {
        let mac_runner = Arc::new(FakeRunner::new());
        let mac_env = Arc::new(
            StubHostEnv::default()
                .with_platform(HostPlatform::MacOs)
                .with_binaries(["afplay"]),
        );
        let mac_caps = HostCapabilities {
            platform: HostPlatform::MacOs,
            ..HostCapabilities::default()
        };
        let mac_host = SystemTerminalHost::new(
            mac_caps.clone(),
            mac_env,
            mac_runner.clone(),
            Arc::new(FakeClock::new(Timestamp::UNIX_EPOCH)),
            Box::new(io::sink()),
        );
        assert!(mac_host.play_alert_sound().await);
        let calls = mac_runner.recorded();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].program, "afplay");
        assert_eq!(calls[0].args, vec![MACOS_SYSTEM_SOUND_PATH]);

        let linux_runner = Arc::new(FakeRunner::new());
        let linux_env = Arc::new(
            StubHostEnv::default()
                .with_platform(HostPlatform::Linux)
                .with_binaries(["pw-play"]),
        );
        let linux_caps = HostCapabilities {
            platform: HostPlatform::Linux,
            ..HostCapabilities::default()
        };
        let linux_host = SystemTerminalHost::new(
            linux_caps,
            linux_env,
            linux_runner.clone(),
            Arc::new(FakeClock::new(Timestamp::UNIX_EPOCH)),
            Box::new(io::sink()),
        );
        assert!(linux_host.play_alert_sound().await);
        let linux_calls = linux_runner.recorded();
        assert_eq!(linux_calls.len(), 1);
        assert_eq!(linux_calls[0].program, "pw-play");

        // Negative cases: missing binary, non-zero exit status, and unsupported platform.
        let missing_host = SystemTerminalHost::new(
            mac_caps.clone(),
            Arc::new(StubHostEnv::default().with_platform(HostPlatform::MacOs)),
            Arc::new(FakeRunner::new()),
            Arc::new(FakeClock::new(Timestamp::UNIX_EPOCH)),
            Box::new(io::sink()),
        );
        assert!(!missing_host.play_alert_sound().await);

        let failing_host = SystemTerminalHost::new(
            mac_caps,
            Arc::new(
                StubHostEnv::default()
                    .with_platform(HostPlatform::MacOs)
                    .with_binaries(["afplay"]),
            ),
            Arc::new(FakeRunner::failing(&["afplay"])),
            Arc::new(FakeClock::new(Timestamp::UNIX_EPOCH)),
            Box::new(io::sink()),
        );
        assert!(!failing_host.play_alert_sound().await);

        let other_host = SystemTerminalHost::new(
            HostCapabilities {
                platform: HostPlatform::Other,
                ..HostCapabilities::default()
            },
            Arc::new(StubHostEnv::default().with_platform(HostPlatform::Other)),
            Arc::new(FakeRunner::new()),
            Arc::new(FakeClock::new(Timestamp::UNIX_EPOCH)),
            Box::new(io::sink()),
        );
        assert!(!other_host.play_alert_sound().await);
    }
}

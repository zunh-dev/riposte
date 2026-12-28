//! Pure semantic release version parsing, comparison, and validated release URLs.

use std::cmp::Ordering;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::clean::{clean_single_line, truncate_graphemes};

/// Canonical GitHub repository slug hosting Riposte releases.
pub const RELEASE_REPO: &str = "zunh-dev/riposte";

/// Maximum number of highlight bullets kept in [`ReleaseNotes`].
pub const MAX_RELEASE_HIGHLIGHTS: usize = 8;

/// Maximum display width for a release summary paragraph.
pub const MAX_RELEASE_SUMMARY_WIDTH: usize = 280;

/// Maximum display width for a single highlight headline.
pub const MAX_RELEASE_HEADLINE_WIDTH: usize = 100;

/// Maximum display width for a single highlight detail body.
pub const MAX_RELEASE_DETAIL_WIDTH: usize = 360;

/// Maximum display width for a compact notification preview.
pub const MAX_RELEASE_PREVIEW_WIDTH: usize = 140;

const MAX_RAW_RELEASE_BODY_BYTES: usize = 64 * 1024;
const MAX_LINK_LABEL_SCAN_BYTES: usize = 512;
const MAX_LINK_URL_SCAN_BYTES: usize = 2048;
const MAX_HTML_TAG_SCAN_BYTES: usize = 512;

/// Strictly validated Riposte release version (`major.minor.patch` or `major.minor.patch-rc.N`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReleaseVersion {
    /// Major version component.
    pub major: u64,
    /// Minor version component.
    pub minor: u64,
    /// Patch version component.
    pub patch: u64,
    /// Optional release candidate number (`-rc.<n>`).
    pub rc: Option<u64>,
}

fn parse_strict_num(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if part.len() > 1 && part.starts_with('0') {
        return None;
    }
    part.parse::<u64>().ok()
}

impl ReleaseVersion {
    /// Parses a Riposte `SemVer` string with an optional single leading `v`
    /// (for example, `0.6.4`, `v0.7.0`, or `v0.7.0-rc.1`).
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let body = trimmed.strip_prefix('v').unwrap_or(trimmed);
        let (core, rc) = match body.split_once('-') {
            Some((core, suffix)) => {
                let rc_num = suffix.strip_prefix("rc.").and_then(parse_strict_num)?;
                (core, Some(rc_num))
            }
            None => (body, None),
        };
        let mut parts = core.split('.');
        let major = parse_strict_num(parts.next()?)?;
        let minor = parse_strict_num(parts.next()?)?;
        let patch = parse_strict_num(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            rc,
        })
    }

    /// Returns `true` when this version is a release candidate (`-rc.N`).
    pub const fn is_prerelease(self) -> bool {
        self.rc.is_some()
    }

    /// Returns `true` when `self` should be offered as an upgrade over `current`.
    ///
    /// Stable installations ignore release candidates; pre-release installations see newer
    /// pre-releases and stable releases.
    pub fn is_newer_than(self, current: Self) -> bool {
        if self.is_prerelease() && !current.is_prerelease() {
            return false;
        }
        self > current
    }

    /// Returns the Git tag string (for example, `v0.7.0`).
    pub fn tag(self) -> String {
        format!("v{self}")
    }

    /// Returns the strictly validated GitHub release URL for this version.
    pub fn github_release_url(self) -> String {
        format!("https://github.com/{RELEASE_REPO}/releases/tag/v{self}")
    }
}

impl Ord for ReleaseVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.rc, other.rc) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(&b),
            })
    }
}

impl PartialOrd for ReleaseVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for ReleaseVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(rc) = self.rc {
            write!(f, "-rc.{rc}")?;
        }
        Ok(())
    }
}

/// Single sanitized highlight item extracted from a GitHub Release body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseHighlight {
    /// Optional bold lead-in headline (for example, `"Unified desktop notifications"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Plain-text highlight body (never raw HTML or executable links).
    pub detail: String,
}

/// Sanitized, bounded summary and highlights extracted from a GitHub Release body.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ReleaseNotes {
    /// Optional intro summary paragraph before the first section heading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Bounded list of highlight items extracted from the release notes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub highlights: Vec<ReleaseHighlight>,
    /// `true` when additional highlight bullets existed beyond [`MAX_RELEASE_HIGHLIGHTS`].
    #[serde(default)]
    pub truncated: bool,
}

impl ReleaseNotes {
    /// Parses a GitHub Release Markdown body into bounded, sanitized plain-text highlights.
    ///
    /// Returns `None` when the body contains neither an intro summary nor any usable highlight
    /// items (for example an empty or install-boilerplate-only release body).
    pub fn parse(raw_body: &str) -> Option<Self> {
        let bounded = bound_utf8_prefix(raw_body, MAX_RAW_RELEASE_BODY_BYTES);
        let normalized = bounded.replace("\r\n", "\n").replace('\r', "\n");
        let without_comments = strip_html_comments(&normalized);
        let (summary_lines, section_bullets, intro_bullets) =
            extract_summary_and_bullets(&without_comments);

        let summary = if summary_lines.is_empty() {
            None
        } else {
            let joined = summary_lines.join(" ");
            let cleaned = clean_single_line(&flatten_markdown(&joined));
            (!cleaned.is_empty())
                .then(|| truncate_graphemes(&cleaned, MAX_RELEASE_SUMMARY_WIDTH, "…"))
        };

        let raw_bullets = if section_bullets.is_empty() {
            intro_bullets
        } else {
            section_bullets
        };
        let (highlights, truncated) = collect_highlights(raw_bullets);

        if summary.is_none() && highlights.is_empty() {
            None
        } else {
            Some(Self {
                summary,
                highlights,
                truncated,
            })
        }
    }

    /// Re-sanitizes and re-bounds an already deserialized [`ReleaseNotes`] record (for example
    /// when reading `update-check.json` from disk).
    pub fn sanitize(self) -> Option<Self> {
        let summary = self
            .summary
            .map(|s| clean_single_line(&s))
            .filter(|s| !s.is_empty())
            .map(|s| truncate_graphemes(&s, MAX_RELEASE_SUMMARY_WIDTH, "…"));

        let mut highlights = Vec::new();
        let mut truncated = self.truncated;
        for item in self.highlights {
            let title = item
                .title
                .map(|t| clean_single_line(&t))
                .filter(|t| !t.is_empty())
                .map(|t| truncate_graphemes(&t, MAX_RELEASE_HEADLINE_WIDTH, "…"));
            let detail = clean_single_line(&item.detail);
            let normalized = if detail.is_empty() {
                title.map(|t| ReleaseHighlight {
                    title: None,
                    detail: truncate_graphemes(&t, MAX_RELEASE_DETAIL_WIDTH, "…"),
                })
            } else {
                Some(ReleaseHighlight {
                    title,
                    detail: truncate_graphemes(&detail, MAX_RELEASE_DETAIL_WIDTH, "…"),
                })
            };
            let Some(clean_item) = normalized else {
                continue;
            };
            if highlights.len() < MAX_RELEASE_HIGHLIGHTS {
                highlights.push(clean_item);
            } else {
                truncated = true;
                break;
            }
        }

        if summary.is_none() && highlights.is_empty() {
            None
        } else {
            Some(Self {
                summary,
                highlights,
                truncated,
            })
        }
    }

    /// Produces a concise single-line preview for update toasts and Notification Center items.
    pub fn notification_preview(&self) -> Option<String> {
        if let Some(summary) = self.summary.as_deref() {
            let cleaned = clean_single_line(summary);
            if !cleaned.is_empty() {
                return Some(truncate_graphemes(&cleaned, MAX_RELEASE_PREVIEW_WIDTH, "…"));
            }
        }
        let first = self.highlights.first()?;
        let preview = first.title.as_deref().map_or_else(
            || first.detail.clone(),
            |first_title| {
                self.highlights
                    .get(1)
                    .and_then(|item| item.title.as_deref())
                    .map_or_else(
                        || first_title.to_owned(),
                        |second_title| format!("{first_title} \u{00B7} {second_title}"),
                    )
            },
        );
        let cleaned = clean_single_line(&preview);
        (!cleaned.is_empty()).then(|| truncate_graphemes(&cleaned, MAX_RELEASE_PREVIEW_WIDTH, "…"))
    }
}

#[allow(clippy::too_many_lines)]
fn extract_summary_and_bullets(input: &str) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut in_fence = false;
    let mut seen_h2 = false;
    let mut summary_done = false;
    let mut in_highlights_section = false;
    let mut summary_lines: Vec<String> = Vec::new();
    let mut section_bullets: Vec<String> = Vec::new();
    let mut intro_bullets: Vec<String> = Vec::new();
    let mut current_bullet: Option<(bool, String)> = None;

    let flush_bullet = |current: &mut Option<(bool, String)>,
                        section_out: &mut Vec<String>,
                        intro_out: &mut Vec<String>| {
        if let Some((is_section, bullet)) = current.take() {
            let trimmed = bullet.trim();
            if !trimmed.is_empty() {
                if is_section {
                    section_out.push(trimmed.to_owned());
                } else {
                    intro_out.push(trimmed.to_owned());
                }
            }
        }
    };

    for line in input.lines() {
        let trimmed_start = line.trim_start();
        if trimmed_start.starts_with("```") || trimmed_start.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }

        let trimmed = trimmed_start.trim_end();
        if let Some(h2_text) = parse_h2_heading(trimmed) {
            flush_bullet(
                &mut current_bullet,
                &mut section_bullets,
                &mut intro_bullets,
            );
            seen_h2 = true;
            summary_done = true;
            in_highlights_section = is_highlights_heading(h2_text);
            continue;
        }

        if trimmed.starts_with('#') {
            flush_bullet(
                &mut current_bullet,
                &mut section_bullets,
                &mut intro_bullets,
            );
            continue;
        }

        let is_top_level_indent =
            !line.starts_with('\t') && line.len().saturating_sub(trimmed_start.len()) < 2;

        if !seen_h2 {
            if trimmed.is_empty() {
                flush_bullet(
                    &mut current_bullet,
                    &mut section_bullets,
                    &mut intro_bullets,
                );
                if !summary_lines.is_empty() {
                    summary_done = true;
                }
                continue;
            }
            if is_top_level_indent && let Some(item_text) = strip_bullet_marker(trimmed) {
                flush_bullet(
                    &mut current_bullet,
                    &mut section_bullets,
                    &mut intro_bullets,
                );
                summary_done = true;
                current_bullet = Some((false, item_text.to_owned()));
                continue;
            }
            if let Some((_, active)) = &mut current_bullet {
                append_bullet_continuation(active, trimmed);
                continue;
            }
            if !summary_done && !trimmed.starts_with('>') && !trimmed.starts_with('|') {
                summary_lines.push(trimmed.to_owned());
            }
            continue;
        }

        if !in_highlights_section {
            continue;
        }
        if trimmed.is_empty() {
            flush_bullet(
                &mut current_bullet,
                &mut section_bullets,
                &mut intro_bullets,
            );
            continue;
        }
        if is_top_level_indent && let Some(item_text) = strip_bullet_marker(trimmed) {
            flush_bullet(
                &mut current_bullet,
                &mut section_bullets,
                &mut intro_bullets,
            );
            current_bullet = Some((true, item_text.to_owned()));
        } else if let Some((_, active)) = &mut current_bullet {
            append_bullet_continuation(active, trimmed);
        }
    }
    flush_bullet(
        &mut current_bullet,
        &mut section_bullets,
        &mut intro_bullets,
    );

    (summary_lines, section_bullets, intro_bullets)
}

fn strip_bullet_marker(trimmed: &str) -> Option<&str> {
    trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .map(str::trim)
}

fn append_bullet_continuation(active: &mut String, trimmed: &str) {
    if trimmed.starts_with('>') || trimmed.starts_with('|') {
        return;
    }
    let cont = strip_bullet_marker(trimmed).unwrap_or(trimmed);
    if !cont.is_empty() {
        active.push(' ');
        active.push_str(cont);
    }
}

fn collect_highlights(raw_bullets: Vec<String>) -> (Vec<ReleaseHighlight>, bool) {
    let mut highlights = Vec::new();
    let mut truncated = false;
    for raw_bullet in raw_bullets {
        let Some(item) = split_highlight_bullet(&raw_bullet) else {
            continue;
        };
        if is_boilerplate_highlight(&item) {
            continue;
        }
        if highlights.len() < MAX_RELEASE_HIGHLIGHTS {
            highlights.push(item);
        } else {
            truncated = true;
            break;
        }
    }
    (highlights, truncated)
}

fn bound_utf8_prefix(raw: &str, max_bytes: usize) -> &str {
    if raw.len() <= max_bytes {
        return raw;
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    raw.get(..end).unwrap_or("")
}

fn strip_html_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("<!--") {
        if let Some(prefix) = rest.get(..start) {
            out.push_str(prefix);
        }
        let after_open = rest.get(start + 4..).unwrap_or("");
        if let Some(end) = after_open.find("-->") {
            rest = after_open.get(end + 3..).unwrap_or("");
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn parse_h2_heading(trimmed: &str) -> Option<&str> {
    let rest = trimmed.strip_prefix("##")?;
    if rest.starts_with('#') {
        return None;
    }
    let heading = rest.trim();
    (!heading.is_empty()).then_some(heading)
}

fn is_highlights_heading(raw_heading: &str) -> bool {
    let cleaned = clean_single_line(&flatten_markdown(raw_heading))
        .replace(['\u{2019}', '\u{2018}'], "'")
        .to_ascii_lowercase();
    let trimmed = cleaned.trim_matches(|c: char| !c.is_ascii_alphanumeric());
    if [
        "install",
        "upgrade",
        "download",
        "checksum",
        "full changelog",
        "try it",
        "use your own",
        "verification",
        "build",
        "packaging",
    ]
    .iter()
    .any(|prefix| trimmed.starts_with(prefix))
    {
        return false;
    }
    [
        "what's new",
        "whats new",
        "what's fixed",
        "whats fixed",
        "what's changed",
        "whats changed",
        "what's included",
        "whats included",
        "highlights",
        "changes",
        "changed",
        "added",
        "new features",
        "features",
        "improvements",
        "fixes",
        "fixed",
        "bug fixes",
        "breaking changes",
    ]
    .iter()
    .any(|prefix| trimmed.starts_with(prefix))
}

fn is_boilerplate_highlight(item: &ReleaseHighlight) -> bool {
    if let Some(title) = item.title.as_deref()
        && title.eq_ignore_ascii_case("full changelog")
    {
        return true;
    }
    let lower = item.detail.to_ascii_lowercase();
    lower == "full changelog" || lower.starts_with("full changelog:")
}

fn split_highlight_bullet(raw_bullet: &str) -> Option<ReleaseHighlight> {
    let trimmed = raw_bullet.trim();
    if let Some(after_open) = trimmed.strip_prefix("**")
        && let Some(close_idx) = find_closing_double_star(after_open)
        && let Some(bold_inner) = after_open.get(..close_idx)
        && let Some(after_bold) = after_open.get(close_idx + 2..)
    {
        let inner_trim = bold_inner.trim();
        let after_trim = after_bold.trim();
        let split_pair = if inner_trim.ends_with(':') || inner_trim.ends_with('.') {
            Some((inner_trim.trim_end_matches([':', '.']).trim(), after_trim))
        } else {
            after_trim
                .strip_prefix(':')
                .or_else(|| after_trim.strip_prefix('\u{2014}'))
                .or_else(|| after_trim.strip_prefix('\u{2013}'))
                .or_else(|| after_trim.strip_prefix("- "))
                .map(|rest| (inner_trim, rest.trim()))
        };

        if let Some((raw_title, raw_detail)) = split_pair {
            let title = clean_single_line(&flatten_markdown(raw_title));
            let detail = clean_single_line(&flatten_markdown(raw_detail));
            if !title.is_empty() && !detail.is_empty() {
                return Some(ReleaseHighlight {
                    title: Some(truncate_graphemes(&title, MAX_RELEASE_HEADLINE_WIDTH, "…")),
                    detail: truncate_graphemes(&detail, MAX_RELEASE_DETAIL_WIDTH, "…"),
                });
            }
            if !title.is_empty() {
                return Some(ReleaseHighlight {
                    title: None,
                    detail: truncate_graphemes(&title, MAX_RELEASE_DETAIL_WIDTH, "…"),
                });
            }
        }
    }

    let detail = clean_single_line(&flatten_markdown(trimmed));
    (!detail.is_empty()).then(|| ReleaseHighlight {
        title: None,
        detail: truncate_graphemes(&detail, MAX_RELEASE_DETAIL_WIDTH, "…"),
    })
}

fn find_closing_double_star(input: &str) -> Option<usize> {
    let mut in_code = false;
    let mut iter = input.char_indices();
    while let Some((idx, ch)) = iter.next() {
        match ch {
            '\\' if !in_code => {
                let _ = iter.next();
            }
            '`' => in_code = !in_code,
            '*' if !in_code && input.get(idx..).is_some_and(|s| s.starts_with("**")) => {
                return Some(idx);
            }
            _ => {}
        }
    }
    None
}

fn flatten_markdown(input: &str) -> String {
    flatten_markdown_depth(input, 0)
}

fn flatten_markdown_depth(input: &str, depth: u8) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while !rest.is_empty() {
        // Backslash-escaped Markdown punctuation.
        if let Some(after_slash) = rest.strip_prefix('\\')
            && let Some(next_ch) = after_slash.chars().next()
            && matches!(
                next_ch,
                '\\' | '*' | '_' | '[' | ']' | '`' | '(' | ')' | '!'
            )
        {
            out.push(next_ch);
            rest = after_slash.get(next_ch.len_utf8()..).unwrap_or("");
            continue;
        }

        // Inline code span: preserve inner text verbatim without parsing links/emphasis/HTML inside.
        if let Some(after_tick) = rest.strip_prefix('`')
            && let Some(end) = after_tick.find('`')
        {
            if let Some(code) = after_tick.get(..end) {
                out.push_str(code);
            }
            rest = after_tick.get(end + 1..).unwrap_or("");
            continue;
        }

        // Strip `<https://...>` autolinks and raw HTML tags outside inline code spans.
        if let Some(after_angle) = rest.strip_prefix('<')
            && let Some(tail) = strip_angle_tag_or_autolink(after_angle)
        {
            rest = tail;
            continue;
        }

        // Markdown image `![alt](url)`: omit embedded images from plain-text notes.
        if let Some(after_img) = rest.strip_prefix("![")
            && let Some((_, tail)) = parse_bracket_link_tail(after_img)
        {
            rest = tail;
            continue;
        }

        // Markdown link `[label](url)`: retain only flattened label text, never raw URLs.
        if let Some(after_open) = rest.strip_prefix('[')
            && let Some((label, tail)) = parse_bracket_link_tail(after_open)
        {
            if depth < 6 {
                out.push_str(&flatten_markdown_depth(label, depth + 1));
            } else {
                out.push_str(label);
            }
            rest = tail;
            continue;
        }

        // Rewrite GitHub `--generate-notes` trailing PR URLs and strip bare `http(s)://...` URLs.
        let at_word_boundary = out.is_empty() || out.ends_with(char::is_whitespace);
        if at_word_boundary && let Some((replacement, tail)) = strip_bare_url(rest) {
            if let Some(text) = replacement {
                out.push_str(&text);
            }
            rest = tail;
            continue;
        }

        // Bold `**...**`.
        if depth < 6
            && let Some(after_bold) = rest.strip_prefix("**")
            && let Some(end) = find_closing_double_star(after_bold)
            && end > 0
            && let Some(inner) = after_bold.get(..end)
            && !inner.starts_with(char::is_whitespace)
            && !inner.ends_with(char::is_whitespace)
        {
            out.push_str(&flatten_markdown_depth(inner, depth + 1));
            rest = after_bold.get(end + 2..).unwrap_or("");
            continue;
        }

        // Italic `*...*` (skipping literal `*` next to whitespace or glob patterns).
        if depth < 6
            && let Some(after_em) = rest.strip_prefix('*')
            && !after_em.starts_with('*')
            && !after_em.starts_with(char::is_whitespace)
            && let Some(end) = after_em.find('*')
            && end > 0
            && let Some(inner) = after_em.get(..end)
            && !inner.ends_with(char::is_whitespace)
            && !inner.contains('/')
        {
            out.push_str(&flatten_markdown_depth(inner, depth + 1));
            rest = after_em.get(end + 1..).unwrap_or("");
            continue;
        }

        if let Some(ch) = rest.chars().next() {
            out.push(ch);
            rest = rest.get(ch.len_utf8()..).unwrap_or("");
        } else {
            break;
        }
    }

    out
}

fn strip_angle_tag_or_autolink(after_lt: &str) -> Option<&str> {
    let scan = bound_utf8_prefix(after_lt, MAX_HTML_TAG_SCAN_BYTES);
    let close_idx = scan.find('>')?;
    let inside = after_lt.get(..close_idx)?;
    let trimmed = inside.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let is_autolink = lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("mailto:");
    let is_html_tag = trimmed
        .strip_prefix('/')
        .unwrap_or(trimmed)
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic());
    if is_autolink || is_html_tag {
        after_lt.get(close_idx + 1..)
    } else {
        None
    }
}

fn strip_bare_url(rest: &str) -> Option<(Option<String>, &str)> {
    // Handle GitHub `--generate-notes` form: `in https://github.com/owner/repo/pull/123`.
    if let Some(after_in) = rest.strip_prefix("in ")
        && (after_in.starts_with("https://") || after_in.starts_with("http://"))
    {
        let end = after_in.find(char::is_whitespace).unwrap_or(after_in.len());
        let raw_url = after_in.get(..end).unwrap_or("");
        let trimmed_url = raw_url.trim_end_matches([',', '.', ';', ')']);
        let trailing_punct_len = raw_url.len().saturating_sub(trimmed_url.len());
        let tail = after_in
            .get(end.saturating_sub(trailing_punct_len)..)
            .unwrap_or("");
        if let Some(pr_num) = parse_github_pr_url_number(trimmed_url) {
            return Some((Some(format!("(#{pr_num})")), tail));
        }
        return Some((None, tail));
    }
    if rest.starts_with("https://") || rest.starts_with("http://") {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let raw_url = rest.get(..end).unwrap_or("");
        let trimmed_url = raw_url.trim_end_matches([',', '.', ';', ')']);
        let trailing_punct_len = raw_url.len().saturating_sub(trimmed_url.len());
        let tail = rest
            .get(end.saturating_sub(trailing_punct_len)..)
            .unwrap_or("");
        if let Some(pr_num) = parse_github_pr_url_number(trimmed_url) {
            return Some((Some(format!("#{pr_num}")), tail));
        }
        return Some((None, tail));
    }
    None
}

fn parse_github_pr_url_number(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://github.com/")?;
    let mut parts = rest.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    let kind = parts.next()?;
    let num = parts.next()?;
    if parts.next().is_some()
        || owner.is_empty()
        || repo.is_empty()
        || kind != "pull"
        || num.is_empty()
        || !num.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(num)
}

fn parse_bracket_link_tail(after_open_bracket: &str) -> Option<(&str, &str)> {
    // Bound scan length and fast-reject windows without `](` so malformed `[` runs stay fast O(N).
    let label_scan = bound_utf8_prefix(after_open_bracket, MAX_LINK_LABEL_SCAN_BYTES);
    if !bound_utf8_prefix(after_open_bracket, MAX_LINK_LABEL_SCAN_BYTES + 2).contains("](") {
        return None;
    }
    let mut bracket_depth = 1usize;
    let mut in_code = false;
    let mut close_bracket = None;

    for (idx, ch) in label_scan.char_indices() {
        match ch {
            '`' => in_code = !in_code,
            '[' if !in_code => bracket_depth = bracket_depth.saturating_add(1),
            ']' if !in_code => {
                bracket_depth = bracket_depth.saturating_sub(1);
                if bracket_depth == 0 {
                    close_bracket = Some(idx);
                    break;
                }
            }
            _ => {}
        }
    }

    let close_idx = close_bracket?;
    let label = after_open_bracket.get(..close_idx)?;
    let after_label = after_open_bracket.get(close_idx + 1..)?;
    let after_paren = after_label.strip_prefix('(')?;

    let url_scan = bound_utf8_prefix(after_paren, MAX_LINK_URL_SCAN_BYTES);
    let mut paren_depth = 1usize;
    for (idx, ch) in url_scan.char_indices() {
        match ch {
            '(' => paren_depth = paren_depth.saturating_add(1),
            ')' => {
                paren_depth = paren_depth.saturating_sub(1);
                if paren_depth == 0 {
                    let tail = after_paren.get(idx + 1..)?;
                    return Some((label, tail));
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_versions_and_rejects_malformed_tags() {
        assert_eq!(
            ReleaseVersion::parse("v0.6.4"),
            Some(ReleaseVersion {
                major: 0,
                minor: 6,
                patch: 4,
                rc: None,
            })
        );
        assert_eq!(
            ReleaseVersion::parse("0.7.0-rc.2"),
            Some(ReleaseVersion {
                major: 0,
                minor: 7,
                patch: 0,
                rc: Some(2),
            })
        );
        for bad in [
            "",
            "vv0.6.4",
            "0.6",
            "0.6.4.1",
            "01.2.3",
            "0.6.4-beta.1",
            "0.6.4-rc.01",
            "v0.7.0/../../evil",
            "v0.7.0?x=1",
            "https://evil.example/v0.7.0",
            "v0.7.0\x1b[31m",
        ] {
            assert_eq!(ReleaseVersion::parse(bad), None, "should reject {bad:?}");
        }
    }

    #[test]
    fn orders_semver_and_filters_prereleases_for_stable_installs() {
        let v064 = ReleaseVersion::parse("0.6.4").unwrap_or(ReleaseVersion {
            major: 0,
            minor: 0,
            patch: 0,
            rc: None,
        });
        let v070_rc1 = ReleaseVersion::parse("0.7.0-rc.1").unwrap_or(v064);
        let v070_rc2 = ReleaseVersion::parse("0.7.0-rc.2").unwrap_or(v064);
        let v070 = ReleaseVersion::parse("0.7.0").unwrap_or(v064);

        assert!(v070 > v070_rc2);
        assert!(v070_rc2 > v070_rc1);
        assert!(v070_rc1 > v064);

        assert!(v070.is_newer_than(v064));
        assert!(!v064.is_newer_than(v064));
        assert!(!v064.is_newer_than(v070));
        assert!(!v070_rc1.is_newer_than(v064));
        assert!(v070_rc2.is_newer_than(v070_rc1));
        assert!(v070.is_newer_than(v070_rc2));
    }

    #[test]
    fn builds_strictly_validated_github_release_url() {
        let v = ReleaseVersion::parse("v0.7.0").unwrap_or(ReleaseVersion {
            major: 0,
            minor: 0,
            patch: 0,
            rc: None,
        });
        assert_eq!(
            v.github_release_url(),
            "https://github.com/zunh-dev/riposte/releases/tag/v0.7.0"
        );
        assert_eq!(v.tag(), "v0.7.0");
    }

    #[test]
    fn parses_riposte_release_notes_and_strips_install_boilerplate() {
        let body = "\
# Riposte v0.7.2

Fixes the per-provider skill counter in Desktop Settings **Health** for `[updates].check` and agents across multiple directories.

## What’s new

- **Accurate per-provider skill counts in Desktop Settings → Health:** Providers that maintain two skill directories (`Antigravity`, `Codex`, and `Grok`) now display `Up to date (4/4 · 2 dirs)`.
- **Clickable docs reference**: See the [Desktop guide](https://evil.example/phish) for details about *smooth* scrolling.
- Plain bullet without a bold headline.

## Install Desktop Inbox

- **macOS:** Download [Riposte.dmg](https://github.com/zunh-dev/riposte/releases/download/v0.7.2/Riposte.dmg).

## Downloads

| Platform | Package |
|---|---|
| macOS | Riposte.dmg |
";

        let notes = ReleaseNotes::parse(body).expect("release notes parsed");
        assert_eq!(
            notes.summary.as_deref(),
            Some(
                "Fixes the per-provider skill counter in Desktop Settings Health for [updates].check and agents across multiple directories."
            )
        );
        assert!(!notes.truncated);
        assert_eq!(notes.highlights.len(), 3);
        assert_eq!(
            notes.highlights[0],
            ReleaseHighlight {
                title: Some("Accurate per-provider skill counts in Desktop Settings → Health".to_owned()),
                detail: "Providers that maintain two skill directories (Antigravity, Codex, and Grok) now display Up to date (4/4 · 2 dirs).".to_owned(),
            }
        );
        assert_eq!(
            notes.highlights[1],
            ReleaseHighlight {
                title: Some("Clickable docs reference".to_owned()),
                detail: "See the Desktop guide for details about smooth scrolling.".to_owned(),
            }
        );
        assert!(!notes.highlights[1].detail.contains("evil.example"));
        assert_eq!(
            notes.highlights[2],
            ReleaseHighlight {
                title: None,
                detail: "Plain bullet without a bold headline.".to_owned(),
            }
        );
        assert_eq!(
            notes.notification_preview().as_deref(),
            Some(
                "Fixes the per-provider skill counter in Desktop Settings Health for [updates].check and agents across multiple directories."
            )
        );
    }

    #[test]
    fn parses_github_generated_notes_and_sanitizes_hostile_inputs_with_caps() {
        use std::fmt::Write as _;

        let mut body = String::from(
            "<!-- hidden comment -->\n## What's Changed\n\n\
             * **\x1b[31mHeadline 1\x1b[0m:** Safe \u{202E}bidi text with <a href=\"https://evil.example\">Click</a>, <https://evil.example/auto>, ![img](https://evil.example/a.png), and [PR #88](https://evil.example/88) in https://github.com/acme/web-app/pull/88\n\
             * **Full Changelog**: https://github.com/zunh-dev/riposte/compare/v0.7.2...v0.8.0\n",
        );
        for idx in 2..=11 {
            let _ = writeln!(body, "* **Item {idx}.** Detail {idx}");
        }

        let notes = ReleaseNotes::parse(&body).expect("parsed generated notes");
        assert_eq!(notes.summary, None);
        assert!(notes.truncated);
        assert_eq!(notes.highlights.len(), MAX_RELEASE_HIGHLIGHTS);
        assert_eq!(notes.highlights[0].title.as_deref(), Some("Headline 1"));
        assert_eq!(
            notes.highlights[0].detail,
            "Safe bidi text with Click, , , and PR #88 (#88)"
        );
        assert!(!notes.highlights[0].detail.contains("evil.example"));
        assert!(!notes.highlights[0].detail.contains("<a"));
        assert_eq!(notes.highlights[1].title.as_deref(), Some("Item 2"));
        assert_eq!(
            notes.notification_preview().as_deref(),
            Some("Headline 1 \u{00B7} Item 2")
        );

        // Re-sanitizing tampered cached data enforces bounds and strips escapes.
        let tampered = ReleaseNotes {
            summary: Some(format!("\x1b[31m{}", "a".repeat(400))),
            highlights: (0..12)
                .map(|i| ReleaseHighlight {
                    title: Some(format!("\u{202E}Title {i}")),
                    detail: "b".repeat(500),
                })
                .collect(),
            truncated: false,
        };
        let clean = tampered.sanitize().expect("sanitized");
        assert!(clean.truncated);
        assert_eq!(clean.highlights.len(), MAX_RELEASE_HIGHLIGHTS);
        assert!(
            clean
                .summary
                .as_deref()
                .is_some_and(|s| !s.contains('\x1b') && s.ends_with('…'))
        );
        assert_eq!(clean.highlights[0].title.as_deref(), Some("Title 0"));
        assert!(clean.highlights[0].detail.ends_with('…'));
    }

    #[test]
    fn parses_whats_fixed_intro_bullets_code_double_stars_tabs_and_bounded_brackets() {
        // `## What’s fixed` (v0.4.2 / v0.6.1 / v0.6.3 style) + code span with `**` + `--flag` + tab sub-bullet.
        let fixed_body = "\
# Riposte v0.6.3

Refines approval verification and CLI flags.

## What’s fixed

- **Support `**` globbing:** Matches nested paths cleanly.\n\t- Works for `-s <session_id>` too.
- **Flag**: --compact keeps windows narrow.

## Install or upgrade

- curl
";
        let fixed = ReleaseNotes::parse(fixed_body).expect("parsed What's fixed");
        assert_eq!(fixed.highlights.len(), 2);
        assert_eq!(
            fixed.highlights[0].title.as_deref(),
            Some("Support ** globbing")
        );
        assert_eq!(
            fixed.highlights[0].detail,
            "Matches nested paths cleanly. Works for -s <session_id> too."
        );
        assert_eq!(fixed.highlights[1].title.as_deref(), Some("Flag"));
        assert_eq!(
            fixed.highlights[1].detail,
            "--compact keeps windows narrow."
        );

        // Intro bullets before first `##` (v0.6.2 style).
        let intro_bullets_body = "\
# Riposte v0.6.2

Clarifies attention counts across the board.

- **Clear counts:** Header matches Needs you.
- **Role emphasis:** Teammate PRs stand out.

## Install or upgrade

- curl
";
        let intro = ReleaseNotes::parse(intro_bullets_body).expect("parsed intro bullets");
        assert_eq!(
            intro.summary.as_deref(),
            Some("Clarifies attention counts across the board.")
        );
        assert_eq!(intro.highlights.len(), 2);
        assert_eq!(intro.highlights[0].title.as_deref(), Some("Clear counts"));
        assert_eq!(intro.highlights[1].title.as_deref(), Some("Role emphasis"));

        // Pathological 64 KiB bracket payloads complete linearly without stalling.
        let brackets = format!(
            "## What's new\n\n- {}",
            "[".repeat(MAX_RAW_RELEASE_BODY_BYTES)
        );
        let parsed_brackets = ReleaseNotes::parse(&brackets).expect("bounded brackets");
        assert_eq!(parsed_brackets.highlights.len(), 1);
        assert!(parsed_brackets.highlights[0].detail.ends_with('…'));

        let unclosed_links = format!(
            "## What's new\n\n- {}",
            "[](".repeat(MAX_RAW_RELEASE_BODY_BYTES / 3)
        );
        let parsed_links = ReleaseNotes::parse(&unclosed_links).expect("bounded links");
        assert_eq!(parsed_links.highlights.len(), 1);
    }

    #[test]
    fn empty_or_boilerplate_only_release_body_returns_none() {
        assert_eq!(ReleaseNotes::parse(""), None);
        assert_eq!(ReleaseNotes::parse("   \n\n  "), None);
        let install_only =
            "## Install Desktop Inbox\n\n- Download dmg\n\n## Downloads\n\n| A | B |\n";
        assert_eq!(ReleaseNotes::parse(install_only), None);
    }
}

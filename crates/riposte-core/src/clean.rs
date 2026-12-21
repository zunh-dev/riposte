//! Pure sanitization of untrusted external text (escape sequences, control chars, bidirectional overrides)
//! plus grapheme-cluster-safe terminal width measurement and truncation.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Sanitizes untrusted external text for single-line display.
///
/// Strips ANSI/VT escape sequences (CSI, OSC, DCS, SOS, PM, APC, 2-byte/nF ESC sequences, lone ESC,
/// and 8-bit C1 escape introducers), C0/DEL/C1 control characters, Unicode bidirectional controls,
/// and invisible formatting characters. Collapses whitespace separators (including newlines and tabs)
/// into single ASCII spaces and trims leading and trailing spaces.
///
/// ```
/// use riposte_core::clean::clean_single_line;
///
/// assert_eq!(clean_single_line("\x1b[31mWEB-311\x1b[0m\tMark\nmonths"), "WEB-311 Mark months");
/// ```
pub fn clean_single_line(input: &str) -> String {
    let stripped = strip_escape_sequences(input);
    let mut out = String::with_capacity(stripped.len());
    let mut pending_space = false;

    for ch in stripped.chars() {
        if is_bidi_control(ch) || is_invisible_formatter(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if is_c0_or_del(ch) || is_c1_control(ch) {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }

    out
}

/// Sanitizes untrusted external text for multiline display while preserving line boundaries.
///
/// Strips the same escape sequences, C0/DEL/C1 controls, Unicode bidirectional controls, and
/// invisible formatting characters as [`clean_single_line`], while normalizing `\r\n`, `\r`,
/// `U+0085` (NEL), `U+2028`, and `U+2029` to `\n` and replacing tabs with ASCII spaces.
pub fn clean_multiline(input: &str) -> String {
    let stripped = strip_escape_sequences(input);
    let mut out = String::with_capacity(stripped.len());
    let mut prev_was_cr = false;

    for ch in stripped.chars() {
        if is_bidi_control(ch) || is_invisible_formatter(ch) {
            continue;
        }
        if ch == '\r' {
            out.push('\n');
            prev_was_cr = true;
            continue;
        }
        if ch == '\n' {
            if prev_was_cr {
                prev_was_cr = false;
            } else {
                out.push('\n');
            }
            continue;
        }
        prev_was_cr = false;

        match ch {
            '\u{0085}' | '\u{2028}' | '\u{2029}' => out.push('\n'),
            '\t' => out.push(' '),
            c if is_c0_or_del(c) || is_c1_control(c) => {}
            c => out.push(c),
        }
    }

    out
}

/// Measures the terminal display width of text in cells (narrow ambiguous width).
pub fn display_width(input: &str) -> usize {
    UnicodeWidthStr::width(input)
}

/// Truncates `input` at an extended grapheme cluster boundary so the returned string's
/// [`display_width`] never exceeds `max_width`.
///
/// If `display_width(input) <= max_width`, returns `input` unchanged without appending `ellipsis`.
/// Otherwise truncates and appends `ellipsis` (or a truncated prefix of `ellipsis` if
/// `display_width(ellipsis) > max_width`) without splitting grapheme clusters.
pub fn truncate_graphemes(input: &str, max_width: usize, ellipsis: &str) -> String {
    if display_width(input) <= max_width {
        return input.to_owned();
    }
    if max_width == 0 {
        return String::new();
    }

    let ellipsis_width = display_width(ellipsis);
    if ellipsis_width > max_width {
        return fit_prefix_graphemes(ellipsis, max_width);
    }

    let prefix_budget = max_width - ellipsis_width;
    let mut chosen: Vec<&str> = Vec::new();
    let mut used = 0usize;

    for grapheme in input.graphemes(true) {
        let gw = display_width(grapheme);
        if used.saturating_add(gw) > prefix_budget {
            break;
        }
        chosen.push(grapheme);
        used += gw;
    }

    let mut out = build_with_ellipsis(&chosen, ellipsis);
    // Guard against any non-additive Unicode width interaction across the truncation boundary.
    while display_width(&out) > max_width {
        if chosen.pop().is_none() {
            return fit_prefix_graphemes(ellipsis, max_width);
        }
        out = build_with_ellipsis(&chosen, ellipsis);
    }

    out
}

fn fit_prefix_graphemes(input: &str, max_width: usize) -> String {
    let mut chosen: Vec<&str> = Vec::new();
    let mut used = 0usize;
    for grapheme in input.graphemes(true) {
        let gw = display_width(grapheme);
        if used.saturating_add(gw) > max_width {
            break;
        }
        chosen.push(grapheme);
        used += gw;
    }
    let mut out = chosen.concat();
    while display_width(&out) > max_width {
        if chosen.pop().is_none() {
            return String::new();
        }
        out = chosen.concat();
    }
    out
}

fn build_with_ellipsis(graphemes: &[&str], ellipsis: &str) -> String {
    let total_len: usize = graphemes.iter().map(|g| g.len()).sum::<usize>() + ellipsis.len();
    let mut out = String::with_capacity(total_len);
    for g in graphemes {
        out.push_str(g);
    }
    out.push_str(ellipsis);
    out
}

/// Returns `true` if `ch` is a Unicode bidirectional control, mark, embedding, override, or isolate.
pub const fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Returns `true` if `ch` is an invisible formatting, zero-width, variation-selector, or TAG scalar.
pub const fn is_invisible_formatter(ch: char) -> bool {
    matches!(
        ch,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200D}'
            | '\u{2060}'..='\u{2064}'
            | '\u{206A}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E007F}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

const fn is_c0_or_del(ch: char) -> bool {
    matches!(ch, '\u{0000}'..='\u{001F}' | '\u{007F}')
}

const fn is_c1_control(ch: char) -> bool {
    matches!(ch, '\u{0080}'..='\u{009F}')
}

/// Strips 7-bit and 8-bit ECMA-48 / VT terminal escape sequences in a single linear pass.
fn strip_escape_sequences(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();

    while let Some(ch) = chars.next() {
        match ch {
            '\x1b' => consume_esc_sequence(&mut chars),
            '\u{009B}' => consume_csi_body(&mut chars),
            '\u{009D}' => consume_string_body(&mut chars, true),
            '\u{0090}' | '\u{0098}' | '\u{009E}' | '\u{009F}' => {
                consume_string_body(&mut chars, false);
            }
            other => out.push(other),
        }
    }

    out
}

fn consume_esc_sequence(chars: &mut std::str::Chars<'_>) {
    let Some(next) = chars.as_str().chars().next() else {
        return;
    };

    match next {
        '[' => {
            chars.next();
            consume_csi_body(chars);
        }
        ']' => {
            chars.next();
            consume_string_body(chars, true);
        }
        'P' | 'X' | '^' | '_' => {
            chars.next();
            consume_string_body(chars, false);
        }
        '\x20'..='\x2F' => {
            // nF sequence: one or more intermediate bytes followed by an optional final byte.
            while let Some(c) = chars.as_str().chars().next() {
                if ('\x20'..='\x2F').contains(&c) {
                    chars.next();
                } else {
                    break;
                }
            }
            if let Some(final_byte) = chars.as_str().chars().next()
                && ('\x30'..='\x7E').contains(&final_byte)
            {
                chars.next();
            }
        }
        '\x30'..='\x7E' => {
            // 2-byte Fe/Fp/Fs sequence (e.g., ESC c, ESC 7, ESC =).
            chars.next();
        }
        _ => {
            // Lone ESC before another ESC, control character, or non-ASCII text: strip only ESC.
        }
    }
}

fn consume_csi_body(chars: &mut std::str::Chars<'_>) {
    while let Some(c) = chars.as_str().chars().next() {
        if ('\x30'..='\x3F').contains(&c) {
            chars.next();
        } else {
            break;
        }
    }
    while let Some(c) = chars.as_str().chars().next() {
        if ('\x20'..='\x2F').contains(&c) {
            chars.next();
        } else {
            break;
        }
    }
    if let Some(final_byte) = chars.as_str().chars().next()
        && ('\x40'..='\x7E').contains(&final_byte)
    {
        chars.next();
    }
}

fn consume_string_body(chars: &mut std::str::Chars<'_>, allow_bel: bool) {
    while let Some(next) = chars.as_str().chars().next() {
        if allow_bel && next == '\x07' {
            chars.next();
            break;
        }
        if matches!(next, '\u{009C}' | '\x18' | '\x1A') {
            chars.next();
            break;
        }
        if next == '\x1b' {
            if chars.as_str().starts_with("\x1b\\") {
                chars.next();
                chars.next();
                break;
            }
            // Any non-ST ESC aborts the string sequence so the outer loop parses the new sequence.
            break;
        }
        chars.next();
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn strips_csi_osc_dcs_apc_pm_sos_and_two_byte_escapes() {
        assert_eq!(
            clean_single_line("\x1b[31mWEB-311\x1b[0m Mark months"),
            "WEB-311 Mark months"
        );
        assert_eq!(
            clean_single_line("\x1b]8;;https://evil.example\x07Click\x1b]8;;\x07 here"),
            "Click here"
        );
        assert_eq!(
            clean_single_line("\x1b]0;Spoofed title\x1b\\Real title"),
            "Real title"
        );
        assert_eq!(clean_single_line("\x1bP+q544e\x1b\\After DCS"), "After DCS");
        assert_eq!(clean_single_line("\x1b_Ga=T\x1b\\After APC"), "After APC");
        assert_eq!(clean_single_line("\x1b^private\x1b\\After PM"), "After PM");
        assert_eq!(clean_single_line("\x1bXstart\x1b\\After SOS"), "After SOS");
        assert_eq!(clean_single_line("\x1bcReset\x1b(B done\x1b"), "Reset done");
        assert_eq!(clean_single_line("\u{009B}31mC1 CSI\u{009B}0m"), "C1 CSI");
        assert_eq!(clean_single_line("\u{009D}0;title\u{009C}C1 OSC"), "C1 OSC");
    }

    #[test]
    fn strips_bidi_invisible_formatters_and_controls() {
        let hostile = "Merge \u{202E}PR B\u{202C} \u{2066}iso\u{2069} \u{200E}\u{200F}\u{061C}\u{200B}\u{200C}\u{200D}\u{FEFF}\u{00AD}\u{FE0F}\u{E0041}\u{E007F}\x00\x07\x7F\u{0081}safe";
        assert_eq!(clean_single_line(hostile), "Merge PR B iso safe");
    }

    #[test]
    fn collapses_whitespace_in_single_line_and_preserves_lines_in_multiline() {
        assert_eq!(
            clean_single_line("  hello\t\tworld\r\nnext\u{2028}line\u{2029}end  "),
            "hello world next line end"
        );
        assert_eq!(
            clean_multiline("line 1\r\n\tline 2\rline 3\u{2028}line 4"),
            "line 1\n line 2\nline 3\nline 4"
        );
        assert_eq!(
            clean_multiline("\x1b[32mSquash into main\x1b[0m\r\nDeploys \u{202E}web-app"),
            "Squash into main\nDeploys web-app"
        );
        // Unclosed OSC interrupted by a new CSI sequence still strips both safely.
        assert_eq!(
            clean_single_line("\x1b]0;unclosed\x1b[31mvisible"),
            "visible"
        );
        // Invisible characters interleaved with whitespace remain idempotent.
        let interleaved = "foo \u{200B} bar";
        let once = clean_single_line(interleaved);
        assert_eq!(once, "foo bar");
        assert_eq!(clean_single_line(&once), once);
    }

    #[test]
    fn preserves_combining_marks_and_printable_unicode() {
        let decomposed = "Fl\u{0065}\u{0300}che \u{2014} Mina";
        assert_eq!(clean_single_line(decomposed), decomposed);
        assert_eq!(clean_single_line("日本語タイトル"), "日本語タイトル");
    }

    #[test]
    fn fixed_emoji_vocabulary_measures_two_cells() {
        let glyphs = [
            "🤺", "🔔", "🤖", "⏳", "🎉", "🧊", "🚀", "🙋", "✅", "❌", "👀", "🔧", "💬",
        ];
        for glyph in glyphs {
            assert_eq!(
                display_width(glyph),
                2,
                "glyph {glyph} should measure 2 cells"
            );
            assert_eq!(clean_single_line(glyph), glyph);
        }
    }

    #[test]
    fn truncate_graphemes_respects_boundaries_and_width() {
        assert_eq!(
            truncate_graphemes("WEB-311 Mark months", 40, "…"),
            "WEB-311 Mark months"
        );
        assert_eq!(
            truncate_graphemes("WEB-311 Mark months", 10, "…"),
            "WEB-311 M…"
        );
        assert_eq!(
            display_width(&truncate_graphemes("WEB-311 Mark months", 10, "…")),
            10
        );

        // Combining mark stays attached to its base character.
        let accented = "abce\u{0301}d";
        assert_eq!(display_width(accented), 5);
        let truncated = truncate_graphemes(accented, 4, "…");
        assert_eq!(truncated, "abc…");
        assert_eq!(display_width(&truncated), 4);

        // Double-width CJK characters are never split.
        assert_eq!(truncate_graphemes("日本語", 5, "…"), "日本…");
        assert_eq!(truncate_graphemes("日本語", 4, "…"), "日…");
        assert_eq!(truncate_graphemes("日本語", 2, "…"), "…");
        assert_eq!(truncate_graphemes("日本語", 0, "…"), "");

        // Ellipsis wider than max_width still respects max_width.
        assert_eq!(truncate_graphemes("abcdef", 2, "..."), "..");
    }

    fn hostile_payload_strategy() -> impl Strategy<Value = String> {
        let token = prop_oneof![
            any::<char>().prop_map(|c| c.to_string()),
            Just("\x1b[31;1m".to_owned()),
            Just("\x1b[0m".to_owned()),
            Just("\x1b]8;;https://evil.example\x07".to_owned()),
            Just("\x1b]0;spoof\x1b\\".to_owned()),
            Just("\x1bP+q\x1b\\".to_owned()),
            Just("\x1b_apc\x1b\\".to_owned()),
            Just("\x1b^pm\x1b\\".to_owned()),
            Just("\x1bXsos\x1b\\".to_owned()),
            Just("\x1b(B".to_owned()),
            Just("\x1bc".to_owned()),
            Just("\x1b".to_owned()),
            Just("\u{009B}38;5;196m".to_owned()),
            Just("\u{009D}0;x\u{009C}".to_owned()),
            Just("\u{202E}".to_owned()),
            Just("\u{2066}".to_owned()),
            Just("\u{2069}".to_owned()),
            Just("\u{200B}".to_owned()),
            Just("\u{200D}".to_owned()),
            Just("\u{FE0F}".to_owned()),
            Just("\u{FEFF}".to_owned()),
            Just("\u{E0041}".to_owned()),
            Just("\r\n".to_owned()),
            Just("\t".to_owned()),
            Just("  ".to_owned()),
            Just("e\u{0301}".to_owned()),
            Just("日本".to_owned()),
            Just("🚀".to_owned()),
        ];
        prop::collection::vec(token, 0..40).prop_map(|parts| parts.concat())
    }

    proptest! {
        #[test]
        fn single_line_clean_strips_all_unsafe_chars_and_is_idempotent(input in hostile_payload_strategy()) {
            let cleaned = clean_single_line(&input);
            for ch in cleaned.chars() {
                prop_assert!(!is_c0_or_del(ch), "C0/DEL leaked: {:?}", ch);
                prop_assert!(!is_c1_control(ch), "C1 leaked: {:?}", ch);
                prop_assert!(!is_bidi_control(ch), "BiDi leaked: {:?}", ch);
                prop_assert!(!is_invisible_formatter(ch), "invisible leaked: {:?}", ch);
                prop_assert_ne!(ch, '\x1b');
            }
            prop_assert!(!cleaned.starts_with(' '));
            prop_assert!(!cleaned.ends_with(' '));
            prop_assert!(!cleaned.contains("  "));
            prop_assert_eq!(clean_single_line(&cleaned), cleaned);
        }

        #[test]
        fn multiline_clean_strips_all_unsafe_chars_except_lf_and_is_idempotent(input in hostile_payload_strategy()) {
            let cleaned = clean_multiline(&input);
            for ch in cleaned.chars() {
                if ch != '\n' {
                    prop_assert!(!is_c0_or_del(ch), "C0/DEL leaked: {:?}", ch);
                }
                prop_assert!(!is_c1_control(ch), "C1 leaked: {:?}", ch);
                prop_assert!(!is_bidi_control(ch), "BiDi leaked: {:?}", ch);
                prop_assert!(!is_invisible_formatter(ch), "invisible leaked: {:?}", ch);
                prop_assert_ne!(ch, '\x1b');
                prop_assert_ne!(ch, '\r');
                prop_assert_ne!(ch, '\t');
            }
            prop_assert_eq!(clean_multiline(&cleaned), cleaned);
        }

        #[test]
        fn truncate_never_exceeds_max_width(
            input in hostile_payload_strategy(),
            max_width in 0usize..40,
            ellipsis in prop_oneof![Just("…"), Just("..."), Just("")],
        ) {
            let cleaned = clean_single_line(&input);
            let truncated = truncate_graphemes(&cleaned, max_width, ellipsis);
            prop_assert!(
                display_width(&truncated) <= max_width,
                "width {} exceeded {} for {:?}",
                display_width(&truncated),
                max_width,
                truncated
            );
            if display_width(&cleaned) <= max_width {
                prop_assert_eq!(truncated, cleaned);
            }
        }
    }
}

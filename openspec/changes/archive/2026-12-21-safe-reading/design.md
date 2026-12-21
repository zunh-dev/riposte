# Design

## Context

`crates/riposte-core` is currently a skeleton with zero dependencies (`docs/architecture.md`). Issue #2 introduces the foundational text sanitization and identifier validation layer inside `riposte-core` while preserving strict purity (no I/O, no async runtime, no wall clock, no terminal UI types, and zero `unsafe` or production `unwrap`/`expect`/`panic`). See `proposal.md` for motivation and `specs/safe-reading/spec.md` for normative behavior.

## Goals / Non-Goals

**Goals:**

- Single-pass escape sequence parser followed by character filtering and whitespace normalization so sanitization is guaranteed idempotent even against interleaved hostile payloads (such as invisible characters inserted inside whitespace runs or escape sequences).
- Exact grapheme-cluster-safe cell width measurement using `unicode-segmentation` and `unicode-width`, matching the terminal geometry assumptions documented in `docs/design.md`.
- Strict `PrKey` parsing, construction, canonical URL rendering, and validating `Deserialize` so invalid identifiers cannot enter domain logic through JSON or storage boundaries.
- Property-based verification with `proptest` over arbitrary Unicode mixed with synthetic escape, control, and BiDi attack payloads.

**Non-Goals:**

- Host-specific ambiguous-width probing or Ratatui styling (belongs to `riposte-tui`).
- Subprocess execution or GraphQL query construction (belongs to `riposte-app`).

## Decisions

### Two-stage cleaning pipeline (escape state machine then scalar filtering)

We parse and strip 7-bit and 8-bit VT/ECMA-48 escape sequences (CSI, OSC, DCS, SOS, PM, APC, nF/2-byte ESC sequences, lone ESC) across the raw string before scalar filtering and whitespace normalization.

- **Why:** Splitting lines before stripping escapes would allow multi-line OSC/DCS payloads to leak into visible lines; collapsing whitespace before stripping zero-width formatters would break idempotency when invisible characters separate spaces.
- **Alternative considered:** Regex-based ANSI stripping. Rejected to avoid pulling a regex engine dependency into `riposte-core` and to handle 8-bit C1 controls, truncated sequences, and nested ESC interrupts cleanly in linear time.

### Unicode filtering scope

We strip C0/C1 controls (preserving `\n` in multiline mode and turning `\t` into space), BiDi marks/embeddings/overrides/isolates (`U+061C`, `U+200E..=U+200F`, `U+202A..=U+202E`, `U+2066..=U+2069`), soft hyphen, zero-width joiners/spaces (`U+200B..=U+200D`, `U+FEFF`), variation selectors (`U+FE00..=U+FE0F`, `U+E0100..=U+E01EF`), Hangul/Khmer/Mongolian invisible fillers, interlinear/math/shorthand formatters, and Unicode TAG characters (`U+E0000..=U+E007F`), while preserving combining diacritical marks so accented Latin and international text remains intact.

- **Rust-specific concern:** Rust `str::len()` counts UTF-8 bytes and `.chars().count()` counts Unicode scalar values; neither matches terminal columns. All width measurement and truncation therefore iterate extended grapheme clusters (`unicode-segmentation`) and verify `unicode-width` display columns so combining marks never detach and wide CJK/emoji cells never overflow frame borders.

### `PrKey` representation and serde validation

`PrKey` stores validated private `owner`, `repo`, and `number` fields with read-only accessors. `Serialize` emits the canonical slug (`owner/repo#number`) so `PrKey` works cleanly as both a JSON value and map key; `Deserialize` validates incoming canonical slugs (as well as `{ owner, repo, number }` objects) through the same strict constructors so malformed data can never bypass validation.

## Risks / Trade-offs

- **Stripping ZWJ and variation selectors breaks composite emoji sequences** → Accepted intentionally per `docs/design.md` ("No variation selectors, joined sequences, flags or custom fonts") so untrusted PR text cannot exploit terminal width discrepancies.
- **Rejecting `..` anywhere in repository names** → Could reject a hypothetical repo literally containing two consecutive dots (e.g., `a..b`), while guaranteeing defense-in-depth against path traversal alongside allowing `.github` and single dots like `web.app`.

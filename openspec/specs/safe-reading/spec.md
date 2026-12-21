# safe-reading Specification

## Purpose

Protects users from terminal spoofing, invisible text injection, column overflow, and malformed links by sanitizing untrusted external text and strictly validating pull request identifiers and GitHub URLs.

## Requirements

### Requirement: Single-line external text sanitization

The system MUST sanitize untrusted single-line text by removing all terminal escape sequences (CSI, OSC, DCS, SOS, PM, APC, two-byte escape sequences, and lone ESC), C0 and C1 control characters, Unicode bidirectional controls, and invisible formatting characters, while collapsing whitespace separators into single spaces and trimming leading and trailing spaces.

#### Scenario: Terminal escape and spoofing payloads are stripped

- **WHEN** single-line external text contains ANSI color CSI codes, OSC hyperlink sequences, bidirectional override characters, zero-width spaces, or Unicode tag characters
- **THEN** the sanitized output contains none of those sequences or characters and retains the surrounding printable text

#### Scenario: Line breaks and repeated whitespace collapse to single spaces

- **WHEN** single-line external text contains tabs, carriage returns, line feeds, Unicode line separators, or repeated spaces
- **THEN** the sanitized output collapses whitespace runs into single ASCII spaces and trims outer whitespace

#### Scenario: Single-line sanitization is idempotent

- **WHEN** single-line sanitization is applied twice to any text input
- **THEN** the second pass produces output identical to the first pass

### Requirement: Multiline external text sanitization

The system MUST sanitize untrusted multiline text by removing the same terminal escape sequences, control characters, bidirectional controls, and invisible formatting characters while normalizing carriage-return and Unicode line separators into line feeds and preserving explicit line boundaries.

#### Scenario: Multiline text preserves line breaks while removing unsafe sequences

- **WHEN** multiline external text contains CRLF line endings, tabs, ANSI escape codes, and bidirectional override characters across multiple lines
- **THEN** the sanitized output preserves each line separated by line feeds, replaces tabs with spaces, and contains no escape sequences, other control characters, bidirectional controls, or invisible formatters

#### Scenario: Multiline sanitization is idempotent

- **WHEN** multiline sanitization is applied twice to any multiline text input
- **THEN** the second pass produces output identical to the first pass

### Requirement: Grapheme-safe display width and truncation

The system MUST measure text width in terminal display cells and truncate overflowing text with a caller-provided ellipsis without splitting grapheme clusters or exceeding the requested maximum column width.

#### Scenario: Wide and combining glyphs fit within the column budget

- **WHEN** text containing combining marks or double-width characters exceeds a maximum column width
- **THEN** truncation stops on a grapheme cluster boundary, appends the ellipsis, and produces text whose display width does not exceed the maximum column width

#### Scenario: Text within budget is unchanged

- **WHEN** text has a display width less than or equal to the maximum column width
- **THEN** truncation returns the text unchanged without appending an ellipsis

### Requirement: Strict pull request identifier validation

The system MUST accept only pull request identifiers whose owner is 1 to 39 ASCII alphanumeric or hyphen characters with no leading, trailing, or consecutive hyphens, whose repository name is 1 to 100 ASCII alphanumeric, period, underscore, or hyphen characters without parent-directory traversal, and whose pull request number is a positive integer of at least 1.

#### Scenario: Valid repository slug and number are accepted

- **WHEN** a pull request identifier such as `acme/web-app#95` or `acme/.github#1` is parsed or deserialized
- **THEN** validation succeeds and preserves the owner, repository name, and number

#### Scenario: Invalid identifiers and injection characters are rejected

- **WHEN** a pull request identifier has an empty or oversized owner or repository, consecutive or boundary hyphens in the owner, zero pull request number, path traversal (`..`, `/`, `\`), whitespace, control characters, or query/fragment characters (`?`, `#`, `@`, `:`)
- **THEN** validation rejects the identifier

### Requirement: Canonical GitHub pull request URL parsing and building

The system MUST accept pull request URLs strictly matching `https://github.com/<owner>/<repo>/pull/<number>` with validated components and MUST build browser URLs exclusively in that canonical form.

#### Scenario: Canonical HTTPS GitHub pull request URL round-trips

- **WHEN** `https://github.com/acme/web-app/pull/95` is parsed into a pull request identifier and formatted back as a URL
- **THEN** parsing succeeds and yields `https://github.com/acme/web-app/pull/95`

#### Scenario: Non-GitHub, non-HTTPS, or extra-path URLs are rejected

- **WHEN** a URL uses `http://` or `file://`, targets another host, embeds credentials or ports, or appends extra path segments, queries, or fragments
- **THEN** URL parsing rejects the input

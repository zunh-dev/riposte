## ADDED Requirements

### Requirement: Comment-only review History wording and burst condensation

History across wide Details, medium Details, and phone History MUST render comment-only reviews with inline comments using `💬` and `{Actor} left 1 comment` or `{Actor} left N comments` (`You` for the viewer), keeping `👀 {Actor} reviewed` only for zero-comment or dismissed reviews. Consecutive same-author comment-only reviews with inline comments within 5 minutes on the same local day MUST condense before slicing, summing counts at the latest timestamp.

#### Scenario: Four single inline comments in a burst condense into one count-bearing entry

- **WHEN** Mina posts four single inline review comments within 5 minutes on the same local day before a push and review request, followed by older timeline events
- **THEN** wide Details condenses the four events into one `💬 Mina left 4 comments` line at the latest comment's local time before capping at 6 entries, leaving room for earlier events
- **AND** medium Details shows the condensed entry as one of its 2 history slots and phone History shows one condensed entry

#### Scenario: Isolated single comment, zero-comment review, and separated bursts stay distinct

- **WHEN** Mina posts one inline review comment, submits a zero-inline-comment review summary, or posts another inline comment more than 5 minutes later (or after an intervening push or different author)
- **THEN** the isolated single comment renders `💬 Mina left 1 comment`, the zero-inline-comment review renders `👀 Mina reviewed`, and separated bursts render as separate entries

## MODIFIED Requirements

### Requirement: Condensed local-time pull request history

`riposte history <pr>` MUST combine stored and fetched timeline events into a condensed, sanitized local-time (`HH:MM` and date) timeline with strictly observed counts for rounds, points, approvals, resets, and working time without guessing. Comment-only reviews with inline comments MUST render as `{author} left 1 comment` or `{author} left N comments` and condense consecutive same-author bursts within 5 minutes on the same local day at the latest timestamp.

#### Scenario: History prints local-time timeline and observed completion counts

- **WHEN** `riposte history acme/web-app#95` runs on a pull request with recorded reviews, pushes, approval reset, and re-approval
- **THEN** Riposte outputs local-time entries and exact observed counts for rounds, points, approvals, resets, and elapsed working time

#### Scenario: History condenses consecutive single inline review comments into one comment-count entry

- **WHEN** `riposte history acme/web-app#95` runs on a pull request where Mina posted four single inline review comments within 5 minutes on the same local day and Aiko later posted one isolated inline comment
- **THEN** the timeline condenses Mina's burst into one `Mina left 4 comments` entry at the latest timestamp of the burst and renders Aiko's entry as `Aiko left 1 comment`
- **AND** a zero-inline-comment review summary by Jonas still renders as `Reviewed by Jonas`

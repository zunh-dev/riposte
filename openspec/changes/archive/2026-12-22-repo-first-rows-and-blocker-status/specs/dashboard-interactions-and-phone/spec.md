## MODIFIED Requirements

### Requirement: Live Find filter with grapheme subsequence highlighting

Find MUST split the trimmed lowercase query on whitespace and match PRs where every token is an ordered grapheme subsequence in any complete cleaned lowercase source field (title, team, repo, `#number`, author/byline, provider, status clauses, activity including `watching`, or overview facts). Find MUST keep board order, unfiltered tab counts, repository-first previews, older Done today matches, underlined graphemes, Enter to apply, and distinct Clear and Apply targets.

#### Scenario: Live subsequence filtering, preview navigation, apply, and cancel

- **WHEN** the user types a multi-token query in Find (such as `api #98 Mina` or `Claude watching`), previews matches with Up/Down, and either applies with Enter or cancels with Escape
- **THEN** matching rows render in the shared repository-first geometry with underlined grapheme spans including older Done today items while tab counts stay unfiltered, and empty results show `No matches. Clear filter.`
- **AND** Enter applies the filter returning to List without launching, whereas Escape restores the prior filter and selection

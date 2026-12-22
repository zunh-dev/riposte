## MODIFIED Requirements

### Requirement: Row budget shedding and grapheme-safe text fitting

Pull request rows MUST omit progress bars and bare fractions on the board and Find results (keeping Week sparklines), show labeled review points (`1 open point`, `2 points resolved`), right-align `[points]  [author]  [repo#number]  [age]` on line 1, and give line 2 full width for lead status plus ` · ` and deduplicated readiness facts. Rows MUST measure cleaned graphemes, protect title width `max(12, min(22, title_width))` before shedding, and wrap clauses without edge separators.

#### Scenario: Long Unicode titles and narrow widths shed metadata without splitting graphemes

- **WHEN** rows containing combining marks, wide CJK glyphs, review points, and long titles render across boundary widths (`38` to `120` columns and `256` columns)
- **THEN** no `█` or `░` progress bar or bare fraction renders on the board, no grapheme cluster splits, no line overflows its inner width, and metadata sheds cleanly while line 2 packs full-width status and readiness overview clauses

## ADDED Requirements

### Requirement: Assigned reviewers in Details and named reviewer History

Details MUST render assigned pending reviewers (`Pending reviews (N)  Aiko, team WEB`) alongside independent approval and change-request lines across wide, medium, and phone layouts without treating pending assignments as merge blockers. History lines MUST name requested reviewers and dismissed review authors (`Asked Aiko to review`, `Asked team WEB to review`, `Asked you to review`, `Mina's review dismissed by Jonas`).

#### Scenario: Details displays pending reviewers and named History events cleanly

- **WHEN** a pull request has pending review requests (`Aiko`, `team WEB`) and timeline `ReviewRequested` and `ReviewDismissed` events
- **THEN** wide, medium, and phone Details show `Pending reviews (2)  Aiko, team WEB` and History renders `Asked Aiko to review`, `Asked team WEB to review`, and `Mina's review dismissed by Jonas`

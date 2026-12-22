## MODIFIED Requirements

### Requirement: Row budget shedding and grapheme-safe text fitting

Pull request rows MUST omit progress bars and bare fractions on the board and Find results and use a repository-first aligned layout. Desktop rows (`C >= 59`) MUST anchor fixed repository (`R` = 10/12/16/20, bold `Text`) and bold `#number` (`Yours`/`Others`) columns with ownership bylines beneath; phone cards (`38..=69`) MUST move identity and age into the top border. Rows MUST preserve >= 12 title cells and measure cleaned graphemes without splitting graphemes or numbers.

#### Scenario: Long Unicode titles and narrow widths shed metadata without splitting graphemes

- **WHEN** rows containing long repository names, wide PR numbers, cross-owner repository collisions, combining marks, wide CJK glyphs, and long titles render across boundary widths (`38` to `120` columns and `256` columns)
- **THEN** no `█` or `░` progress bar or bare fraction renders on the board, long repository names middle-ellipsize preserving suffixes, colliding repositories show `owner/repo`, indivisible PR numbers never truncate, no grapheme cluster splits, and no line overflows its inner width

#### Scenario: Multi-repo team aligns repositories and highlights every PR number equally

- **WHEN** team `WEB` contains authored, teammate, and bot pull requests spanning `acme/web-app` and `acme/api` across desktop widths (`59` to `256` columns) and phone widths (`38` to `69` columns)
- **THEN** desktop rows align repository, bold `#number`, title, byline, and blocker-first status in fixed columns (`R + 11`) with cyan bold numbers for authored PRs and pink bold numbers for teammate and bot PRs
- **AND** phone cards render `{repo}#{number} by {author}` and age in the top border (moving overflowing agent activity to the bottom border) while preserving `NO_COLOR` cues

### Requirement: Assigned reviewers in Details and named reviewer History

Details MUST render split-styled canonical identity (`owner/repo#number · short_sha · by <owner>` with style-preserving `OSC 8` hyperlinks on verified hosts), complete unwrapped titles and reachable actions across wide, medium, and phone layouts, typed readiness items placing `Pending reviews (N)  Aiko, team WEB` after review verdicts without treating pending assignments as merge blockers, and named reviewer History events.

#### Scenario: Details displays pending reviewers and named History events cleanly

- **WHEN** a pull request has a long title, pending review requests (`Aiko`, `team WEB`), and timeline `ReviewRequested` and `ReviewDismissed` events
- **THEN** wide, medium, and phone Details show split-styled identity with byline, complete unwrapped titles, all eligible actions, `Pending reviews (2)  Aiko, team WEB` in canonical readiness order, and History renders `Asked Aiko to review`, `Asked team WEB to review`, and `Mina's review dismissed by Jonas`

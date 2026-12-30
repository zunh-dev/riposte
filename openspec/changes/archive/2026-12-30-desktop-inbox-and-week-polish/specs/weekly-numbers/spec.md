# weekly-numbers Delta Specification

## MODIFIED Requirements

### Requirement: Stuck open pull requests and plain-word trends

Stuck pull requests MUST list open ready-for-review pull requests quiet for at least 2 working days where the signed-in viewer is involved (authored, requested reviewer or team, reviewed, active/recorded session, or viewer-involved overview), ordered longest-stuck first, with sanitized titles, working idle duration, and plain-English wait summaries. Trend wording (`faster` or `slower`) requires at least 3 samples and a 20% change (`steady` within 20%). Teammates MUST NEVER be ranked.

#### Scenario: Trend threshold requires at least 3 samples and 20% change

- **WHEN** a metric has 2 samples differing by 40% versus 3 samples differing by 19% versus 3 samples differing by 20%
- **THEN** the 2-sample week omits any trend word, the 19% week reports `steady`, and the 20% week reports `faster` or `slower`

#### Scenario: Unrelated organization pull requests are excluded from stuck pull requests

- **WHEN** cached open pull requests include an author-owned PR quiet for 3 working days, a teammate PR requesting the viewer's review quiet for 4 working days, and an unrelated bot PR quiet for 99 working days where the viewer is neither author, requested reviewer, reviewer, nor session owner
- **THEN** only the viewer's authored and review-requested pull requests appear in Stuck pull requests and the unrelated bot PR is excluded

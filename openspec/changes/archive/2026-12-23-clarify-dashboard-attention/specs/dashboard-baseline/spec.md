# Spec Delta

## ADDED Requirements

### Requirement: Team attention count labels

The active dashboard tab MUST identify its unfiltered Needs you count with the Needs you bell when emoji are enabled. Disabling emoji MUST keep the count visible. Help MUST explain what the counts mean.

#### Scenario: No PRs need attention

- **WHEN** a team has waiting PRs and no Needs you PRs
- **THEN** its selected tab shows a zero attention count even while the waiting PRs remain visible

### Requirement: Full-height selection marker

A selected PR MUST have a one-cell marker on each visible line in its existing leading padding, retaining the first-line cursor and an ASCII fallback for wide ambiguous glyphs.

#### Scenario: Selection moves

- **WHEN** a different multi-line PR is selected
- **THEN** the marker moves with the selection without changing the content columns or row heights

### Requirement: Reviewer merge handoff

Details MUST identify the author as the next actor when a merge-ready reviewer PR is waiting for the author to merge, including during an active or watching session. The dashboard MUST distinguish the viewer's own review from another reviewer's and preserve earlier approval qualifiers.

#### Scenario: Teammate can merge

- **WHEN** the viewer has approved a teammate's PR and only the author's merge remains
- **THEN** details show that the author is expected to merge alongside the readiness checks

#### Scenario: Viewer is responsible

- **WHEN** a merge-ready PR belongs to the viewer or is a bot update for the viewer to land
- **THEN** details do not indicate that the author must merge

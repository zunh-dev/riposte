## ADDED Requirements

### Requirement: Read-only repository permission and external-contributor metadata

Batched detail GraphQL queries MUST fetch read-only scalar fields `viewerPermission` on each repository alongside `isCrossRepository` and `authorAssociation` on each pull request without increasing detail query point cost, and overview queries MUST carry `isCrossRepository` and `authorAssociation` at zero extra node cost so overview-only external fork pull requests clamp default finish mode before details load.

#### Scenario: Detail query decodes viewer permission and external fork association cleanly

- **WHEN** a batched detail response returns `viewerPermission = "ADMIN"`, `isCrossRepository = true`, and `authorAssociation = "FIRST_TIME_CONTRIBUTOR"`
- **THEN** Riposte records `viewer_permission = Admin`, `is_cross_repository = true`, and `author_association = FirstTimeContributor` at zero additional GraphQL detail cost

### Requirement: Opt-in maintainer repository overview discovery

When at least one configured `[[repo]]` with `maintainer = true` belongs to configured `owners`, the overview query MUST include an open pull request search bucket scoped to those maintainer repositories, omit those repositories from the separate update-bot bucket to avoid redundant queries, and reserve 3 worst-case overview points when both update-bot and maintainer buckets are active (2 points otherwise).

#### Scenario: Maintainer repositories discover unrequested external pull requests without flooding other repos

- **WHEN** `owners = ["acme"]`, `acme/design-kit` sets `maintainer = true`, `acme/web-app` leaves `maintainer = false`, and an external contributor opens an unrequested pull request in each repository
- **THEN** the overview query includes the `acme/design-kit` external pull request via the maintainer bucket while excluding the unrequested `acme/web-app` pull request
- **AND** `acme/design-kit` is not duplicated in the update-bot bucket

#### Scenario: Maintainer-only repository setup keeps 4 overview buckets

- **WHEN** every configured repository under `owners` sets `maintainer = true`
- **THEN** the overview query omits the redundant update-bot bucket and stays within 4 buckets (2 worst-case points)

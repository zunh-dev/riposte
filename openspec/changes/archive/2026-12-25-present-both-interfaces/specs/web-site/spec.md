## RENAMED Requirements

- FROM: `### Requirement: Two-page TUI promotional site and searchable manual`
- TO: `### Requirement: Two-page promotional site and searchable manual`

## MODIFIED Requirements

### Requirement: Two-page promotional site and searchable manual

The static site MUST publish a promotional homepage at `/`, a searchable desktop, terminal and CLI manual at `/docs/`, and a dedicated `404.html` error page without rewriting missing paths to `/`. Both `/` and `/docs/` MUST present the desktop Inbox and terminal dashboard as two interfaces to the same local PRs, decisions and settings.

#### Scenario: Clean build emits the two canonical routes and error page

- **WHEN** the static site build completes from clean source inputs
- **THEN** the publish directory contains `index.html`, `docs/index.html`, and `404.html` with root-relative asset paths
- **AND** `404.html` omits canonical and social-card tags, includes `noindex`, and never echoes the requested path

#### Scenario: Exploring the two interfaces

- **WHEN** a visitor opens the promo page
- **THEN** they can inspect theme-matched native demo imagery and use the interactive terminal example
- **AND** a reader can reach the desktop guide from the homepage, manual navigation and local GUI search

### Requirement: Identical OS support and installation module on both pages

Both pages MUST offer the same supported platforms, four pinned installation methods, checksum checks before extraction and an offline demo. The homepage MAY summarize setup and link to full PATH, compiler, Windows issue and upgrade guidance in the manual. Identical commands and release URLs MUST use shared build inputs.

#### Scenario: Deep links and history select the matching install method

- **WHEN** a visitor opens either page at an installation method or returns via browser history
- **THEN** the requested method opens, an empty fragment or #install selects Installer and unrelated fragments preserve the current choice
- **AND** the support information and #demo remain visible

#### Scenario: Choosing a setup path

- **WHEN** a reader chooses between desktop and terminal
- **THEN** both pages distinguish the released terminal dashboard and CLI from the desktop source build and link to instructions for each
- **AND** the manual covers both demos, shared live setup, the Finish selector, Settings and how to return from the embedded terminal

## ADDED Requirements

### Requirement: Inline repository folder discovery and linking

When a selected open pull request lacks a valid local repository folder, Desktop Details SHALL provide inline discovery and linking controls. In live mode, Riposte SHALL search sibling roots of configured repositories and safe developer directories in the background once per repository, offer one-click **Link folder** confirmation for a matching Git clone, and offer **Choose folder…** via the native directory picker with Git origin validation and comment-preserving saves.

#### Scenario: Discovered local clone links with one click

- **WHEN** a live reviewer selects a pull request for `acme/api` with no `[[repo]]` entry and a matching local Git clone exists beside another configured repository or in a safe developer root
- **THEN** Details displays the discovered portable path and a **Link folder** action
- **AND** selecting **Link folder** writes a validated, comment-preserving `[[repo]]` entry to `config.toml` without overwriting concurrent edits, clearing the missing-folder notice upon reload

#### Scenario: Native folder picker validates Git origin before linking

- **WHEN** a reviewer uses **Choose folder…** for `acme/api` and selects a local directory
- **THEN** a Git repository whose `origin` matches `acme/api` is saved immediately (updating an existing missing `[[repo]]` path in place while keeping `rex_session` and `agent`)
- **AND** a non-Git folder or a clone whose `origin` belongs to `acme/web-app` is refused with an inline explanation without modifying `config.toml`
- **AND** a Git repository with an unrecognized remote URL warns the reviewer and requires explicit **Link anyway** confirmation before saving

#### Scenario: Demo mode keeps folder discovery off disk

- **WHEN** a pull request lacks a repository mapping in demo mode
- **THEN** Desktop Details does not automatically scan the local filesystem and any inline folder linking stays strictly in memory

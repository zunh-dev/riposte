# Spec Delta

## ADDED Requirements

### Requirement: WSL 2 local report opening fallback

On Linux under WSL 2, after canonical containment verification passes, opening a saved local report MUST pass argv-only commands without a shell: try `wslview <path>` when available, else convert the contained path via `wslpath -w` and launch Windows `explorer.exe` (accepting exit status 0 or 1), falling back to `xdg-open <path>` when available.

#### Scenario: WSL 2 opens a contained local report via wslpath and explorer.exe

- **WHEN** Riposte opens a verified local report inside the reports directory on Linux under WSL 2 without `wslview`
- **THEN** Riposte converts the canonical path with `wslpath -w` and launches Windows `explorer.exe` via argv, treating exit status `0` or `1` as success

#### Scenario: Traversal and symlink escapes are rejected before any WSL opener runs

- **WHEN** an open request on Linux under WSL 2 targets a path escaping the reports directory or a symlink pointing outside it
- **THEN** Riposte refuses the open request without running `wslview`, `wslpath`, `explorer.exe`, or `xdg-open`

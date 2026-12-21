# Design

## Context

Issue #11 builds `riposte setup` and `riposte doctor` on top of the read-only GitHub client (`#5`), configuration parser (`#3`), multi-agent adapters (`#9`), and embedded skills (`#10`). Shared boundaries are documented in `docs/architecture.md`, `docs/configuration.md`, and `docs/security.md`.

## Goals / Non-Goals

**Goals:**

- Keep all discovery and diagnostic checks injectable behind `GitHubReader`, `ProgramRunner`, `AgentEnvProbe`, and `SkillEnv` so every scenario runs offline and deterministically in tests.
- Preserve existing comments, formatting, and dotfile symlinks when re-running `riposte setup` on an existing `config.toml`, validating the full merged file via `Config::parse_str` before writing a single byte.
- Highlight every `finish = "auto"` team and repository prominently in `riposte doctor` and return exit code `3` whenever `gh` sign-in is required.

**Non-Goals:**

- Writing to GitHub or modifying repository remotes/branches during setup or diagnostics.

## Decisions

### Comment-preserving append and symlink writing

When appending missing `[[team]]` or `[[repo]]` entries to an existing `config.toml`, `setup` keeps existing file bytes intact and appends only missing table blocks (editing only the `owners` array via `toml_edit` when newly discovered owners are added). When `config.toml` is a symlink, `setup` resolves the target path via `fs::canonicalize` and writes through to the target so dotfile symlinks remain intact.

### Bounded local clone scanning

Local Git clone discovery scans configured or standard roots (`~/code`, `~/dev`, `~/src`, `~/projects`) to depth 3, skipping `.git`, `target`, and `node_modules`, parsing `origin` URLs directly from `.git/config` (handling SSH and HTTPS GitHub URLs) with `git remote get-url origin` fallback via `ProgramRunner`.

### Rust-specific concerns

- **Zero shell spawning:** `gh auth status`, `git`, `rex ls --json`, and agent auth checks run strictly through `riposte-app::program::ProgramRunner` with short explicit timeouts.
- **User-only permissions:** New configuration directories use `0700` and newly created `config.toml` files use `0600` on Unix.
- **Sanitized output:** Every path, stderr snippet, team key, repository slug, and diagnostic error passes `riposte_core::clean` before printing.

## Risks / Trade-offs

- **Offline first-run setup:** If GitHub is unreachable (non-auth error) during `setup`, local clone, agent, and Rex discovery still operate cleanly; GitHub authentication failures abort cleanly with exit code `3`.

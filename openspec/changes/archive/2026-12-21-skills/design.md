# Design

## Context

Issue #10 embeds the four workflow skills into `crates/riposte-app/src/skills.rs` and manages installation across the provider paths verified in spike `#8` (`docs/architecture.md#provider-capability-matrix`).

## Goals / Non-Goals

**Goals:**

- Keep installed skills and CLI commands synchronized by embedding skills with `include_str!` and stamping YAML frontmatter with `CARGO_PKG_VERSION`.
- Never silently overwrite user-modified skill files: compare against both embedded content digests and a local Riposte-managed manifest, show unified diffs, require explicit confirmation, and save timestamped `.bak` backups.
- Keep zero extra dependencies in `Cargo.lock` by implementing deterministic FIPS 180-4 SHA-256 and LCS unified diffs directly in safe Rust.

**Non-Goals:**

- Remote skill registry fetching or self-updating skills over the network.

## Decisions

### Managed manifest and four-state classification

A user-only (`0600`) manifest stored under Riposte's XDG data directory records the path, version, and SHA-256 digest of each skill file written by Riposte. Any existing file whose digest neither matches the current embedded asset nor matches the manifest record is classified as `HandEdited`, failing closed against silent overwrites even if written before Riposte managed that directory.

### Deduplicated cross-provider installation

Antigravity, Codex, and Grok share `~/.agents/skills/<name>/SKILL.md`. The installer merges requested provider targets by path before inspecting, diffing, backing up, or writing so shared paths are processed once and reported with all owning providers.

### Rust-specific concerns

- **Zero `unsafe` and zero panics:** Both the pure-Rust SHA-256 implementation and line-level unified diff avoid unchecked indexing and `unwrap`/`expect` in production code.
- **User-only permissions:** Newly created skill and manifest directories use `0700` on Unix; written `SKILL.md`, `.bak`, and manifest files use `0600`.
- **Clean stdout on skill CLI commands:** Version-mismatch hints are emitted exclusively to stderr and never alter stdout or exit codes so machine-readable outputs (`GO <sha>`, question IDs) stay intact.

## Risks / Trade-offs

- **Version bump discipline:** A unit test verifies every embedded `SKILL.md` carries `riposte-version` matching `env!("CARGO_PKG_VERSION")` so release bumps cannot drift silently.

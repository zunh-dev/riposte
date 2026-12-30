# Contributing

## Set up

Install [mise](https://mise.jdx.dev). It pins Rust and every verification tool with checksums.

```sh
mise trust
mise install
mise run setup   # installs lefthook Git hooks
mise run check   # runs everything CI checks
```

Without mise, install Rust `1.100.0` (matching [`rust-toolchain.toml`](rust-toolchain.toml)) and the tools listed in [`mise.toml`](mise.toml), then run the task commands directly.

## Everyday commands

| Command | Does |
|---|---|
| `mise run check` | Root workspace and site checks (`lint`, `test`, `build`, `spec`, `docs`, `site-test`) |
| `mise run gui-check` | [Desktop package checks](docs/gui-architecture.md#build-and-verification), separate from the root workspace |
| `mise run gui-dev -- --demo` | Open the native Inbox with sample PRs. Use `cargo run --bin riposte -- --demo` for the terminal dashboard. |
| `mise run lint` | `rustfmt`, `clippy -D warnings`, `cargo shear`, and `taplo` |
| `mise run test` | Workspace tests with `cargo-nextest` plus doc tests |
| `mise run fmt` | Formats Rust and TOML files |
| `mise run spec` | Validates OpenSpec specs and active changes strictly |
| `mise run docs` | Runs `typos`, `markdownlint-cli2`, and offline `lychee` link checks |
| `mise run audit` | Runs `cargo-deny`, `gitleaks`, `actionlint`, and `zizmor` |
| `mise run outdated` | Lists available Cargo and mise updates |
| `mise run update` | Updates Cargo and mise dependencies, refreshes `mise.lock`, and re-runs `check` and `audit` |
| `mise run release-try` | Builds the release binary locally without publishing |
| `mise run release-try-macos` | Builds release CLI + Desktop locally and verifies the macOS DMG |

## AI harness compatibility

Development in this repository works uniformly across **Claude Code**, **OpenAI Codex**, **Antigravity**, and **Grok Build**:

| Harness | Project instructions | Project skills | OpenSpec invocation |
|---|---|---|---|
| **Claude Code** | `CLAUDE.md` (`@AGENTS.md`) | `.claude/skills/` → `.agents/skills/` | `/openspec-propose`, `/openspec-apply-change`, `/openspec-archive-change` |
| **OpenAI Codex** | `AGENTS.md` | `.agents/skills/` | `$openspec-propose`, `$openspec-apply-change`, `$openspec-archive-change` |
| **Antigravity** | `AGENTS.md` | `.agents/skills/` | `/openspec-propose`, `/openspec-apply-change`, `/openspec-archive-change` |
| **Grok Build** | `AGENTS.md` *(requires folder trust)* | `.grok/skills/` → `.agents/skills/` | `/openspec-propose`, `/openspec-apply-change`, `/openspec-archive-change` |

To refresh project-scoped OpenSpec skills after upgrading `@fission-ai/openspec`, run `mise exec -- openspec update`.

## From issue to release

1. **Issue:** Describes the user outcome or prove-first assumption (see [`docs/roadmap.md`](docs/roadmap.md)).
2. **OpenSpec change:** Behavior changes start as a proposal under `openspec/changes/<slug>/`. Small bug fixes that preserve existing spec behavior do not require a new change.
3. **Pull request:** Implements tasks with tests proving observable behavior. Multi-PR changes archive the OpenSpec change in the final PR.
4. **Release:** Milestones map to versioned releases created from `main` via `mise run release <version>`.

## Release runners and recovery

macOS builds use GitHub-hosted Apple Silicon by default. To use Blacksmith for macOS release and packaging builds, connect its runners to this repository and set the Actions variable `RIPOSTE_BLACKSMITH_MACOS` to `true`.

If a runner is unavailable after signing a release, run `gh workflow run release.yml --ref main -f tag=v0.6.2` with the affected version. This read-only rebuild uses GitHub-hosted runners and requires a verified annotated tag pointing to a commit on `main`. It produces all three archives and cannot publish. Verify the tag, workflow commit, smoke tests and archive digests before recovering a release. Keep the signed tag in place.

## Rules that matter

- **Keep domain rules pure.** Anything in `riposte-core` must be deterministic and free of I/O or hidden clocks.
- **Test behavior, not internals.** Every bug fix includes a regression test that fails without the fix.
- **Keep dependencies lean.** Every added crate requires a clear rationale in the pull request and an entry in [`docs/architecture.md`](docs/architecture.md#dependencies).
- **Never commit private work details.** Use invented examples (`acme/web-app`, `WEB-311`, Mina, Jonas, Aiko). Add local private terms to `.git/info/private-words` (one per line) so the pre-commit hook blocks accidental leaks.
- **Signed commits** with clear messages describing what changes for the user.

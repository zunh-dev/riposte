# Change: Watch reactivity and bounded settling

## Why

Coding agents waiting in `riposte watch` currently take too long to react to pull request reviews and updates:

1. Formal review decisions (`APPROVED`, `CHANGES_REQUESTED`, `DISMISSED`) fall into the same burst-settling delay as standalone comments, adding 60 seconds (or 150 seconds for reviewers) on top of polling latency even though there is nothing further to wait for.
2. Burst settling has no upper bound, so a long stream of trickling comments or pushes can repeatedly reset the settling deadline and postpone wakeup indefinitely.
3. Because `gh event listen` does not exist in `gh 2.100.0` (verified in Spike `#1`), `riposte watch` relies exclusively on its 90-second direct GitHub poll and ignores fresher detailed pull request snapshots that a running desktop or terminal dashboard already writes into shared local storage every 30 seconds.
4. Watch polling cadence and burst-settling durations are hardcoded rather than configurable alongside `[refresh]`.

## What Changes

- Wake `riposte watch` immediately without burst-settling delay whenever a formal review decision arrives (`Approved`, `ChangesRequested`, or `Dismissed`), including mid-burst, while keeping comment-only reviews (`Commented`), standalone comments, and commit pushes coalesced.
- Shorten default watch burst settling to 60 seconds across all roles, enforce a cumulative maximum settling cap (default 3 minutes) so continuous bursts always wake predictably, and allow `0s` settling to opt out of burst waiting.
- Piggyback on fresher detailed pull request snapshots written to shared local storage by a running dashboard on the existing 2-second local check so `riposte watch` detects reviews, comments, pushes, merges, and `--checks` completions within 2 seconds of a dashboard refresh at zero extra GitHub GraphQL cost, while adjusting its own next fallback poll to avoid redundant immediate fetches.
- Lower the default fallback GitHub polling interval for `riposte watch` from 90 seconds to 60 seconds (`1m`), and introduce an optional `[watch]` configuration table (`poll`, `settle`, `max_settle`) with strict validation, Desktop Settings guided inputs on the Agents page, and updated documentation.

## Capabilities

### Modified Capabilities

- `skill-workflow-cli`: Immediate watch wakeups on formal review decisions, bounded burst-settling cap, 60-second default settling and fallback poll cadence, and zero-cost 2-second local snapshot piggybacking.
- `configuration`: Optional `[watch]` table (`poll`, `settle`, `max_settle`) with duration validation, bounds, ordering checks, and spelling suggestions.
- `desktop-inbox`: Guided inputs for `[watch]` timings (`settle`, `max_settle`, `poll`) on the Agents page in Desktop Settings.

## Impact

- Pure domain rules (`crates/riposte-core`): add `PrNews::is_immediate_watch_decision` helper classifying terminal lifecycle states and formal non-comment review verdicts.
- Application workflows & config (`crates/riposte-app`): add `WatchConfig`, `WatchTimings`, shared watch PR evaluation, bounded settling state, SQLite snapshot piggybacking, and lower `WATCH_POLL_FALLBACK_CADENCE` to `60 s`.
- CLI (`crates/riposte`): load optional `[watch]` configuration for `riposte watch` with safe fallback to defaults.
- Desktop UI (`crates/riposte-gui`): add guided `[watch]` duration fields on Settings → Agents.
- Documentation (`docs/configuration.md`, `docs/architecture.md`): document `[watch]`, updated defaults, and GraphQL budget accounting.

# Design

## Approach

Enforce configured-repository scoping for update-bot pull requests at both the GitHub overview refresh boundary (`riposte-app`) and pure board classification (`riposte-core`) so neither live refreshes nor cached/offline reads (`riposte list --known`, startup cache, config edits) ever surface unrequested org-wide bot pull requests.

1. **Configured repository set (`riposte-app::config::Config::configured_repos`):**
   - Collect the deduplicated union of `[[team]].repos` and `[[repo]].name` preserving config order (case-insensitive deduplication).
2. **Overview query & filtering (`riposte-app::github`):**
   - Validate and filter `configured_repos` to valid `owner/repo` slugs belonging to configured `owners`.
   - When the eligible configured-repo list is empty, run `build_overview_query_with_bots(false)` (3 buckets: `authored`, `reviewRequested`, `reviewed`; no `botPrs` bucket).
   - When non-empty, run the 4-bucket overview query with `repo:<owner>/<repo>` qualifiers in `botQuery` whenever the query fits within GitHub's 256-character search query limit; if a large configured-repo list would exceed 256 characters, fall back to `user:<owner>` in the search query and always post-filter `botPrs` nodes in `parse_overview_payload_with_repos` strictly to the configured-repo set.
   - Never filter `authored`, `reviewRequested`, or `reviewed` by `configured_repos`—only by `owners`—so a bot pull request in an unconfigured repo where the user is requested or already reviewed still appears.
3. **Pure domain guard (`riposte-core::board`):**
   - Add `configured_repos: &'a [String]` to `BoardContext<'a>`.
   - Helper `is_configured_repo(key, teams, configured_repos)` matches `key.repo_slug()` case-insensitively against both `teams[*].repos` and `configured_repos`.
   - In `classify_pull_request`, for open bot-authored pull requests (`is_bot`) that have no active linked session and no viewer involvement (not viewer-authored, no direct/team review request for viewer, no prior viewer review), return `None` unless `is_configured_repo` is `true`.
4. **Prove-first verification:**
   - Verified read-only against GitHub GraphQL (`gh api graphql`) that `is:pr is:open repo:owner/a repo:owner/b author:app/renovate author:app/dependabot sort:updated-desc` executes cleanly at 1 GraphQL point.

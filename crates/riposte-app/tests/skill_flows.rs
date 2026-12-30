//! Deterministic virtual-time integration tests for `riposte_app::flows` covering every skill
//! workflow command (`state`, `watch`, `history`, `ask`, `hold`, `done`), 30-second heartbeats,
//! bounded burst settling, immediate formal review decision wakeups, 2-second answer and SQLite
//! snapshot polling, backend hold-revision verification (`CacheLag`, `Offline`, `MissingEvidence`,
//! permanent `Superseded`, `Verified`), TOCTOU final `GO` -> `STALE` protection, hostile preview
//! rejection, `SIGINT` cancellation, and exit code mapping.

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use jiff::tz::TimeZone;
    use jiff::{SignedDuration, Timestamp};
    use riposte_app::flows::{
        AskRequest, AskSettledRequest, DoneRequest, FlowError, HistoryRequest, HoldOutcome,
        HoldReadObservation, HoldReadResult, HoldRequest, HoldVerificationTracker, SessionContext,
        StateRequest, WatchCheckOutcome, WatchOutcome, WatchRequest, WatchTimings,
        fetch_and_verify_hold_revision, format_history_report, format_hold_outcome,
        format_state_report, format_watch_outcome, link_or_update_session, parse_hold_plan_input,
        parse_pr_arg, parse_question_input, run_ask, run_ask_settled, run_done, run_history,
        run_hold, run_state, run_watch, verify_hold_revision,
        verify_hold_revision_with_maintainers,
    };
    use riposte_app::github::{
        DetailResponse, EventStreamSupport, FixtureReader, GitHubError, GitHubReader,
        OverviewResponse, parse_details_payload,
    };
    use riposte_app::program::{BoxFuture, Clock};
    use riposte_app::store::{
        HoldDecision, HoldDecisionOutcome, HoldDecisionRequest, QuestionAnswerOutcome,
        QuestionAnswerRequest, SqliteStore, StoreError, StoredSnapshot,
    };
    use riposte_core::agent::{
        AgentProvider, HoldActionKind, HoldRecord, HoldState, HoldVerification, MergeMethod,
        MergePlan, QuestionAnswer, QuestionState, Role, SessionSignal, StaleReason,
        resolve_session_signal,
    };
    use riposte_core::pull::{
        CheckConclusion, CheckStatus, Mergeability, PrEvent, PrEventKind, PrKey, PrLifecycleState,
        PrNews, PullRequest, Review, ReviewRequest, ReviewVerdict, Viewer,
    };
    use riposte_core::week::WorkingCalendar;
    use tokio_util::sync::CancellationToken;

    /// Controllable clock synchronized with `tokio::time::pause()` / `tokio::time::advance(...)`.
    #[derive(Debug)]
    struct TokioSyncedClock {
        wall: Timestamp,
        mono: Instant,
        tokio_start: tokio::time::Instant,
    }

    impl TokioSyncedClock {
        fn new(initial_wall: Timestamp) -> Self {
            Self {
                wall: initial_wall,
                mono: Instant::now(),
                tokio_start: tokio::time::Instant::now(),
            }
        }
    }

    impl Clock for TokioSyncedClock {
        fn now(&self) -> Timestamp {
            let elapsed = tokio::time::Instant::now().saturating_duration_since(self.tokio_start);
            let signed = SignedDuration::try_from(elapsed).unwrap_or(SignedDuration::ZERO);
            self.wall.checked_add(signed).unwrap_or(self.wall)
        }

        fn monotonic_now(&self) -> Instant {
            let elapsed = tokio::time::Instant::now().saturating_duration_since(self.tokio_start);
            self.mono.checked_add(elapsed).unwrap_or(self.mono)
        }
    }

    fn ts(seconds: i64) -> Timestamp {
        Timestamp::from_second(seconds).expect("valid timestamp")
    }

    fn sha(ch: char) -> String {
        std::iter::repeat_n(ch, 40).collect()
    }

    fn make_pr(slug: &str, author: &str, head_sha: &str, now: Timestamp) -> PullRequest {
        PullRequest {
            key: PrKey::parse(slug).expect("valid PrKey"),
            title: "WEB-311 Mark months held".to_owned(),
            author: author.to_owned(),
            author_is_bot: false,
            overview_viewer_involved: false,
            detail_loaded: true,
            state: PrLifecycleState::Open,
            created_at: ts(now.as_second() - 3_600),
            updated_at: now,
            ready_at: Some(ts(now.as_second() - 3_600)),
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: head_sha.to_owned(),
            head_pushed_at: Some(ts(now.as_second() - 600)),
            checks: Some(vec![CheckStatus::required("ci", CheckConclusion::Passing)]),
            mergeability: Mergeability::Mergeable,
            review_decision: None,
            required_approvals: 1,
            reviews: vec![Review {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::Approved,
                submitted_at: ts(now.as_second() - 300),
                is_bot: false,
                commit_sha: Some(head_sha.to_owned()),
            }],
            review_requests: Vec::new(),
            review_requests_total: None,
            review_requests_truncated: false,
            resolved_threads: 2,
            total_threads: 2,
            review_threads: Vec::new(),
            threads_truncated: false,
            reviews_truncated: false,
            repo_merge_methods: None,
            merge_queue_enabled: false,
            in_merge_queue: false,
            viewer_permission: None,
            author_association: None,
            is_cross_repository: false,
            timeline: Vec::new(),
        }
    }

    fn make_merge_hold(
        id: &str,
        session_id: &str,
        pr_key: PrKey,
        head: &str,
        now: Timestamp,
    ) -> HoldRecord {
        HoldRecord {
            id: id.to_owned(),
            revision: 1,
            session_id: session_id.to_owned(),
            pr_key,
            head_sha: head.to_owned(),
            action_kind: HoldActionKind::Merge,
            review_lines: Vec::new(),
            merge_plan: Some(MergePlan {
                method: MergeMethod::Squash,
                base_branch: "main".to_owned(),
                summary: Some("Squash into main.".to_owned()),
            }),
            impact: Some("Deploys web-app".to_owned()),
            readiness_evidence: None,
            state: HoldState::Open,
            verification: HoldVerification::CacheLag,
            created_at: now,
            heartbeat_at: Some(now),
        }
    }

    async fn open_temp_store() -> (tempfile::TempDir, SqliteStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        (dir, store)
    }

    async fn wait_for_open_verified_hold(store: &SqliteStore) -> HoldRecord {
        for _ in 0..500 {
            let holds = store.load_open_holds().await.expect("load open holds");
            if let Some(found) = holds.into_iter().find(|h| h.verification.can_confirm()) {
                return found;
            }
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut holds = store.load_open_holds().await.expect("load open holds");
        assert!(
            !holds.is_empty(),
            "timed out waiting for verified open hold"
        );
        holds.remove(0)
    }

    async fn wait_for_watch_ready(
        store: &SqliteStore,
        reader: &FixtureReader,
        pr_key: &PrKey,
        min_detail_calls: usize,
    ) -> String {
        for _ in 0..500 {
            let sessions = store.load_sessions().await.expect("load sessions");
            let watching = sessions
                .into_iter()
                .find(|s| &s.pr_key == pr_key && s.watching);
            if let Some(sess) = watching
                && reader.recorded_detail_batches().len() >= min_detail_calls
            {
                // Allow the in-flight initial fetch to finish its trailing SQLite writes and
                // clear `in_flight = None` before virtual time advances.
                for _ in 0..20 {
                    tokio::task::yield_now().await;
                    std::thread::sleep(Duration::from_millis(1));
                }
                return sess.session_id;
            }
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(1));
        }
        let sessions = store.load_sessions().await.expect("load sessions");
        assert!(
            sessions.iter().any(|s| &s.pr_key == pr_key && s.watching),
            "timed out waiting for watching session"
        );
        sessions[0].session_id.clone()
    }

    async fn advance_and_settle(delta: Duration) {
        tokio::time::advance(delta).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        std::thread::sleep(Duration::from_millis(2));
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    async fn wait_for_detail_calls_without_advancing(reader: &FixtureReader, min_calls: usize) {
        for _ in 0..500 {
            if reader.recorded_detail_batches().len() >= min_calls {
                for _ in 0..20 {
                    tokio::task::yield_now().await;
                    std::thread::sleep(Duration::from_millis(1));
                }
                return;
            }
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            reader.recorded_detail_batches().len() >= min_calls,
            "timed out waiting for {min_calls} GitHub detail calls (got {})",
            reader.recorded_detail_batches().len()
        );
    }

    async fn await_without_advancing_time<T>(
        handle: tokio::task::JoinHandle<T>,
        context: &str,
    ) -> T {
        for _ in 0..500 {
            if handle.is_finished() {
                return handle.await.expect("join finished watch task");
            }
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            handle.is_finished(),
            "task did not finish without advancing virtual time: {context}"
        );
        handle.await.expect("join finished watch task")
    }

    async fn wait_for_session_heartbeat_at_least(
        store: &SqliteStore,
        session_id: &str,
        min_second: i64,
    ) -> Timestamp {
        for _ in 0..200 {
            if let Some(beat) = store
                .load_sessions()
                .await
                .expect("sessions")
                .into_iter()
                .find(|s| s.session_id == session_id)
                .and_then(|s| s.heartbeat_at)
                && beat.as_second() >= min_second
            {
                return beat;
            }
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(5));
        }
        store
            .load_sessions()
            .await
            .expect("sessions")
            .into_iter()
            .find(|s| s.session_id == session_id)
            .expect("session")
            .heartbeat_at
            .expect("heartbeat")
    }

    async fn wait_for_hold_heartbeat_at_least(
        store: &SqliteStore,
        hold_id: &str,
        min_second: i64,
    ) -> HoldRecord {
        for _ in 0..200 {
            if let Some(hold) = store
                .load_hold(hold_id.to_owned())
                .await
                .expect("load hold")
                && hold
                    .heartbeat_at
                    .is_some_and(|hb| hb.as_second() >= min_second)
            {
                return hold;
            }
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(5));
        }
        store
            .load_hold(hold_id.to_owned())
            .await
            .expect("load hold")
            .expect("hold exists")
    }

    async fn mark_initial_state(
        reader: &FixtureReader,
        store: &SqliteStore,
        clock: &dyn Clock,
        pr_key: PrKey,
        role: Role,
        session_ctx: SessionContext,
    ) {
        let _ = run_state(
            reader,
            store,
            clock,
            StateRequest {
                pr_key,
                role,
                all: false,
                viewer: Viewer::new("jonas"),
                maintainer_repos: Vec::new(),
                session_ctx,
            },
        )
        .await
        .expect("initial state");
    }

    #[test]
    fn pr_arg_and_provider_env_auto_linking_cover_all_four_agents() {
        let key_slug = parse_pr_arg("acme/web-app#95").expect("slug");
        let key_url = parse_pr_arg("https://github.com/acme/web-app/pull/95").expect("url");
        assert_eq!(key_slug, key_url);
        assert_eq!(parse_pr_arg("bad-pr").expect_err("invalid").exit_code(), 2);

        let cases = [
            ("CLAUDE_SESSION_ID", "cl-1", AgentProvider::Claude),
            ("AGY_CONVERSATION_ID", "agy-1", AgentProvider::Antigravity),
            ("CODEX_THREAD_ID", "cdx-1", AgentProvider::Codex),
            ("GROK_SESSION_ID", "grk-1", AgentProvider::Grok),
        ];
        for (var, val, expected_provider) in cases {
            let mut map = BTreeMap::new();
            map.insert(var.to_owned(), val.to_owned());
            map.insert("REX_BLOCK".to_owned(), "blk-9".to_owned());
            let ctx =
                SessionContext::from_flags_and_env(None, None, None, None, |k| map.get(k).cloned())
                    .expect("parse env");
            assert_eq!(ctx.provider, Some(expected_provider));
            assert_eq!(ctx.external_session_id.as_deref(), Some(val));
            assert_eq!(ctx.rex_block_id.as_deref(), Some("blk-9"));
        }
    }

    #[tokio::test]
    async fn state_sanitizes_marks_seen_including_merge_ready_and_shows_questions() {
        let (_dir, store) = open_temp_store().await;
        let now = ts(1_766_320_000);
        let clock = TokioSyncedClock::new(now);
        let reader = FixtureReader::new(Viewer::new("jonas"));
        let head = sha('a');
        let mut pr = make_pr("acme/web-app#95", "jonas", &head, now);
        pr.title = "WEB-311 \x1b[31mMark\x1b[0m \u{202E}months held".to_owned();
        reader.set_detail(pr.clone());

        let q_in = parse_question_input(
            "prompt = \"Ship behind a feature flag?\"\n[[option]]\nid = \"flag\"\nlabel = \"Use a flag\"\nrecommended = true\n[[option]]\nid = \"direct\"\nlabel = \"Ship directly\"\n",
        )
        .expect("parse question");
        let ctx = SessionContext {
            provider: Some(AgentProvider::Antigravity),
            ..SessionContext::default()
        };
        let q = run_ask(
            &store,
            &clock,
            AskRequest {
                pr_key: pr.key.clone(),
                role: Role::Author,
                input: q_in,
                session_ctx: ctx.clone(),
            },
        )
        .await
        .expect("run ask");

        let first = run_state(
            &reader,
            &store,
            &clock,
            StateRequest {
                pr_key: pr.key.clone(),
                role: Role::Author,
                all: false,
                viewer: Viewer::new("jonas"),
                maintainer_repos: Vec::new(),
                session_ctx: ctx,
            },
        )
        .await
        .expect("first state");

        assert!(first.news.contains(&PrNews::ReadyToMerge));
        assert_eq!(first.questions.len(), 1);
        assert_eq!(first.questions[0].id, q.id);

        let formatted = format_state_report(&first);
        assert!(!formatted.contains('\x1b'));
        assert!(!formatted.contains('\u{202E}'));
        assert!(formatted.contains("WEB-311 Mark months held"));
        assert!(formatted.contains("Ship behind a feature flag?"));

        let seen = store
            .load_seen(pr.key.clone(), Role::Author)
            .await
            .expect("load seen")
            .expect("seen saved");
        assert!(seen.was_merge_ready);

        let second = run_state(
            &reader,
            &store,
            &clock,
            StateRequest {
                pr_key: pr.key.clone(),
                role: Role::Author,
                all: false,
                viewer: Viewer::new("jonas"),
                maintainer_repos: Vec::new(),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("second state");
        assert_eq!(second.news.len(), 0);

        let full = run_state(
            &reader,
            &store,
            &clock,
            StateRequest {
                pr_key: pr.key,
                role: Role::Author,
                all: true,
                viewer: Viewer::new("jonas"),
                maintainer_repos: Vec::new(),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("full state");
        assert!(full.news.contains(&PrNews::ReadyToMerge));
    }

    fn comment_event(id: &str, at: Timestamp, author: &str) -> PrEvent {
        PrEvent {
            id: id.to_owned(),
            at,
            kind: PrEventKind::CommentAdded {
                author: author.to_owned(),
                is_bot: false,
            },
        }
    }

    #[tokio::test(start_paused = true)]
    async fn watch_author_60s_settling_resets_on_burst_and_emits_30s_heartbeats() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let mut pr = make_pr("acme/web-app#95", "jonas", &sha('a'), t0);
        pr.reviews.clear();
        pr.resolved_threads = 0;
        pr.total_threads = 0;
        reader.set_detail(pr.clone());

        let ctx = SessionContext {
            provider: Some(AgentProvider::Claude),
            session_id: Some("sess-author".to_owned()),
            ..SessionContext::default()
        };
        mark_initial_state(
            reader.as_ref(),
            &store,
            clock.as_ref(),
            pr.key.clone(),
            Role::Author,
            ctx.clone(),
        )
        .await;

        let cancel = CancellationToken::new();
        let watch_handle = {
            let (reader, store, clock, cancel, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                cancel.clone(),
                pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: false,
                        max_hours: Some(2),
                        viewer: Viewer::new("jonas"),
                        session_ctx: ctx,
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };

        assert_eq!(
            wait_for_watch_ready(&store, &reader, &pr.key, 2).await,
            "sess-author"
        );

        advance_and_settle(Duration::from_secs(30)).await;
        let beat_30 =
            wait_for_session_heartbeat_at_least(&store, "sess-author", t0.as_second() + 30).await;
        assert!(beat_30.as_second() >= t0.as_second() + 30);

        pr.total_threads = 1;
        pr.updated_at = ts(t0.as_second() + 55);
        pr.timeline
            .push(comment_event("ev-c1", pr.updated_at, "Mina"));
        reader.set_detail(pr.clone());
        advance_and_settle(Duration::from_secs(30)).await; // t=60s -> 60s settle deadline t=120s
        assert!(!watch_handle.is_finished());

        advance_and_settle(Duration::from_secs(30)).await; // t=90s
        pr.total_threads = 2;
        pr.updated_at = ts(t0.as_second() + 90);
        pr.timeline
            .push(comment_event("ev-c2", pr.updated_at, "Mina"));
        reader.set_detail(pr.clone());

        advance_and_settle(Duration::from_secs(30)).await; // t=120s -> reset to t=180s
        assert!(!watch_handle.is_finished());
        advance_and_settle(Duration::from_secs(50)).await; // t=170s
        assert!(!watch_handle.is_finished());

        advance_and_settle(Duration::from_secs(10)).await; // t=180s -> settled
        let outcome = watch_handle.await.expect("join").expect("watch ok");
        let WatchOutcome::News { news, .. } = outcome else {
            assert!(matches!(outcome, WatchOutcome::News { .. }));
            return;
        };
        assert!(news.contains(&PrNews::NewComments { count: 2 }));
        assert!(!store.load_sessions().await.expect("sessions")[0].watching);
        assert_eq!(
            store
                .load_seen(pr.key, Role::Author)
                .await
                .expect("seen")
                .expect("saved")
                .total_threads,
            2
        );
    }

    #[tokio::test(start_paused = true)]
    async fn watch_reviewer_60s_settling_resets_on_second_push() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let (sha1, sha2, sha3) = (sha('1'), sha('2'), sha('3'));
        let mut pr = make_pr("acme/api#118", "Mina", &sha1, t0);
        pr.reviews.clear();
        reader.set_detail(pr.clone());

        mark_initial_state(
            reader.as_ref(),
            &store,
            clock.as_ref(),
            pr.key.clone(),
            Role::Reviewer,
            SessionContext::default(),
        )
        .await;

        let cancel = CancellationToken::new();
        let watch_handle = {
            let (reader, store, clock, cancel, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                cancel.clone(),
                pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    WatchRequest {
                        pr_key,
                        role: Role::Reviewer,
                        watch_checks: false,
                        max_hours: Some(2),
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };

        let _ = wait_for_watch_ready(&store, &reader, &pr.key, 2).await;

        // Push 1 at t=50s -> 60s poll starts 60s settling window (deadline t=120s).
        pr.head_sha.clone_from(&sha2);
        pr.updated_at = ts(t0.as_second() + 50);
        pr.timeline.push(PrEvent {
            id: "ev-p1".to_owned(),
            at: ts(t0.as_second() + 50),
            kind: PrEventKind::CommitPushed {
                sha: sha2,
                author: "Mina".to_owned(),
            },
        });
        reader.set_detail(pr.clone());
        advance_and_settle(Duration::from_secs(60)).await; // t=60s
        assert!(!watch_handle.is_finished());

        // Push 2 lands -> 120s poll resets settling window to 120 + 60 = 180s.
        pr.head_sha.clone_from(&sha3);
        pr.updated_at = ts(t0.as_second() + 90);
        pr.timeline.push(PrEvent {
            id: "ev-p2".to_owned(),
            at: ts(t0.as_second() + 90),
            kind: PrEventKind::CommitPushed {
                sha: sha3,
                author: "Mina".to_owned(),
            },
        });
        reader.set_detail(pr);
        advance_and_settle(Duration::from_secs(60)).await; // t=120s
        assert!(!watch_handle.is_finished());
        advance_and_settle(Duration::from_secs(50)).await; // t=170s
        assert!(!watch_handle.is_finished());

        advance_and_settle(Duration::from_secs(10)).await; // t=180s
        let outcome = watch_handle.await.expect("join").expect("watch ok");
        let WatchOutcome::News { news, .. } = outcome else {
            assert!(matches!(outcome, WatchOutcome::News { .. }));
            return;
        };
        assert_eq!(
            news.iter()
                .filter(|n| matches!(n, PrNews::NewCommits { .. }))
                .count(),
            2
        );
    }

    #[tokio::test(start_paused = true)]
    #[allow(clippy::too_many_lines)]
    async fn watch_wakes_immediately_on_formal_review_decisions_and_settles_comment_only() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));

        // 1. Approved, ChangesRequested, and Dismissed all wake immediately on first poll.
        for (idx, (event_kind, expected_verdict)) in [
            (
                PrEventKind::ReviewSubmitted {
                    author: "Mina".to_owned(),
                    verdict: ReviewVerdict::Approved,
                    is_bot: false,
                    points_raised: 0,
                },
                ReviewVerdict::Approved,
            ),
            (
                PrEventKind::ReviewSubmitted {
                    author: "Mina".to_owned(),
                    verdict: ReviewVerdict::ChangesRequested,
                    is_bot: false,
                    points_raised: 2,
                },
                ReviewVerdict::ChangesRequested,
            ),
            (
                PrEventKind::ReviewDismissed {
                    reviewer: Some("Mina".to_owned()),
                    dismissed_by: Some("Aiko".to_owned()),
                    previous_verdict: Some(ReviewVerdict::Approved),
                },
                ReviewVerdict::Dismissed,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let slug = format!("acme/web-app#{}", 200 + idx);
            let mut pr = make_pr(&slug, "jonas", &sha('a'), clock.now());
            pr.reviews.clear();
            reader.set_detail(pr.clone());

            mark_initial_state(
                reader.as_ref(),
                &store,
                clock.as_ref(),
                pr.key.clone(),
                Role::Author,
                SessionContext::default(),
            )
            .await;

            let calls_before = reader.recorded_detail_batches().len();
            let cancel = CancellationToken::new();
            let handle = {
                let (reader, store, clock, pr_key) = (
                    Arc::clone(&reader),
                    store.clone(),
                    Arc::clone(&clock),
                    pr.key.clone(),
                );
                tokio::spawn(async move {
                    run_watch(
                        reader.as_ref(),
                        &store,
                        clock.as_ref(),
                        &cancel,
                        WatchRequest {
                            pr_key,
                            role: Role::Author,
                            watch_checks: false,
                            max_hours: Some(1),
                            viewer: Viewer::new("jonas"),
                            session_ctx: SessionContext::default(),
                            timings: WatchTimings::default(),
                        },
                    )
                    .await
                })
            };
            let _ = wait_for_watch_ready(&store, &reader, &pr.key, calls_before + 1).await;

            let ev_at = ts(clock.now().as_second() + 20);
            pr.updated_at = ev_at;
            pr.timeline.push(PrEvent {
                id: format!("ev-decision-{idx}"),
                at: ev_at,
                kind: event_kind,
            });
            reader.set_detail(pr.clone());

            // Next 60s poll wakes immediately with zero additional 60s settling delay.
            advance_and_settle(Duration::from_secs(60)).await;
            let out = await_without_advancing_time(
                handle,
                &format!("{expected_verdict:?} must wake immediately without burst settling"),
            )
            .await
            .expect("watch ok");
            let WatchOutcome::News { news, .. } = out else {
                assert!(matches!(out, WatchOutcome::News { .. }));
                return;
            };
            assert!(news.iter().any(|item| matches!(
                item,
                PrNews::ReviewSubmitted { verdict, .. } if *verdict == expected_verdict
            )));
        }

        // 2. Comment-only review still waits for the settling window.
        let mut comment_pr = make_pr("acme/web-app#210", "jonas", &sha('b'), clock.now());
        comment_pr.reviews.clear();
        reader.set_detail(comment_pr.clone());
        mark_initial_state(
            reader.as_ref(),
            &store,
            clock.as_ref(),
            comment_pr.key.clone(),
            Role::Author,
            SessionContext::default(),
        )
        .await;

        let calls_before = reader.recorded_detail_batches().len();
        let cancel_comment = CancellationToken::new();
        let comment_handle = {
            let (reader, store, clock, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                comment_pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel_comment,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: false,
                        max_hours: Some(1),
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };
        let _ = wait_for_watch_ready(&store, &reader, &comment_pr.key, calls_before + 1).await;

        let ev_at = ts(clock.now().as_second() + 10);
        comment_pr.updated_at = ev_at;
        comment_pr.timeline.push(PrEvent {
            id: "ev-comment-only-review".to_owned(),
            at: ev_at,
            kind: PrEventKind::ReviewSubmitted {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::Commented,
                is_bot: false,
                points_raised: 1,
            },
        });
        reader.set_detail(comment_pr.clone());

        advance_and_settle(Duration::from_secs(60)).await; // poll sees Commented -> enters 60s settle
        wait_for_detail_calls_without_advancing(&reader, calls_before + 2).await;
        assert!(!comment_handle.is_finished());
        advance_and_settle(Duration::from_secs(50)).await;
        assert!(!comment_handle.is_finished());
        advance_and_settle(Duration::from_secs(10)).await; // 60s quiet -> wakes
        let comment_out = await_without_advancing_time(
            comment_handle,
            "comment-only review must wake after 60s settle window",
        )
        .await
        .expect("comment ok");
        assert!(matches!(comment_out, WatchOutcome::News { .. }));

        // 3. Formal review decision arriving mid-burst cancels remaining settling immediately.
        let mut mid_pr = make_pr("acme/web-app#211", "jonas", &sha('c'), clock.now());
        mid_pr.reviews.clear();
        reader.set_detail(mid_pr.clone());
        mark_initial_state(
            reader.as_ref(),
            &store,
            clock.as_ref(),
            mid_pr.key.clone(),
            Role::Author,
            SessionContext::default(),
        )
        .await;

        let calls_before = reader.recorded_detail_batches().len();
        let cancel_mid = CancellationToken::new();
        let mid_handle = {
            let (reader, store, clock, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                mid_pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel_mid,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: false,
                        max_hours: Some(1),
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings {
                            poll_interval: Duration::from_secs(30),
                            settle_window: Duration::from_secs(60),
                            max_settle_window: Duration::from_secs(180),
                        },
                    },
                )
                .await
            })
        };
        let _ = wait_for_watch_ready(&store, &reader, &mid_pr.key, calls_before + 1).await;

        // Comment starts a 60s settle window at t=30s (would normally wait until t=90s).
        let comment_at = ts(clock.now().as_second() + 10);
        mid_pr.total_threads = 1;
        mid_pr.updated_at = comment_at;
        mid_pr
            .timeline
            .push(comment_event("ev-mid-c1", comment_at, "Mina"));
        reader.set_detail(mid_pr.clone());
        advance_and_settle(Duration::from_secs(30)).await;
        wait_for_detail_calls_without_advancing(&reader, calls_before + 2).await;
        assert!(!mid_handle.is_finished());

        // Formal ChangesRequested arrives before t=60s -> wakes immediately at t=60s (30s early).
        let review_at = ts(clock.now().as_second() + 15);
        mid_pr.updated_at = review_at;
        mid_pr.timeline.push(PrEvent {
            id: "ev-mid-cr".to_owned(),
            at: review_at,
            kind: PrEventKind::ReviewSubmitted {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::ChangesRequested,
                is_bot: false,
                points_raised: 1,
            },
        });
        reader.set_detail(mid_pr);
        advance_and_settle(Duration::from_secs(30)).await;
        let mid_out = await_without_advancing_time(
            mid_handle,
            "mid-burst ChangesRequested must wake immediately without remaining settle delay",
        )
        .await
        .expect("mid-burst ok");
        let WatchOutcome::News { news, .. } = mid_out else {
            assert!(matches!(mid_out, WatchOutcome::News { .. }));
            return;
        };
        assert!(news.contains(&PrNews::NewComments { count: 1 }));
        assert!(news.iter().any(|item| matches!(
            item,
            PrNews::ReviewSubmitted {
                verdict: ReviewVerdict::ChangesRequested,
                ..
            }
        )));
    }

    #[tokio::test(start_paused = true)]
    #[allow(clippy::too_many_lines)]
    async fn watch_caps_continuous_burst_at_max_settle_and_supports_zero_settle() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let mut pr = make_pr("acme/web-app#220", "jonas", &sha('d'), t0);
        pr.reviews.clear();
        pr.total_threads = 0;
        pr.resolved_threads = 0;
        reader.set_detail(pr.clone());

        mark_initial_state(
            reader.as_ref(),
            &store,
            clock.as_ref(),
            pr.key.clone(),
            Role::Author,
            SessionContext::default(),
        )
        .await;

        let cancel = CancellationToken::new();
        let cap_handle = {
            let (reader, store, clock, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: false,
                        max_hours: Some(1),
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings {
                            poll_interval: Duration::from_secs(30),
                            settle_window: Duration::from_secs(60),
                            max_settle_window: Duration::from_secs(120),
                        },
                    },
                )
                .await
            })
        };
        let _ = wait_for_watch_ready(&store, &reader, &pr.key, 2).await;

        // Comment 1 detected at t=30s -> max_deadline=150s, deadline=90s.
        let mut expected_calls = reader.recorded_detail_batches().len();
        for idx in 1..=4u32 {
            let ev_at = ts(clock.now().as_second() + 10);
            pr.total_threads = idx;
            pr.updated_at = ev_at;
            pr.timeline
                .push(comment_event(&format!("ev-cap-{idx}"), ev_at, "Mina"));
            reader.set_detail(pr.clone());
            expected_calls += 1;
            advance_and_settle(Duration::from_secs(30)).await;
            wait_for_detail_calls_without_advancing(&reader, expected_calls).await;
            assert!(
                !cap_handle.is_finished(),
                "must stay settling until 120s cap (after comment {idx})"
            );
        }

        // Even if comment 5 lands right before the 120s cap (t=150s), SettleVerify MUST terminate
        // cleanly at max_deadline without resetting past the cap.
        let fifth_at = ts(clock.now().as_second() + 10);
        pr.total_threads = 5;
        pr.updated_at = fifth_at;
        pr.timeline
            .push(comment_event("ev-cap-5", fifth_at, "Mina"));
        reader.set_detail(pr.clone());

        advance_and_settle(Duration::from_secs(30)).await; // t=150s == 30s + 120s max cap
        let cap_out = await_without_advancing_time(
            cap_handle,
            "continuous comment burst must terminate at max_settle cap",
        )
        .await
        .expect("cap ok");
        let WatchOutcome::News { news, .. } = cap_out else {
            assert!(matches!(cap_out, WatchOutcome::News { .. }));
            return;
        };
        assert!(news.contains(&PrNews::NewComments { count: 5 }));

        // Zero settling window wakes immediately on a single comment without settling delay.
        let mut zero_pr = make_pr("acme/web-app#221", "jonas", &sha('e'), clock.now());
        zero_pr.reviews.clear();
        zero_pr.total_threads = 0;
        zero_pr.resolved_threads = 0;
        reader.set_detail(zero_pr.clone());
        mark_initial_state(
            reader.as_ref(),
            &store,
            clock.as_ref(),
            zero_pr.key.clone(),
            Role::Author,
            SessionContext::default(),
        )
        .await;

        let calls_before = reader.recorded_detail_batches().len();
        let cancel_zero = CancellationToken::new();
        let zero_handle = {
            let (reader, store, clock, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                zero_pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel_zero,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: false,
                        max_hours: Some(1),
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings {
                            poll_interval: Duration::from_secs(30),
                            settle_window: Duration::ZERO,
                            max_settle_window: Duration::from_secs(180),
                        },
                    },
                )
                .await
            })
        };
        let _ = wait_for_watch_ready(&store, &reader, &zero_pr.key, calls_before + 1).await;

        let zero_comment_at = ts(clock.now().as_second() + 5);
        zero_pr.total_threads = 1;
        zero_pr.updated_at = zero_comment_at;
        zero_pr
            .timeline
            .push(comment_event("ev-zero-1", zero_comment_at, "Mina"));
        reader.set_detail(zero_pr);
        advance_and_settle(Duration::from_secs(30)).await;
        let zero_out = await_without_advancing_time(
            zero_handle,
            "zero settle window must wake immediately on first comment",
        )
        .await
        .expect("zero settle ok");
        let WatchOutcome::News { news, .. } = zero_out else {
            assert!(matches!(zero_out, WatchOutcome::News { .. }));
            return;
        };
        assert!(news.contains(&PrNews::NewComments { count: 1 }));
    }

    #[tokio::test(start_paused = true)]
    #[allow(clippy::too_many_lines)]
    async fn watch_piggybacks_fresher_sqlite_snapshot_within_2s_at_zero_github_cost() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let mut pr = make_pr("acme/web-app#230", "jonas", &sha('f'), t0);
        pr.reviews.clear();
        pr.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Pending)]);
        reader.set_detail(pr.clone());

        mark_initial_state(
            reader.as_ref(),
            &store,
            clock.as_ref(),
            pr.key.clone(),
            Role::Author,
            SessionContext::default(),
        )
        .await;

        // 1. Overview-only snapshot is ignored; fresher detailed Approved snapshot wakes in <=2s
        //    with zero extra GitHub detail calls.
        let cancel1 = CancellationToken::new();
        let calls_before_1 = reader.recorded_detail_batches().len();
        let h1 = {
            let (reader, store, clock, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel1,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: false,
                        max_hours: Some(1),
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };
        let _ = wait_for_watch_ready(&store, &reader, &pr.key, calls_before_1 + 1).await;
        let calls_after_init_1 = reader.recorded_detail_batches().len();

        // Overview-only snapshot (detail_loaded = false, detail_refreshed_at = None) must NOT wake.
        advance_and_settle(Duration::from_secs(6)).await;
        let mut overview_only = pr.clone();
        overview_only.detail_loaded = false;
        overview_only.state = PrLifecycleState::Merged;
        store
            .upsert_snapshot(StoredSnapshot {
                pr: overview_only,
                overview_fingerprint: "fp-overview".to_owned(),
                updated_at: clock.now(),
                detail_refreshed_at: None,
            })
            .await
            .expect("upsert overview");
        advance_and_settle(Duration::from_secs(4)).await;
        assert!(!h1.is_finished());

        // Fresher detailed snapshot written by dashboard wakes watch within 2s at 0 GitHub cost.
        let approved_at = clock.now();
        let mut approved_pr = pr.clone();
        approved_pr.updated_at = approved_at;
        approved_pr.timeline.push(PrEvent {
            id: "ev-sqlite-approve".to_owned(),
            at: approved_at,
            kind: PrEventKind::ReviewSubmitted {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::Approved,
                is_bot: false,
                points_raised: 0,
            },
        });
        store
            .upsert_snapshot(StoredSnapshot {
                pr: approved_pr,
                overview_fingerprint: "fp-approved".to_owned(),
                updated_at: approved_at,
                detail_refreshed_at: Some(approved_at),
            })
            .await
            .expect("upsert detailed approval");

        advance_and_settle(Duration::from_secs(2)).await;
        let out1 = await_without_advancing_time(
            h1,
            "fresher detailed Approved SQLite snapshot must wake within 2s",
        )
        .await
        .expect("sqlite wake ok");
        assert_eq!(reader.recorded_detail_batches().len(), calls_after_init_1);
        let WatchOutcome::News { news, .. } = out1 else {
            assert!(matches!(out1, WatchOutcome::News { .. }));
            return;
        };
        assert!(news.iter().any(|item| matches!(
            item,
            PrNews::ReviewSubmitted {
                verdict: ReviewVerdict::Approved,
                ..
            }
        )));

        // 2. Fresher detailed SQLite snapshot also wakes `--checks` within 2s with 0 GitHub calls.
        let mut checks_pr = make_pr("acme/web-app#231", "jonas", &sha('1'), clock.now());
        checks_pr.reviews.clear();
        checks_pr.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Pending)]);
        reader.set_detail(checks_pr.clone());
        mark_initial_state(
            reader.as_ref(),
            &store,
            clock.as_ref(),
            checks_pr.key.clone(),
            Role::Author,
            SessionContext::default(),
        )
        .await;

        let cancel2 = CancellationToken::new();
        let calls_before_2 = reader.recorded_detail_batches().len();
        let h2 = {
            let (reader, store, clock, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                checks_pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel2,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: true,
                        max_hours: Some(1),
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };
        let _ = wait_for_watch_ready(&store, &reader, &checks_pr.key, calls_before_2 + 1).await;
        let calls_after_init_2 = reader.recorded_detail_batches().len();

        advance_and_settle(Duration::from_secs(10)).await;
        let pass_at = clock.now();
        checks_pr.updated_at = pass_at;
        checks_pr.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Passing)]);
        store
            .upsert_snapshot(StoredSnapshot {
                pr: checks_pr,
                overview_fingerprint: "fp-ci-pass".to_owned(),
                updated_at: pass_at,
                detail_refreshed_at: Some(pass_at),
            })
            .await
            .expect("upsert passing checks");

        advance_and_settle(Duration::from_secs(2)).await;
        let out2 = await_without_advancing_time(
            h2,
            "fresher detailed passing-checks SQLite snapshot must wake within 2s",
        )
        .await
        .expect("checks sqlite wake ok");
        assert_eq!(reader.recorded_detail_batches().len(), calls_after_init_2);
        assert!(matches!(
            out2,
            WatchOutcome::News {
                checks: Some(WatchCheckOutcome::Passed),
                ..
            }
        ));

        // 3. Fresher detailed SQLite comment starts settling, defers next GitHub poll, and a
        //    subsequent SQLite ChangesRequested wakes mid-burst at 0 GitHub cost.
        let mut burst_pr = make_pr("acme/web-app#232", "jonas", &sha('2'), clock.now());
        burst_pr.reviews.clear();
        burst_pr.total_threads = 0;
        burst_pr.resolved_threads = 0;
        reader.set_detail(burst_pr.clone());
        mark_initial_state(
            reader.as_ref(),
            &store,
            clock.as_ref(),
            burst_pr.key.clone(),
            Role::Author,
            SessionContext::default(),
        )
        .await;

        let cancel3 = CancellationToken::new();
        let calls_before_3 = reader.recorded_detail_batches().len();
        let h3 = {
            let (reader, store, clock, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                burst_pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel3,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: false,
                        max_hours: Some(1),
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };
        let _ = wait_for_watch_ready(&store, &reader, &burst_pr.key, calls_before_3 + 1).await;
        let calls_after_init_3 = reader.recorded_detail_batches().len();

        advance_and_settle(Duration::from_secs(20)).await;
        let comment_at = clock.now();
        burst_pr.total_threads = 1;
        burst_pr.updated_at = comment_at;
        burst_pr
            .timeline
            .push(comment_event("ev-sq-c1", comment_at, "Mina"));
        store
            .upsert_snapshot(StoredSnapshot {
                pr: burst_pr.clone(),
                overview_fingerprint: "fp-sq-c1".to_owned(),
                updated_at: comment_at,
                detail_refreshed_at: Some(comment_at),
            })
            .await
            .expect("upsert comment");

        // Step 2s first and give the SQLite actor thread time to process the snapshot so
        // `next_github` is deterministically advanced before crossing t=60s.
        advance_and_settle(Duration::from_secs(2)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(1));
        }

        // Advance past the original 60s poll point (to t=64s): snapshot freshness pushed
        // next_github out to ~80s, so zero extra GitHub calls ran yet.
        advance_and_settle(Duration::from_secs(42)).await;
        assert!(!h3.is_finished());
        assert_eq!(reader.recorded_detail_batches().len(), calls_after_init_3);

        // ChangesRequested arrives via dashboard SQLite snapshot -> wakes within 2s at 0 GitHub cost.
        let review_at = clock.now();
        burst_pr.updated_at = review_at;
        burst_pr.timeline.push(PrEvent {
            id: "ev-sq-cr".to_owned(),
            at: review_at,
            kind: PrEventKind::ReviewSubmitted {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::ChangesRequested,
                is_bot: false,
                points_raised: 1,
            },
        });
        store
            .upsert_snapshot(StoredSnapshot {
                pr: burst_pr,
                overview_fingerprint: "fp-sq-cr".to_owned(),
                updated_at: review_at,
                detail_refreshed_at: Some(review_at),
            })
            .await
            .expect("upsert changes requested");

        advance_and_settle(Duration::from_secs(2)).await;
        let out3 = await_without_advancing_time(
            h3,
            "mid-burst ChangesRequested SQLite snapshot must wake within 2s",
        )
        .await
        .expect("mid-burst sqlite wake ok");
        assert_eq!(reader.recorded_detail_batches().len(), calls_after_init_3);
        let WatchOutcome::News { news, .. } = out3 else {
            assert!(matches!(out3, WatchOutcome::News { .. }));
            return;
        };
        assert!(news.contains(&PrNews::NewComments { count: 1 }));
        assert!(news.iter().any(|item| matches!(
            item,
            PrNews::ReviewSubmitted {
                verdict: ReviewVerdict::ChangesRequested,
                ..
            }
        )));
    }

    #[tokio::test(start_paused = true)]
    async fn watch_wakes_within_2s_on_sqlite_answer_without_waiting_for_poll() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let mut pr = make_pr("acme/api#121", "jonas", &sha('a'), t0);
        pr.reviews.clear();
        reader.set_detail(pr.clone());

        let ctx = SessionContext {
            provider: Some(AgentProvider::Antigravity),
            session_id: Some("sess-agy".to_owned()),
            ..SessionContext::default()
        };
        mark_initial_state(
            reader.as_ref(),
            &store,
            clock.as_ref(),
            pr.key.clone(),
            Role::Author,
            ctx.clone(),
        )
        .await;

        let q_in = parse_question_input(
            "Prompt: Include archives?\nOptions:\n- [recommended] leave-out: Leave them out -- Keeps integrations working.\n- include: Include them -- Matches Mina.\n",
        )
        .expect("parse markdown question");
        let question = run_ask(
            &store,
            clock.as_ref(),
            AskRequest {
                pr_key: pr.key.clone(),
                role: Role::Author,
                input: q_in,
                session_ctx: ctx.clone(),
            },
        )
        .await
        .expect("register question");

        let cancel = CancellationToken::new();
        let watch_handle = {
            let (reader, store, clock, cancel, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                cancel.clone(),
                pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: false,
                        max_hours: Some(1),
                        viewer: Viewer::new("jonas"),
                        session_ctx: ctx,
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };

        let _ = wait_for_watch_ready(&store, &reader, &pr.key, 2).await;
        let calls_before = reader.recorded_detail_batches().len();

        let ans = store
            .answer_question(
                QuestionAnswerRequest {
                    question_id: question.id.clone(),
                    revision: question.revision,
                    session_id: question.session_id,
                    answer: QuestionAnswer::Option {
                        option_id: "leave-out".to_owned(),
                    },
                },
                ts(t0.as_second() + 1),
            )
            .await
            .expect("answer question");
        assert!(matches!(ans, QuestionAnswerOutcome::Accepted(_)));

        advance_and_settle(Duration::from_secs(2)).await;
        let outcome = watch_handle.await.expect("join").expect("wakes on answer");
        let WatchOutcome::UserAnswer { question: answered } = &outcome else {
            assert!(matches!(outcome, WatchOutcome::UserAnswer { .. }));
            return;
        };
        assert_eq!(answered.id, question.id);
        assert_eq!(reader.recorded_detail_batches().len(), calls_before);
        assert!(format_watch_outcome(&outcome).contains("Leave them out (leave-out)"));
        assert!(!store.load_sessions().await.expect("sessions")[0].watching);
    }

    #[tokio::test(start_paused = true)]
    async fn watch_checks_wakes_immediately_and_merged_pr_skips_settling() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let mut pr = make_pr("acme/web-app#99", "jonas", &sha('c'), t0);
        pr.reviews.clear();
        pr.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Pending)]);
        reader.set_detail(pr.clone());

        let cancel = CancellationToken::new();
        let handle = {
            let (reader, store, clock, cancel, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                cancel.clone(),
                pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: true,
                        max_hours: Some(1),
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };

        let _ = wait_for_watch_ready(&store, &reader, &pr.key, 1).await;
        pr.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Passing)]);
        reader.set_detail(pr.clone());
        advance_and_settle(Duration::from_secs(60)).await;
        let res = handle.await.expect("join").expect("checks passed");
        assert!(matches!(
            res,
            WatchOutcome::News {
                checks: Some(WatchCheckOutcome::Passed),
                ..
            }
        ));

        // Merged PR wakes reviewer immediately without settling delay.
        let cancel2 = CancellationToken::new();
        let calls_before = reader.recorded_detail_batches().len();
        let merge_handle = {
            let (reader, store, clock, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel2,
                    WatchRequest {
                        pr_key,
                        role: Role::Reviewer,
                        watch_checks: false,
                        max_hours: Some(1),
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };
        let _ = wait_for_watch_ready(&store, &reader, &pr.key, calls_before + 1).await;
        pr.state = PrLifecycleState::Merged;
        pr.merged_at = Some(clock.now());
        reader.set_detail(pr);
        advance_and_settle(Duration::from_secs(60)).await;
        let merged_out = merge_handle.await.expect("join").expect("merged ok");
        let WatchOutcome::News { news, .. } = merged_out else {
            assert!(matches!(merged_out, WatchOutcome::News { .. }));
            return;
        };
        assert!(news.iter().any(|n| matches!(n, PrNews::Merged { .. })));
    }

    #[tokio::test(start_paused = true)]
    async fn watch_honors_event_stream_safety_poll_max_hours_and_sigint_130() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let mut pr = make_pr("acme/web-app#99", "jonas", &sha('c'), t0);
        pr.reviews.clear();
        reader.set_detail(pr.clone());
        reader.set_event_stream_support(EventStreamSupport::Available {
            extension: "gh event listen".to_owned(),
        });

        let timeout_cancel = CancellationToken::new();
        let timeout_handle = {
            let (reader, store, clock, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &timeout_cancel,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: false,
                        max_hours: Some(1),
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };
        let _ = wait_for_watch_ready(&store, &reader, &pr.key, 1).await;
        advance_and_settle(Duration::from_secs(3_600)).await;
        let timed = timeout_handle.await.expect("join").expect("timeout ok");
        assert!(matches!(timed, WatchOutcome::TimedOut { max_hours: 1, .. }));

        // SIGINT cancellation clears watching flag and returns exit code 130.
        let sig_cancel = CancellationToken::new();
        let calls_before = reader.recorded_detail_batches().len();
        let sig_handle = {
            let (reader, store, clock, cancel, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                sig_cancel.clone(),
                pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: false,
                        max_hours: None,
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };
        let _ = wait_for_watch_ready(&store, &reader, &pr.key, calls_before + 1).await;
        sig_cancel.cancel();
        let err = sig_handle.await.expect("join").expect_err("interrupted");
        assert_eq!(err.exit_code(), 130);
        assert!(!store.load_sessions().await.expect("sessions")[0].watching);

        // --max-hours 0 rejected with exit code 2.
        let bad = run_watch(
            reader.as_ref(),
            &store,
            clock.as_ref(),
            &CancellationToken::new(),
            WatchRequest {
                pr_key: pr.key,
                role: Role::Author,
                watch_checks: false,
                max_hours: Some(0),
                viewer: Viewer::new("jonas"),
                session_ctx: SessionContext::default(),
                timings: WatchTimings::default(),
            },
        )
        .await
        .expect_err("max_hours 0");
        assert_eq!(bad.exit_code(), 2);
    }

    fn sample_merged_history_pr(fri_16: Timestamp, mon_10: Timestamp, head: &str) -> PullRequest {
        let mut pr = make_pr("acme/web-app#95", "jonas", head, mon_10);
        pr.state = PrLifecycleState::Merged;
        pr.created_at = fri_16;
        pr.ready_at = Some(fri_16);
        pr.merged_at = Some(mon_10);
        pr.timeline = vec![
            PrEvent {
                id: "ev-1".to_owned(),
                at: fri_16,
                kind: PrEventKind::ReviewSubmitted {
                    author: "Mina".to_owned(),
                    verdict: ReviewVerdict::ChangesRequested,
                    is_bot: false,
                    points_raised: 2,
                },
            },
            PrEvent {
                id: "ev-2".to_owned(),
                at: "2026-12-18T16:30:00Z".parse().expect("ts"),
                kind: PrEventKind::CommitPushed {
                    sha: sha('1'),
                    author: "jonas".to_owned(),
                },
            },
            PrEvent {
                id: "ev-3".to_owned(),
                at: "2026-12-18T16:40:00Z".parse().expect("ts"),
                kind: PrEventKind::ReviewSubmitted {
                    author: "Mina".to_owned(),
                    verdict: ReviewVerdict::Approved,
                    is_bot: false,
                    points_raised: 0,
                },
            },
            PrEvent {
                id: "ev-4".to_owned(),
                at: "2026-12-21T09:15:00Z".parse().expect("ts"),
                kind: PrEventKind::CommitPushed {
                    sha: head.to_owned(),
                    author: "jonas".to_owned(),
                },
            },
            PrEvent {
                id: "ev-4b".to_owned(),
                at: "2026-12-21T09:16:00Z".parse().expect("ts"),
                kind: PrEventKind::ReviewDismissed {
                    reviewer: Some("Mina".to_owned()),
                    dismissed_by: Some("jonas".to_owned()),
                    previous_verdict: Some(ReviewVerdict::Approved),
                },
            },
            PrEvent {
                id: "ev-5".to_owned(),
                at: "2026-12-21T09:30:00Z".parse().expect("ts"),
                kind: PrEventKind::ReviewSubmitted {
                    author: "Mina".to_owned(),
                    verdict: ReviewVerdict::Approved,
                    is_bot: false,
                    points_raised: 0,
                },
            },
            PrEvent {
                id: "ev-6".to_owned(),
                at: mon_10,
                kind: PrEventKind::Merged {
                    by: Some("jonas".to_owned()),
                },
            },
        ];
        pr
    }

    #[tokio::test]
    async fn history_computes_observed_rounds_resets_working_time_and_offline_fallback() {
        let (_dir, store) = open_temp_store().await;
        let fri_16 = "2026-12-18T16:00:00Z".parse::<Timestamp>().expect("ts");
        let mon_10 = "2026-12-21T10:00:00Z".parse::<Timestamp>().expect("ts");
        let clock = TokioSyncedClock::new(mon_10);
        let reader = FixtureReader::new(Viewer::new("jonas"));
        let pr = sample_merged_history_pr(fri_16, mon_10, &sha('e'));
        reader.set_detail(pr.clone());

        let report = run_history(
            &reader,
            &store,
            &clock,
            HistoryRequest {
                pr_key: pr.key.clone(),
                role: Some(Role::Author),
                calendar: WorkingCalendar::default_in(TimeZone::UTC),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("run history");

        assert_eq!(report.summary.rounds, 1);
        assert_eq!(report.summary.approvals, 2);
        assert_eq!(report.summary.approval_resets, 1);
        assert_eq!(report.summary.elapsed_working_secs, Some(2 * 3_600));
        let text = format_history_report(&report);
        assert!(text.contains("2026-12-18"));
        assert!(text.contains("2026-12-21"));
        assert!(text.contains("09:30  Approved by Mina"));
        assert!(text.contains("Elapsed working time: 2 hours"));

        reader.set_offline_error(true);
        let cached = run_history(
            &reader,
            &store,
            &clock,
            HistoryRequest {
                pr_key: pr.key,
                role: None,
                calendar: WorkingCalendar::default_in(TimeZone::UTC),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("offline fallback");
        assert!(cached.from_cache);
        assert_eq!(cached.summary.approvals, 2);
    }

    #[tokio::test]
    async fn ask_validates_option_bounds_bumps_revisions_and_settles_strictly() {
        let (_dir, store) = open_temp_store().await;
        let now = ts(1_766_320_000);
        let clock = TokioSyncedClock::new(now);
        let pr_key = PrKey::parse("acme/api#121").expect("key");

        for bad in [
            "prompt = \"   \"\n[[option]]\nlabel = \"A\"\n[[option]]\nlabel = \"B\"\n",
            "prompt = \"Pick\"\n[[option]]\nlabel = \"Only one\"\n",
            "prompt = \"Pick\"\n[[option]]\nlabel = \"1\"\n[[option]]\nlabel = \"2\"\n[[option]]\nlabel = \"3\"\n[[option]]\nlabel = \"4\"\n[[option]]\nlabel = \"5\"\n",
        ] {
            assert_eq!(
                parse_question_input(bad).expect_err("invalid").exit_code(),
                2
            );
        }

        let ctx = SessionContext {
            provider: Some(AgentProvider::Grok),
            session_id: Some("sess-grok".to_owned()),
            ..SessionContext::default()
        };
        let q1 = run_ask(
            &store,
            &clock,
            AskRequest {
                pr_key: pr_key.clone(),
                role: Role::Lander,
                input: parse_question_input(
                    "prompt = \"First?\"\n[[option]]\nid = \"a\"\nlabel = \"A\"\n[[option]]\nid = \"b\"\nlabel = \"B\"\n",
                )
                .expect("q1"),
                session_ctx: ctx.clone(),
            },
        )
        .await
        .expect("ask q1");
        assert_eq!(q1.revision, 1);

        let q2 = run_ask(
            &store,
            &clock,
            AskRequest {
                pr_key: pr_key.clone(),
                role: Role::Lander,
                input: parse_question_input(
                    "prompt = \"Second?\"\ncontext = \"Line 1\\nLine 2\"\n[[option]]\nid = \"a\"\nlabel = \"A\"\n[[option]]\nid = \"b\"\nlabel = \"B\"\n",
                )
                .expect("q2"),
                session_ctx: ctx.clone(),
            },
        )
        .await
        .expect("ask q2");
        assert_eq!(q2.revision, 2);
        assert_eq!(q2.context.as_deref(), Some("Line 1\nLine 2"));
        assert!(matches!(
            store
                .answer_question(
                    QuestionAnswerRequest {
                        question_id: q1.id,
                        revision: q1.revision,
                        session_id: q1.session_id,
                        answer: QuestionAnswer::Delegated,
                    },
                    now,
                )
                .await
                .expect("stale q1"),
            QuestionAnswerOutcome::Rejected(_)
        ));

        assert!(
            run_ask_settled(
                &store,
                &clock,
                AskSettledRequest {
                    pr_key: PrKey::parse("acme/web-app#95").expect("other pr"),
                    question_id: q2.id.clone(),
                    role: None,
                    session_ctx: ctx.clone(),
                },
            )
            .await
            .is_err()
        );
        let settled = run_ask_settled(
            &store,
            &clock,
            AskSettledRequest {
                pr_key,
                question_id: q2.id,
                role: None,
                session_ctx: ctx,
            },
        )
        .await
        .expect("settle q2");
        assert_eq!(settled.state, QuestionState::Settled);
    }

    #[test]
    fn hold_plan_parser_keeps_parts_distinct_and_rejects_hostile_preview_mutations() {
        let combined = parse_hold_plan_input(
            "action = \"approve_and_merge\"\nimpact = \"Updates tokens to 4.2.1\"\nreview = \"\"\"\nChecked the release notes.\nLockfile diff is clean.\n\"\"\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\"\nsummary = \"Squash package update into main.\"\n",
            Role::Lander,
        )
        .expect("valid combined hold");
        assert_eq!(combined.action_kind, HoldActionKind::ApproveAndMerge);
        assert_eq!(
            combined.review_lines,
            vec!["Checked the release notes.", "Lockfile diff is clean."]
        );
        assert_eq!(
            combined.merge_plan,
            Some(MergePlan {
                method: MergeMethod::Squash,
                base_branch: "main".to_owned(),
                summary: Some("Squash package update into main.".to_owned()),
            })
        );

        let md = parse_hold_plan_input(
            "Action: approve\nImpact: Approves retry fix\n\nReview:\nRetries are bounded.\nTests pass.\n",
            Role::Reviewer,
        )
        .expect("valid markdown approval hold");
        assert_eq!(md.review_lines, vec!["Retries are bounded.", "Tests pass."]);
        assert!(md.merge_plan.is_none());

        let reviewer_combined = parse_hold_plan_input(
            "action = \"approve_and_merge\"\nimpact = \"Maintainer landing.\"\nreview = \"Looks good.\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\"\nsummary = \"Squash into main.\"\n",
            Role::Reviewer,
        )
        .expect("reviewer may submit approve_and_merge hold for maintainer landing");
        assert_eq!(
            reviewer_combined.action_kind,
            HoldActionKind::ApproveAndMerge
        );

        let reviewer_merge = parse_hold_plan_input(
            "action = \"merge\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\"\nsummary = \"Squash already-approved PR into main.\"\n",
            Role::Reviewer,
        )
        .expect("reviewer may submit merge hold after approving a maintainer-landed PR");
        assert_eq!(reviewer_merge.action_kind, HoldActionKind::Merge);

        for (bad_plan, role) in [
            (
                "action = \"approve\"\nreview = \"LGTM \\u001b[31mhidden\\u001b[0m\"\n",
                Role::Reviewer,
            ),
            (
                "action = \"approve\"\nreview = \"Approve \\u202EPR B\"\n",
                Role::Reviewer,
            ),
            (
                "action = \"merge\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\"\nsummary = \"Merge \\u200Bhidden\"\n",
                Role::Author,
            ),
            (
                "action = \"approve\"\nreview = \"Self approval.\"\n",
                Role::Author,
            ),
        ] {
            assert_eq!(
                parse_hold_plan_input(bad_plan, role)
                    .expect_err("reject unsafe/invalid plan")
                    .exit_code(),
                2
            );
        }
    }

    fn obs(
        refresh_seq: u64,
        started: Timestamp,
        is_cached: bool,
        result: HoldReadResult,
    ) -> HoldReadObservation {
        HoldReadObservation {
            refresh_seq,
            read_started_at: started,
            is_cached,
            result,
        }
    }

    #[tokio::test]
    async fn verify_hold_revision_handles_cache_lag_offline_and_missing_evidence() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let head = sha('f');
        let pr_key = PrKey::parse("acme/web-app#95").expect("key");

        let tracker = HoldVerificationTracker::new();
        let pre_seq = tracker.allocate_refresh_seq(&store).await.expect("pre seq");
        let hold = store
            .upsert_hold_replacing_open(
                make_merge_hold("h-verify", "sess-1", pr_key, &head, t0),
                t0,
            )
            .await
            .expect("insert hold");
        let ready_pr = make_pr("acme/web-app#95", "jonas", &head, t0);

        let pre = verify_hold_revision(
            &store,
            &hold,
            obs(
                pre_seq,
                t0,
                false,
                HoldReadResult::Detail(Some(Box::new(ready_pr.clone()))),
            ),
            Some(&tracker),
            t0,
        )
        .await
        .expect("pre-hold");
        assert_eq!(pre.verification, HoldVerification::CacheLag);

        let cached_seq = tracker.allocate_refresh_seq(&store).await.expect("seq");
        let cached = verify_hold_revision(
            &store,
            &hold,
            obs(
                cached_seq,
                ts(t0.as_second() + 1),
                true,
                HoldReadResult::Detail(Some(Box::new(ready_pr.clone()))),
            ),
            Some(&tracker),
            ts(t0.as_second() + 1),
        )
        .await
        .expect("cached");
        assert_eq!(cached.verification, HoldVerification::CacheLag);

        let off_seq = tracker.allocate_refresh_seq(&store).await.expect("seq");
        let off = verify_hold_revision(
            &store,
            &hold,
            obs(
                off_seq,
                ts(t0.as_second() + 2),
                false,
                HoldReadResult::Offline,
            ),
            Some(&tracker),
            ts(t0.as_second() + 2),
        )
        .await
        .expect("offline");
        assert_eq!(off.verification, HoldVerification::Offline);

        let mut incomplete = ready_pr;
        incomplete.checks = None;
        let miss_seq = tracker.allocate_refresh_seq(&store).await.expect("seq");
        let miss = verify_hold_revision(
            &store,
            &hold,
            obs(
                miss_seq,
                ts(t0.as_second() + 3),
                false,
                HoldReadResult::Detail(Some(Box::new(incomplete))),
            ),
            Some(&tracker),
            ts(t0.as_second() + 3),
        )
        .await
        .expect("missing");
        assert_eq!(miss.verification, HoldVerification::MissingEvidence);
    }

    #[tokio::test]
    async fn verify_hold_revision_discards_out_of_order_results_after_verified() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let head = sha('f');
        let pr_key = PrKey::parse("acme/web-app#95").expect("key");
        let hold = store
            .upsert_hold_replacing_open(make_merge_hold("h-order", "sess-1", pr_key, &head, t0), t0)
            .await
            .expect("insert hold");

        let tracker = HoldVerificationTracker::new();
        let ready_pr = make_pr("acme/web-app#95", "jonas", &head, t0);

        let seq_old = tracker.allocate_refresh_seq(&store).await.expect("old seq");
        let seq_new = tracker.allocate_refresh_seq(&store).await.expect("new seq");
        let ok = verify_hold_revision(
            &store,
            &hold,
            obs(
                seq_new,
                ts(t0.as_second() + 5),
                false,
                HoldReadResult::Detail(Some(Box::new(ready_pr))),
            ),
            Some(&tracker),
            ts(t0.as_second() + 5),
        )
        .await
        .expect("verified");
        assert_eq!(ok.verification, HoldVerification::Verified);
        assert!(ok.persisted);

        let stale_out = verify_hold_revision(
            &store,
            &hold,
            obs(
                seq_old,
                ts(t0.as_second() + 4),
                false,
                HoldReadResult::Offline,
            ),
            Some(&tracker),
            ts(t0.as_second() + 6),
        )
        .await
        .expect("out of order");
        assert!(stale_out.discarded_out_of_order);
        assert_eq!(stale_out.verification, HoldVerification::Verified);
    }

    type PrMutator = fn(&mut PullRequest);

    #[tokio::test]
    async fn verify_hold_revision_marks_superseded_permanently_for_all_invalidations() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let head = sha('8');
        let pr_key = PrKey::parse("acme/web-app#95").expect("key");
        let base_pr = make_pr("acme/web-app#95", "jonas", &head, t0);

        let cases: [(&str, PrMutator, &str); 5] = [
            (
                "h-new-sha",
                |p| p.head_sha = sha('9'),
                "New commit. Nothing sent.",
            ),
            (
                "h-check-fail",
                |p| p.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Failing)]),
                "Checks changed. Nothing sent.",
            ),
            (
                "h-review-change",
                |p| {
                    p.reviews = vec![Review {
                        author: "Mina".to_owned(),
                        verdict: ReviewVerdict::ChangesRequested,
                        submitted_at: ts(1_766_320_010),
                        is_bot: false,
                        commit_sha: Some(sha('8')),
                    }];
                },
                "Reviews changed. Nothing sent.",
            ),
            (
                "h-conflict",
                |p| p.mergeability = Mergeability::Conflicting,
                "Plan changed. Nothing sent.",
            ),
            (
                "h-stacked",
                |p| p.base_branch = "feat/parent".to_owned(),
                "Plan changed. Nothing sent.",
            ),
        ];

        for (id, mutate, expected_sentence) in cases {
            let hold = store
                .upsert_hold_replacing_open(
                    make_merge_hold(id, &format!("sess-{id}"), pr_key.clone(), &head, t0),
                    t0,
                )
                .await
                .expect("insert hold");
            let mut bad_pr = base_pr.clone();
            mutate(&mut bad_pr);

            let seq1 = store.allocate_refresh_seq().await.expect("seq 1");
            let res = verify_hold_revision(
                &store,
                &hold,
                HoldReadObservation {
                    refresh_seq: seq1,
                    read_started_at: ts(t0.as_second() + 1),
                    is_cached: false,
                    result: HoldReadResult::Detail(Some(Box::new(bad_pr))),
                },
                None,
                ts(t0.as_second() + 1),
            )
            .await
            .expect("verify");
            let HoldVerification::Superseded { reason } = res.verification else {
                assert!(
                    res.verification.is_superseded(),
                    "expected superseded for {id}"
                );
                return;
            };
            assert_eq!(reason.sentence(), expected_sentence);

            // Stays permanently Superseded even if a clean read arrives afterward.
            let seq2 = store.allocate_refresh_seq().await.expect("seq 2");
            let later = verify_hold_revision(
                &store,
                &hold,
                HoldReadObservation {
                    refresh_seq: seq2,
                    read_started_at: ts(t0.as_second() + 2),
                    is_cached: false,
                    result: HoldReadResult::Detail(Some(Box::new(base_pr.clone()))),
                },
                None,
                ts(t0.as_second() + 2),
            )
            .await
            .expect("stays superseded");
            assert!(later.verification.is_superseded());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn hold_final_recheck_turns_approved_go_into_stale_on_new_commit_and_emits_heartbeats() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let (head_a, head_b) = (sha('a'), sha('b'));
        let mut pr = make_pr("acme/web-app#95", "jonas", &head_a, t0);
        reader.set_detail(pr.clone());

        let plan = parse_hold_plan_input(
            "impact = \"Deploys web-app\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\"\nsummary = \"Squash WEB-311.\"\n",
            Role::Author,
        )
        .expect("valid plan");

        let cancel = CancellationToken::new();
        let hold_handle = {
            let (reader, store, clock, cancel, pr_key, head) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                cancel.clone(),
                pr.key.clone(),
                head_a.clone(),
            );
            tokio::spawn(async move {
                run_hold(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    HoldRequest {
                        pr_key,
                        role: Role::Author,
                        head_sha: head,
                        plan,
                        maintainer_repos: Vec::new(),
                        session_ctx: SessionContext {
                            provider: Some(AgentProvider::Claude),
                            session_id: Some("sess-hold".to_owned()),
                            ..SessionContext::default()
                        },
                    },
                )
                .await
            })
        };

        let hold = wait_for_open_verified_hold(&store).await;
        advance_and_settle(Duration::from_secs(60)).await;
        let refreshed =
            wait_for_hold_heartbeat_at_least(&store, &hold.id, t0.as_second() + 60).await;
        let sess = store.load_sessions().await.expect("sessions").remove(0);
        assert!(refreshed.heartbeat_at.expect("hb").as_second() >= t0.as_second() + 60);
        let sig =
            resolve_session_signal(&sess.into_agent_state(None, Some(refreshed)), clock.now());
        assert!(matches!(sig, SessionSignal::Hold { .. }));

        // Approve GO at head_a, then land commit head_b before hold exits -> MUST emit STALE, never GO!
        let decided = store
            .decide_hold(
                HoldDecisionRequest {
                    hold_id: hold.id.clone(),
                    revision: hold.revision,
                    session_id: hold.session_id,
                    pr_key: hold.pr_key,
                    head_sha: head_a,
                    decision: HoldDecision::Go,
                },
                clock.now(),
            )
            .await
            .expect("decide go");
        assert!(matches!(decided, HoldDecisionOutcome::Accepted(_)));

        pr.head_sha.clone_from(&head_b);
        reader.set_detail(pr);

        advance_and_settle(Duration::from_secs(2)).await;
        let outcome = hold_handle.await.expect("join").expect("exits STALE");
        let formatted = format_hold_outcome(&outcome);
        assert!(formatted.starts_with("STALE\n"));
        assert!(formatted.contains("New commit. Nothing sent."));
        assert!(formatted.contains(&head_b));
        assert!(!formatted.contains("GO "));

        let final_row = store
            .load_hold(hold.id)
            .await
            .expect("load")
            .expect("exists");
        assert!(matches!(final_row.state, HoldState::Stale { .. }));
        assert!(final_row.verification.is_superseded());
    }

    fn spawn_fleche_hold(
        reader: &Arc<FixtureReader>,
        store: &SqliteStore,
        clock: &Arc<TokioSyncedClock>,
        cancel: CancellationToken,
        pr_key: PrKey,
        head: String,
    ) -> tokio::task::JoinHandle<Result<riposte_app::flows::HoldOutcome, FlowError>> {
        let plan = parse_hold_plan_input(
            "impact = \"Updates tokens\"\nreview = \"Checked release notes.\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\"\nsummary = \"Squash token bump.\"\n",
            Role::Lander,
        )
        .expect("fleche plan");
        let ctx = SessionContext {
            provider: Some(AgentProvider::Grok),
            session_id: Some("sess-fleche".to_owned()),
            ..SessionContext::default()
        };
        let (reader, store, clock) = (Arc::clone(reader), store.clone(), Arc::clone(clock));
        tokio::spawn(async move {
            run_hold(
                reader.as_ref(),
                &store,
                clock.as_ref(),
                &cancel,
                HoldRequest {
                    pr_key,
                    role: Role::Lander,
                    head_sha: head,
                    plan,
                    maintainer_repos: Vec::new(),
                    session_ctx: ctx,
                },
            )
            .await
        })
    }

    #[tokio::test(start_paused = true)]
    async fn hold_not_yet_and_same_sha_replacement_bump_revision() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let head = sha('7');
        let mut pr = make_pr("acme/design-kit#64", "renovate[bot]", &head, t0);
        pr.author_is_bot = true;
        pr.reviews.clear();
        reader.set_detail(pr.clone());

        let h1_task = spawn_fleche_hold(
            &reader,
            &store,
            &clock,
            CancellationToken::new(),
            pr.key.clone(),
            head.clone(),
        );
        let open1 = wait_for_open_verified_hold(&store).await;
        assert_eq!(open1.revision, 1);
        let _ = store
            .decide_hold(
                HoldDecisionRequest {
                    hold_id: open1.id.clone(),
                    revision: open1.revision,
                    session_id: open1.session_id.clone(),
                    pr_key: open1.pr_key.clone(),
                    head_sha: head.clone(),
                    decision: HoldDecision::NotYet {
                        note: Some("Wait for \x1b[31mThursday\x1b[0m release.".to_owned()),
                    },
                },
                clock.now(),
            )
            .await
            .expect("not yet");
        advance_and_settle(Duration::from_secs(2)).await;
        assert_eq!(
            format_hold_outcome(&h1_task.await.expect("join").expect("not yet")),
            "NOT YET\nWait for Thursday release.\n"
        );

        let h2_cancel = CancellationToken::new();
        let h2_task = spawn_fleche_hold(
            &reader,
            &store,
            &clock,
            h2_cancel.clone(),
            pr.key,
            head.clone(),
        );
        let open2 = wait_for_open_verified_hold(&store).await;
        assert_eq!(open2.revision, 2);
        assert!(matches!(
            store
                .decide_hold(
                    HoldDecisionRequest {
                        hold_id: open1.id,
                        revision: 1,
                        session_id: open1.session_id,
                        pr_key: open1.pr_key,
                        head_sha: head,
                        decision: HoldDecision::Go,
                    },
                    clock.now(),
                )
                .await
                .expect("old rev"),
            HoldDecisionOutcome::Rejected(_)
        ));
        h2_cancel.cancel();
        assert_eq!(
            h2_task
                .await
                .expect("join")
                .expect_err("cancel")
                .exit_code(),
            130
        );
    }

    #[tokio::test(start_paused = true)]
    async fn hold_sigint_marks_gone_auth_returns_3_and_done_cleans_session() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let head = sha('7');
        let mut pr = make_pr("acme/design-kit#64", "renovate[bot]", &head, t0);
        pr.author_is_bot = true;
        pr.reviews.clear();
        reader.set_detail(pr.clone());

        let cancel = CancellationToken::new();
        let task = spawn_fleche_hold(
            &reader,
            &store,
            &clock,
            cancel.clone(),
            pr.key.clone(),
            head,
        );
        let open = wait_for_open_verified_hold(&store).await;
        cancel.cancel();
        assert_eq!(
            task.await.expect("join").expect_err("cancel").exit_code(),
            130
        );
        let gone_row = store
            .load_hold(open.id)
            .await
            .expect("load")
            .expect("exists");
        assert!(matches!(gone_row.state, HoldState::Gone { .. }));

        reader.set_auth_error(true);
        let auth_err = fetch_and_verify_hold_revision(
            reader.as_ref(),
            &store,
            clock.as_ref(),
            &gone_row,
            &HoldVerificationTracker::new(),
        )
        .await
        .expect_err("auth error");
        assert_eq!(auth_err.exit_code(), 3);
        assert!(matches!(auth_err, FlowError::AuthRequired(_)));

        let done = run_done(
            &store,
            clock.as_ref(),
            DoneRequest {
                pr_key: pr.key,
                role: Some(Role::Lander),
                session_ctx: SessionContext {
                    provider: Some(AgentProvider::Grok),
                    session_id: Some("sess-fleche".to_owned()),
                    ..SessionContext::default()
                },
            },
        )
        .await
        .expect("run done");
        assert_eq!(done.summary.stopped_sessions, 1);
    }

    // -----------------------------------------------------------------------
    // Deterministic concurrency & regression tests for PR #27 review findings
    // -----------------------------------------------------------------------

    #[derive(Debug)]
    struct GateHandle {
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }

    #[derive(Debug, Clone)]
    struct GatedGitHubReader {
        inner: FixtureReader,
        next_detail_gate: Arc<std::sync::Mutex<Option<GateHandle>>>,
    }

    impl GatedGitHubReader {
        fn new(viewer: Viewer) -> Self {
            Self {
                inner: FixtureReader::new(viewer),
                next_detail_gate: Arc::new(std::sync::Mutex::new(None)),
            }
        }

        const fn inner(&self) -> &FixtureReader {
            &self.inner
        }

        fn arm_next_detail_gate(&self) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let mut guard = self.next_detail_gate.lock().expect("gate lock");
            *guard = Some(GateHandle {
                entered: Arc::clone(&entered),
                release: Arc::clone(&release),
            });
            drop(guard);
            (entered, release)
        }
    }

    impl GitHubReader for GatedGitHubReader {
        fn fetch_viewer(
            &self,
        ) -> BoxFuture<'_, Result<riposte_app::github::ViewerResponse, GitHubError>> {
            self.inner.fetch_viewer()
        }

        fn fetch_overview<'a>(
            &'a self,
            owners: &'a [String],
            update_bots: &'a [String],
            configured_repos: &'a [String],
            maintainer_repos: &'a [String],
        ) -> BoxFuture<'a, Result<OverviewResponse, GitHubError>> {
            self.inner
                .fetch_overview(owners, update_bots, configured_repos, maintainer_repos)
        }

        fn fetch_details_batch<'a>(
            &'a self,
            keys: &'a [PrKey],
        ) -> BoxFuture<'a, Result<DetailResponse, GitHubError>> {
            Box::pin(async move {
                let gate = {
                    let mut guard = self.next_detail_gate.lock().expect("gate lock");
                    guard.take()
                };
                if let Some(handle) = gate {
                    handle.entered.notify_one();
                    handle.release.notified().await;
                }
                self.inner.fetch_details_batch(keys).await
            })
        }

        fn detect_event_stream_support(&self) -> BoxFuture<'_, EventStreamSupport> {
            self.inner.detect_event_stream_support()
        }
    }

    /// Finding #1: Same-SHA replacement registered while rev 1 is suspended in final GitHub
    /// recheck MUST force rev 1 to return STALE and NEVER emit GO.
    #[tokio::test(start_paused = true)]
    async fn hold_same_sha_replacement_during_final_recheck_emits_stale_never_go() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(GatedGitHubReader::new(Viewer::new("jonas")));
        let head = sha('a');
        let pr = make_pr("acme/web-app#95", "jonas", &head, t0);
        reader.inner().set_detail(pr.clone());

        let plan = parse_hold_plan_input(
            "impact = \"Deploys web-app\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\"\nsummary = \"Squash WEB-311.\"\n",
            Role::Author,
        )
        .expect("valid plan");

        let cancel = CancellationToken::new();
        let hold_handle = {
            let (reader, store, clock, cancel, pr_key, head_sha) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                cancel.clone(),
                pr.key.clone(),
                head.clone(),
            );
            tokio::spawn(async move {
                run_hold(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    HoldRequest {
                        pr_key,
                        role: Role::Author,
                        head_sha,
                        plan,
                        maintainer_repos: Vec::new(),
                        session_ctx: SessionContext {
                            provider: Some(AgentProvider::Claude),
                            session_id: Some("sess-race".to_owned()),
                            ..SessionContext::default()
                        },
                    },
                )
                .await
            })
        };

        let rev1 = wait_for_open_verified_hold(&store).await;
        assert_eq!(rev1.revision, 1);

        // Suspend the upcoming final GitHub recheck read.
        let (entered, release) = reader.arm_next_detail_gate();

        let approved = store
            .decide_hold(
                HoldDecisionRequest {
                    hold_id: rev1.id.clone(),
                    revision: rev1.revision,
                    session_id: rev1.session_id.clone(),
                    pr_key: rev1.pr_key.clone(),
                    head_sha: head.clone(),
                    decision: HoldDecision::Go,
                },
                clock.now(),
            )
            .await
            .expect("approve rev 1");
        assert!(matches!(approved, HoldDecisionOutcome::Accepted(_)));

        // Advance 2 s so rev 1 enters perform_final_go_recheck and pauses on the gate.
        advance_and_settle(Duration::from_secs(2)).await;
        entered.notified().await;

        // While rev 1's final GitHub read is suspended, register rev 2 at the EXACT SAME SHA.
        let rev2 = store
            .upsert_hold_replacing_open(
                make_merge_hold(
                    "h-rev2",
                    &rev1.session_id,
                    rev1.pr_key.clone(),
                    &head,
                    clock.now(),
                ),
                clock.now(),
            )
            .await
            .expect("register rev 2");
        assert_eq!(rev2.revision, 2);

        // Release the matching, passing GitHub read for rev 1.
        release.notify_one();

        let outcome = hold_handle
            .await
            .expect("join rev 1")
            .expect("rev 1 returns STALE cleanly");
        assert!(
            matches!(
                outcome,
                HoldOutcome::Stale {
                    reason: StaleReason::PlanChanged,
                    ..
                }
            ),
            "expected STALE(PlanChanged), got {outcome:?}"
        );
        let formatted = format_hold_outcome(&outcome);
        assert!(formatted.starts_with("STALE\n"));
        assert!(!formatted.contains("GO "));
    }

    async fn verify_once(
        store: &SqliteStore,
        hold: &HoldRecord,
        at: Timestamp,
        result: HoldReadResult,
    ) -> HoldVerification {
        let seq = store.allocate_refresh_seq().await.expect("seq");
        verify_hold_revision(store, hold, obs(seq, at, false, result), None, at)
            .await
            .expect("verify")
            .verification
    }

    /// Finding #2 (part 1): Replacing a passing check name or adding a new review from an
    /// existing approver on the same head transitions the hold permanently to `Superseded`.
    #[tokio::test]
    async fn verify_hold_revision_detects_swapped_passing_check_and_new_review_from_approver() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let head = sha('4');
        let pr_key = PrKey::parse("acme/web-app#95").expect("key");

        let mut base_pr = make_pr("acme/web-app#95", "jonas", &head, t0);
        base_pr.checks = Some(vec![CheckStatus::required(
            "ci/build",
            CheckConclusion::Passing,
        )]);

        let h_chk = store
            .upsert_hold_replacing_open(
                make_merge_hold("h-chk-swap", "sess-chk", pr_key.clone(), &head, t0),
                t0,
            )
            .await
            .expect("insert h_chk");
        assert_eq!(
            verify_once(
                &store,
                &h_chk,
                ts(t0.as_second() + 1),
                HoldReadResult::Detail(Some(Box::new(base_pr.clone()))),
            )
            .await,
            HoldVerification::Verified
        );

        let mut swapped_check_pr = base_pr.clone();
        swapped_check_pr.checks = Some(vec![CheckStatus::required(
            "ci/other",
            CheckConclusion::Passing,
        )]);
        assert_eq!(
            verify_once(
                &store,
                &h_chk,
                ts(t0.as_second() + 2),
                HoldReadResult::Detail(Some(Box::new(swapped_check_pr))),
            )
            .await,
            HoldVerification::Superseded {
                reason: StaleReason::ChecksChanged,
            }
        );

        let h_rev = store
            .upsert_hold_replacing_open(
                make_merge_hold("h-rev-new", "sess-rev", pr_key, &head, t0),
                t0,
            )
            .await
            .expect("insert h_rev");
        assert_eq!(
            verify_once(
                &store,
                &h_rev,
                ts(t0.as_second() + 1),
                HoldReadResult::Detail(Some(Box::new(base_pr.clone()))),
            )
            .await,
            HoldVerification::Verified
        );

        let mut new_review_pr = base_pr;
        new_review_pr.reviews.push(Review {
            author: "Mina".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: ts(t0.as_second() + 5),
            is_bot: false,
            commit_sha: Some(head),
        });
        assert_eq!(
            verify_once(
                &store,
                &h_rev,
                ts(t0.as_second() + 6),
                HoldReadResult::Detail(Some(Box::new(new_review_pr))),
            )
            .await,
            HoldVerification::Superseded {
                reason: StaleReason::ReviewsChanged,
            }
        );
    }

    fn detail_res(pr: PullRequest) -> HoldReadResult {
        HoldReadResult::Detail(Some(Box::new(pr)))
    }

    async fn assert_latched_catches_change(
        store: &SqliteStore,
        id: &str,
        base_pr: &PullRequest,
        transient: (HoldReadResult, HoldVerification),
        changed: (PullRequest, StaleReason),
        t0: Timestamp,
    ) {
        let hold = store
            .upsert_hold_replacing_open(
                make_merge_hold(
                    id,
                    &format!("sess-{id}"),
                    base_pr.key.clone(),
                    &base_pr.head_sha,
                    t0,
                ),
                t0,
            )
            .await
            .expect("insert hold");
        assert_eq!(
            verify_once(
                store,
                &hold,
                ts(t0.as_second() + 1),
                detail_res(base_pr.clone())
            )
            .await,
            HoldVerification::Verified
        );
        assert_eq!(
            verify_once(store, &hold, ts(t0.as_second() + 2), transient.0).await,
            transient.1
        );
        let meta = store
            .load_hold_with_meta(id.to_owned())
            .await
            .expect("meta")
            .expect("exists");
        assert!(meta.verified_readiness_fingerprint.is_some());
        assert_eq!(
            verify_once(store, &hold, ts(t0.as_second() + 3), detail_res(changed.0)).await,
            HoldVerification::Superseded { reason: changed.1 }
        );
    }

    /// Finding #2 (part 2): Latched readiness fingerprint survives transient `Offline` and
    /// `MissingEvidence` transitions and still catches subsequent check or review changes.
    #[tokio::test]
    async fn verify_hold_revision_latches_readiness_across_offline_and_missing_evidence() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let head = sha('4');

        let mut base_pr = make_pr("acme/web-app#95", "jonas", &head, t0);
        base_pr.checks = Some(vec![CheckStatus::required(
            "ci/build",
            CheckConclusion::Passing,
        )]);
        let mut swapped_check_pr = base_pr.clone();
        swapped_check_pr.checks = Some(vec![CheckStatus::required(
            "ci/other",
            CheckConclusion::Passing,
        )]);
        let mut new_review_pr = base_pr.clone();
        new_review_pr.reviews.push(Review {
            author: "Mina".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: ts(t0.as_second() + 5),
            is_bot: false,
            commit_sha: Some(head),
        });
        let mut missing_pr = base_pr.clone();
        missing_pr.checks = None;

        assert_latched_catches_change(
            &store,
            "h-off-latch",
            &base_pr,
            (HoldReadResult::Offline, HoldVerification::Offline),
            (swapped_check_pr, StaleReason::ChecksChanged),
            t0,
        )
        .await;
        assert_latched_catches_change(
            &store,
            "h-miss-latch",
            &base_pr,
            (detail_res(missing_pr), HoldVerification::MissingEvidence),
            (new_review_pr, StaleReason::ReviewsChanged),
            t0,
        )
        .await;
    }

    /// Finding #2 (end-to-end): `run_hold` final recheck catches passing check swap ("ci/build" ->
    /// "ci/other") between user approval and GO -> emits STALE, NEVER GO!
    #[tokio::test(start_paused = true)]
    async fn hold_final_recheck_rejects_swapped_passing_check_name_as_stale() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let head = sha('4');
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let mut e2e_pr = make_pr("acme/web-app#96", "jonas", &head, t0);
        e2e_pr.checks = Some(vec![CheckStatus::required(
            "ci/build",
            CheckConclusion::Passing,
        )]);
        reader.set_detail(e2e_pr.clone());
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let plan = parse_hold_plan_input(
            "impact = \"Deploys web-app\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\"\nsummary = \"Squash.\"\n",
            Role::Author,
        )
        .expect("plan");
        let hold_cancel = CancellationToken::new();
        let hold_handle = {
            let (reader, store, clock, cancel, pr_key, head_sha) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                hold_cancel.clone(),
                e2e_pr.key.clone(),
                head.clone(),
            );
            tokio::spawn(async move {
                run_hold(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    HoldRequest {
                        pr_key,
                        role: Role::Author,
                        head_sha,
                        plan,
                        maintainer_repos: Vec::new(),
                        session_ctx: SessionContext {
                            provider: Some(AgentProvider::Claude),
                            session_id: Some("sess-e2e-fp".to_owned()),
                            ..SessionContext::default()
                        },
                    },
                )
                .await
            })
        };

        let open_e2e = wait_for_open_verified_hold(&store).await;
        let dec = store
            .decide_hold(
                HoldDecisionRequest {
                    hold_id: open_e2e.id,
                    revision: open_e2e.revision,
                    session_id: open_e2e.session_id,
                    pr_key: open_e2e.pr_key,
                    head_sha: head,
                    decision: HoldDecision::Go,
                },
                clock.now(),
            )
            .await
            .expect("approve e2e");
        assert!(matches!(dec, HoldDecisionOutcome::Accepted(_)));

        // Swap passing check before final recheck runs.
        e2e_pr.checks = Some(vec![CheckStatus::required(
            "ci/other",
            CheckConclusion::Passing,
        )]);
        reader.set_detail(e2e_pr);

        advance_and_settle(Duration::from_secs(2)).await;
        let e2e_out = hold_handle
            .await
            .expect("join e2e")
            .expect("e2e returns STALE");
        assert!(matches!(
            e2e_out,
            HoldOutcome::Stale {
                reason: StaleReason::ChecksChanged,
                ..
            }
        ));
        assert!(!format_hold_outcome(&e2e_out).contains("GO "));
    }

    /// Finding #3: Cancellation during final GitHub recheck marks hold Gone, exits 130, never GO.
    #[tokio::test(start_paused = true)]
    async fn hold_cancellation_during_final_recheck_marks_gone_exits_130_never_go() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(GatedGitHubReader::new(Viewer::new("jonas")));
        let head = sha('c');
        let pr = make_pr("acme/web-app#95", "jonas", &head, t0);
        reader.inner().set_detail(pr.clone());

        let plan = parse_hold_plan_input(
            "impact = \"Deploys web-app\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\"\nsummary = \"Squash WEB-311.\"\n",
            Role::Author,
        )
        .expect("valid plan");

        let cancel = CancellationToken::new();
        let hold_handle = {
            let (reader, store, clock, cancel, pr_key, head_sha) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                cancel.clone(),
                pr.key.clone(),
                head.clone(),
            );
            tokio::spawn(async move {
                run_hold(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    HoldRequest {
                        pr_key,
                        role: Role::Author,
                        head_sha,
                        plan,
                        maintainer_repos: Vec::new(),
                        session_ctx: SessionContext {
                            provider: Some(AgentProvider::Claude),
                            session_id: Some("sess-cancel-final".to_owned()),
                            ..SessionContext::default()
                        },
                    },
                )
                .await
            })
        };

        let open = wait_for_open_verified_hold(&store).await;
        let (entered, release) = reader.arm_next_detail_gate();

        let approved = store
            .decide_hold(
                HoldDecisionRequest {
                    hold_id: open.id.clone(),
                    revision: open.revision,
                    session_id: open.session_id,
                    pr_key: open.pr_key,
                    head_sha: head,
                    decision: HoldDecision::Go,
                },
                clock.now(),
            )
            .await
            .expect("approve");
        assert!(matches!(approved, HoldDecisionOutcome::Accepted(_)));

        advance_and_settle(Duration::from_secs(2)).await;
        entered.notified().await;

        // Cancel while suspended inside final GitHub recheck, then release matching passing response.
        cancel.cancel();
        release.notify_one();

        let err = hold_handle
            .await
            .expect("join")
            .expect_err("must return Interrupted, never GO");
        assert!(matches!(err, FlowError::Interrupted));
        assert_eq!(err.exit_code(), 130);

        let final_row = store
            .load_hold(open.id)
            .await
            .expect("load hold")
            .expect("exists");
        assert!(matches!(final_row.state, HoldState::Gone { .. }));
    }

    /// Finding #4: `done` and `link_or_update_session` reject another PR's `session_id` without
    /// deleting seen markers or modifying the other PR's session.
    #[tokio::test]
    async fn done_and_session_link_reject_other_pr_session_without_clobbering() {
        let (_dir, store) = open_temp_store().await;
        let now = ts(1_766_320_000);
        let clock = TokioSyncedClock::new(now);
        let reader = FixtureReader::new(Viewer::new("jonas"));
        let pr_a = make_pr("acme/web-app#95", "jonas", &sha('a'), now);
        let pr_b = make_pr("acme/api#121", "jonas", &sha('b'), now);
        reader.set_detail(pr_a.clone());
        reader.set_detail(pr_b.clone());

        // Seed seen marker on PR A under its own session, and active watching session on PR B.
        mark_initial_state(
            &reader,
            &store,
            &clock,
            pr_a.key.clone(),
            Role::Author,
            SessionContext {
                provider: Some(AgentProvider::Claude),
                session_id: Some("sess-a".to_owned()),
                ..SessionContext::default()
            },
        )
        .await;
        let _ = link_or_update_session(
            &store,
            &pr_b.key,
            Role::Reviewer,
            &SessionContext {
                provider: Some(AgentProvider::Codex),
                session_id: Some("sess-b".to_owned()),
                ..SessionContext::default()
            },
            true,
            now,
        )
        .await
        .expect("link sess-b");

        // `done` on PR A passing PR B's session_id MUST fail without touching PR A seen or PR B.
        let done_err = run_done(
            &store,
            &clock,
            DoneRequest {
                pr_key: pr_a.key.clone(),
                role: Some(Role::Author),
                session_ctx: SessionContext {
                    session_id: Some("sess-b".to_owned()),
                    ..SessionContext::default()
                },
            },
        )
        .await
        .expect_err("done must reject cross-PR session");
        assert!(matches!(
            done_err,
            FlowError::Store(StoreError::SessionPrMismatch { .. })
        ));
        assert!(
            store
                .load_seen(pr_a.key.clone(), Role::Author)
                .await
                .expect("load PR A seen")
                .is_some()
        );

        // Linking PR A with PR B's session_id MUST also fail instead of stealing sess-b.
        let link_err = link_or_update_session(
            &store,
            &pr_a.key,
            Role::Author,
            &SessionContext {
                session_id: Some("sess-b".to_owned()),
                ..SessionContext::default()
            },
            false,
            now,
        )
        .await
        .expect_err("link must reject cross-PR session");
        assert!(matches!(
            link_err,
            FlowError::Store(StoreError::SessionPrMismatch { .. })
        ));

        let sess_b = store
            .load_sessions()
            .await
            .expect("sessions")
            .into_iter()
            .find(|s| s.session_id == "sess-b")
            .expect("sess-b exists");
        assert_eq!(sess_b.pr_key, pr_b.key);
        assert!(sess_b.watching);
        assert!(!sess_b.stopped);
    }

    /// Finding #5: Two independent callers sharing the same SQLite DB (no shared in-memory
    /// tracker) enforce monotonic SQLite `refresh_seq` ordering atomically across processes.
    #[tokio::test]
    async fn multi_verifier_sqlite_refresh_seq_enforces_ordering_across_independent_callers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("shared-seq.db");
        let store_a = SqliteStore::open(&db_path).await.expect("open store A");
        let store_b = SqliteStore::open(&db_path).await.expect("open store B");

        let t0 = ts(1_766_320_000);
        let head = sha('5');
        let pr_key = PrKey::parse("acme/web-app#95").expect("key");
        let ready_pr = make_pr("acme/web-app#95", "jonas", &head, t0);

        // Caller B starts a read BEFORE hold registration at the EXACT SAME timestamp t0.
        let pre_seq = store_b.allocate_refresh_seq().await.expect("pre seq");
        let hold = store_a
            .upsert_hold_replacing_open(
                make_merge_hold("h-shared", "sess-shared", pr_key, &head, t0),
                t0,
            )
            .await
            .expect("register hold");

        let pre_res = verify_hold_revision(
            &store_b,
            &hold,
            obs(
                pre_seq,
                t0,
                false,
                HoldReadResult::Detail(Some(Box::new(ready_pr.clone()))),
            ),
            None,
            t0,
        )
        .await
        .expect("pre-registration check");
        assert_eq!(pre_res.verification, HoldVerification::CacheLag);
        assert!(!pre_res.persisted);

        // Caller B starts older read; Caller A starts newer read and applies it first.
        let older_seq = store_b.allocate_refresh_seq().await.expect("older seq");
        let newer_seq = store_a.allocate_refresh_seq().await.expect("newer seq");
        assert!(newer_seq > older_seq);

        let newer_res = verify_hold_revision(
            &store_a,
            &hold,
            obs(
                newer_seq,
                ts(t0.as_second() + 1),
                false,
                HoldReadResult::Detail(Some(Box::new(ready_pr))),
            ),
            None,
            ts(t0.as_second() + 1),
        )
        .await
        .expect("apply newer");
        assert_eq!(newer_res.verification, HoldVerification::Verified);
        assert!(newer_res.persisted);

        // Independent caller B tries to apply older_seq with Offline/Superseded -> discarded!
        let older_res = verify_hold_revision(
            &store_b,
            &hold,
            obs(
                older_seq,
                ts(t0.as_second() + 1),
                false,
                HoldReadResult::Offline,
            ),
            None,
            ts(t0.as_second() + 2),
        )
        .await
        .expect("reject older");
        assert!(older_res.discarded_out_of_order);
        assert!(!older_res.persisted);
        assert_eq!(older_res.verification, HoldVerification::Verified);
    }

    fn spawn_gated_watch(
        reader: &Arc<GatedGitHubReader>,
        store: &SqliteStore,
        clock: &Arc<TokioSyncedClock>,
        cancel: CancellationToken,
        pr_key: PrKey,
        ctx: SessionContext,
    ) -> tokio::task::JoinHandle<Result<WatchOutcome, FlowError>> {
        let (reader, store, clock) = (Arc::clone(reader), store.clone(), Arc::clone(clock));
        tokio::spawn(async move {
            run_watch(
                reader.as_ref(),
                &store,
                clock.as_ref(),
                &cancel,
                WatchRequest {
                    pr_key,
                    role: Role::Author,
                    watch_checks: false,
                    max_hours: Some(1),
                    viewer: Viewer::new("jonas"),
                    session_ctx: ctx,
                    timings: WatchTimings::default(),
                },
            )
            .await
        })
    }

    /// Finding #6 (part 1): Suspended GitHub reads never block `watch` 30 s heartbeats, 2 s
    /// local answer polling, or `--max-hours` deadline exits.
    #[tokio::test(start_paused = true)]
    async fn watch_remains_responsive_to_answers_heartbeats_and_deadline_while_github_stalled() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(GatedGitHubReader::new(Viewer::new("jonas")));
        let pr = make_pr("acme/web-app#95", "jonas", &sha('6'), t0);
        reader.inner().set_detail(pr.clone());

        let ctx = SessionContext {
            provider: Some(AgentProvider::Claude),
            session_id: Some("sess-stalled".to_owned()),
            ..SessionContext::default()
        };
        let q = run_ask(
            &store,
            clock.as_ref(),
            AskRequest {
                pr_key: pr.key.clone(),
                role: Role::Author,
                input: parse_question_input(
                    "prompt = \"Continue?\"\n[[option]]\nid = \"yes\"\nlabel = \"Yes\"\n[[option]]\nid = \"no\"\nlabel = \"No\"\n",
                )
                .expect("question"),
                session_ctx: ctx.clone(),
            },
        )
        .await
        .expect("ask");

        let (watch_entered, _watch_never_released) = reader.arm_next_detail_gate();
        let watch_handle = spawn_gated_watch(
            &reader,
            &store,
            &clock,
            CancellationToken::new(),
            pr.key.clone(),
            ctx.clone(),
        );
        watch_entered.notified().await;

        advance_and_settle(Duration::from_secs(35)).await;
        let beat =
            wait_for_session_heartbeat_at_least(&store, "sess-stalled", t0.as_second() + 30).await;
        assert!(beat.as_second() >= t0.as_second() + 30);

        assert!(matches!(
            store
                .answer_question(
                    QuestionAnswerRequest {
                        question_id: q.id.clone(),
                        revision: q.revision,
                        session_id: q.session_id,
                        answer: QuestionAnswer::Option {
                            option_id: "yes".to_owned(),
                        },
                    },
                    clock.now(),
                )
                .await
                .expect("answer"),
            QuestionAnswerOutcome::Accepted(_)
        ));
        advance_and_settle(Duration::from_secs(2)).await;
        assert!(matches!(
            watch_handle.await.expect("join").expect("wakes"),
            WatchOutcome::UserAnswer { .. }
        ));

        let _ = run_ask_settled(
            &store,
            clock.as_ref(),
            AskSettledRequest {
                pr_key: pr.key.clone(),
                question_id: q.id,
                role: Some(Role::Author),
                session_ctx: ctx.clone(),
            },
        )
        .await
        .expect("settle question");

        let (timeout_entered, _timeout_never_released) = reader.arm_next_detail_gate();
        let timeout_handle = spawn_gated_watch(
            &reader,
            &store,
            &clock,
            CancellationToken::new(),
            pr.key.clone(),
            ctx,
        );
        timeout_entered.notified().await;
        advance_and_settle(Duration::from_secs(3_600)).await;
        assert_eq!(
            timeout_handle.await.expect("join").expect("timeout"),
            WatchOutcome::TimedOut {
                pr_key: pr.key,
                max_hours: 1,
            }
        );
    }

    /// Finding #6 (part 2): Suspended GitHub reads never block `hold` 30 s hold heartbeats or
    /// 2 s local decision polling (`NotYet`).
    #[tokio::test(start_paused = true)]
    async fn hold_remains_responsive_to_heartbeats_and_not_yet_while_github_stalled() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(GatedGitHubReader::new(Viewer::new("jonas")));
        let head = sha('6');
        let pr = make_pr("acme/web-app#95", "jonas", &head, t0);
        reader.inner().set_detail(pr.clone());

        let (hold_entered, _hold_never_released) = reader.arm_next_detail_gate();
        let plan = parse_hold_plan_input(
            "impact = \"Deploys\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\"\nsummary = \"Squash.\"\n",
            Role::Author,
        )
        .expect("plan");
        let hold_cancel = CancellationToken::new();
        let hold_handle = {
            let (reader, store, clock, cancel, pr_key, head_sha) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                hold_cancel.clone(),
                pr.key,
                head.clone(),
            );
            tokio::spawn(async move {
                run_hold(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    HoldRequest {
                        pr_key,
                        role: Role::Author,
                        head_sha,
                        plan,
                        maintainer_repos: Vec::new(),
                        session_ctx: SessionContext {
                            provider: Some(AgentProvider::Claude),
                            session_id: Some("sess-hold-stalled".to_owned()),
                            ..SessionContext::default()
                        },
                    },
                )
                .await
            })
        };

        hold_entered.notified().await;
        let initial_hold = store.load_open_holds().await.expect("open holds").remove(0);
        let hb_before = initial_hold.heartbeat_at.expect("initial hold hb");

        advance_and_settle(Duration::from_secs(35)).await;
        let open_hold =
            wait_for_hold_heartbeat_at_least(&store, &initial_hold.id, hb_before.as_second() + 30)
                .await;
        assert!(
            open_hold.heartbeat_at.expect("updated hold hb").as_second()
                >= hb_before.as_second() + 30
        );

        assert!(matches!(
            store
                .decide_hold(
                    HoldDecisionRequest {
                        hold_id: open_hold.id,
                        revision: open_hold.revision,
                        session_id: open_hold.session_id,
                        pr_key: open_hold.pr_key,
                        head_sha: head,
                        decision: HoldDecision::NotYet {
                            note: Some("Hold off".to_owned()),
                        },
                    },
                    clock.now(),
                )
                .await
                .expect("not yet"),
            HoldDecisionOutcome::Accepted(_)
        ));
        advance_and_settle(Duration::from_secs(2)).await;
        assert_eq!(
            hold_handle.await.expect("join hold").expect("exits NotYet"),
            HoldOutcome::NotYet {
                note: Some("Hold off".to_owned()),
            }
        );
    }

    fn merged_pr_with_timeline(
        slug: &str,
        head: &str,
        ready_at: Timestamp,
        merged_at: Timestamp,
        timeline: Vec<PrEvent>,
    ) -> PullRequest {
        let mut pr = make_pr(slug, "jonas", head, merged_at);
        pr.state = PrLifecycleState::Merged;
        pr.created_at = ready_at;
        pr.ready_at = Some(ready_at);
        pr.merged_at = Some(merged_at);
        pr.timeline = timeline;
        pr
    }

    fn review_event(id: &str, at: &str, author: &str, verdict: ReviewVerdict) -> PrEvent {
        PrEvent {
            id: id.to_owned(),
            at: at.parse().expect("ts"),
            kind: PrEventKind::ReviewSubmitted {
                author: author.to_owned(),
                verdict,
                is_bot: false,
                points_raised: 0,
            },
        }
    }

    /// Finding #7 (part 1): `history` never guesses resets from pushes between approvals and
    /// counts explicit `ReviewDismissed` events accurately without double-counting.
    #[tokio::test]
    async fn history_counts_explicit_review_dismissals_without_guessing_from_pushes() {
        let (_dir, store) = open_temp_store().await;
        let fri_16 = "2026-12-18T16:00:00Z".parse::<Timestamp>().expect("ts");
        let mon_10 = "2026-12-21T10:00:00Z".parse::<Timestamp>().expect("ts");
        let clock = TokioSyncedClock::new(mon_10);
        let reader = FixtureReader::new(Viewer::new("jonas"));

        let no_dismiss_pr = merged_pr_with_timeline(
            "acme/web-app#101",
            &sha('1'),
            fri_16,
            mon_10,
            vec![
                review_event(
                    "nodismiss-1",
                    "2026-12-18T16:40:00Z",
                    "Mina",
                    ReviewVerdict::Approved,
                ),
                PrEvent {
                    id: "nodismiss-2".to_owned(),
                    at: "2026-12-21T09:15:00Z".parse().expect("ts"),
                    kind: PrEventKind::CommitPushed {
                        sha: sha('1'),
                        author: "jonas".to_owned(),
                    },
                },
                review_event(
                    "nodismiss-3",
                    "2026-12-21T09:30:00Z",
                    "Mina",
                    ReviewVerdict::Approved,
                ),
            ],
        );
        reader.set_detail(no_dismiss_pr.clone());
        let rep_no_dismiss = run_history(
            &reader,
            &store,
            &clock,
            HistoryRequest {
                pr_key: no_dismiss_pr.key,
                role: Some(Role::Author),
                calendar: WorkingCalendar::default_in(TimeZone::UTC),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("history without dismissal");
        assert_eq!(rep_no_dismiss.summary.approvals, 2);
        assert_eq!(rep_no_dismiss.summary.approval_resets, 0);

        let dismissed_pr = merged_pr_with_timeline(
            "acme/web-app#102",
            &sha('2'),
            fri_16,
            mon_10,
            vec![
                review_event(
                    "dm-1",
                    "2026-12-18T16:40:00Z",
                    "Mina",
                    ReviewVerdict::Dismissed,
                ),
                PrEvent {
                    id: "dm-2".to_owned(),
                    at: "2026-12-21T09:16:00Z".parse().expect("ts"),
                    kind: PrEventKind::ReviewDismissed {
                        reviewer: Some("Mina".to_owned()),
                        dismissed_by: Some("jonas".to_owned()),
                        previous_verdict: Some(ReviewVerdict::Approved),
                    },
                },
                review_event(
                    "dm-3",
                    "2026-12-21T09:30:00Z",
                    "Mina",
                    ReviewVerdict::Approved,
                ),
            ],
        );
        reader.set_detail(dismissed_pr.clone());
        let rep_dismissed = run_history(
            &reader,
            &store,
            &clock,
            HistoryRequest {
                pr_key: dismissed_pr.key,
                role: Some(Role::Author),
                calendar: WorkingCalendar::default_in(TimeZone::UTC),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("history with dismissal");
        assert_eq!(rep_dismissed.summary.approval_resets, 1);
        assert!(
            format_history_report(&rep_dismissed).contains("Review by Mina dismissed by jonas")
        );
    }

    #[tokio::test]
    async fn history_ignores_dismissed_change_requests_and_unknown_dismissals() {
        let (_dir, store) = open_temp_store().await;
        let reader = FixtureReader::new(Viewer::new("jonas"));
        let fri_16: Timestamp = "2026-12-18T16:00:00Z".parse().expect("ts");
        let mon_10: Timestamp = "2026-12-21T10:00:00Z".parse().expect("ts");
        let clock = TokioSyncedClock::new(mon_10);

        // Dismissed CHANGES_REQUESTED review (and DISMISSED review state without an observed
        // prior APPROVED state) must NEVER be counted as an approval reset.
        let dismissed_changes_pr = merged_pr_with_timeline(
            "acme/web-app#103",
            &sha('3'),
            fri_16,
            mon_10,
            vec![
                review_event(
                    "dc-1",
                    "2026-12-18T16:40:00Z",
                    "Mina",
                    ReviewVerdict::Dismissed,
                ),
                PrEvent {
                    id: "dc-2".to_owned(),
                    at: "2026-12-21T09:16:00Z".parse().expect("ts"),
                    kind: PrEventKind::ReviewDismissed {
                        reviewer: Some("Mina".to_owned()),
                        dismissed_by: Some("jonas".to_owned()),
                        previous_verdict: Some(ReviewVerdict::ChangesRequested),
                    },
                },
                PrEvent {
                    id: "dc-3".to_owned(),
                    at: "2026-12-21T09:17:00Z".parse().expect("ts"),
                    kind: PrEventKind::ReviewDismissed {
                        reviewer: Some("Aiko".to_owned()),
                        dismissed_by: Some("jonas".to_owned()),
                        previous_verdict: None,
                    },
                },
                review_event(
                    "dc-4",
                    "2026-12-21T09:30:00Z",
                    "Mina",
                    ReviewVerdict::Approved,
                ),
            ],
        );
        reader.set_detail(dismissed_changes_pr.clone());
        let rep_dismissed_changes = run_history(
            &reader,
            &store,
            &clock,
            HistoryRequest {
                pr_key: dismissed_changes_pr.key,
                role: Some(Role::Author),
                calendar: WorkingCalendar::default_in(TimeZone::UTC),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("history with dismissed changes requested");
        assert_eq!(rep_dismissed_changes.summary.approval_resets, 0);
    }

    /// Finding #7 (part 2): Closed PRs without an observed closing timestamp report unknown
    /// elapsed time instead of accruing up to `now`.
    #[tokio::test]
    async fn history_reports_unknown_elapsed_time_for_closed_pr_without_close_event() {
        let (_dir, store) = open_temp_store().await;
        let fri_16 = "2026-12-18T16:00:00Z".parse::<Timestamp>().expect("ts");
        let mon_10 = "2026-12-21T10:00:00Z".parse::<Timestamp>().expect("ts");
        let mon_15 = "2026-12-21T15:00:00Z".parse::<Timestamp>().expect("ts");
        let clock = TokioSyncedClock::new(mon_15);
        let reader = FixtureReader::new(Viewer::new("jonas"));

        let mut closed_unknown_pr = make_pr("acme/web-app#103", "jonas", &sha('3'), mon_10);
        closed_unknown_pr.state = PrLifecycleState::Closed;
        closed_unknown_pr.created_at = fri_16;
        closed_unknown_pr.ready_at = Some(fri_16);
        closed_unknown_pr.merged_at = None;
        closed_unknown_pr.timeline = Vec::new();
        reader.set_detail(closed_unknown_pr.clone());

        let rep_unknown = run_history(
            &reader,
            &store,
            &clock,
            HistoryRequest {
                pr_key: closed_unknown_pr.key,
                role: Some(Role::Author),
                calendar: WorkingCalendar::default_in(TimeZone::UTC),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("history closed unknown");
        assert_eq!(rep_unknown.summary.elapsed_working_secs, None);
        assert!(format_history_report(&rep_unknown).contains("Elapsed working time: unknown"));

        let mut closed_known_pr = make_pr("acme/web-app#104", "jonas", &sha('4'), mon_10);
        closed_known_pr.state = PrLifecycleState::Closed;
        closed_known_pr.created_at = fri_16;
        closed_known_pr.ready_at = Some(fri_16);
        closed_known_pr.merged_at = None;
        closed_known_pr.timeline = vec![PrEvent {
            id: "cl-1".to_owned(),
            at: mon_10,
            kind: PrEventKind::Closed,
        }];
        reader.set_detail(closed_known_pr.clone());

        let rep_known = run_history(
            &reader,
            &store,
            &clock,
            HistoryRequest {
                pr_key: closed_known_pr.key,
                role: Some(Role::Author),
                calendar: WorkingCalendar::default_in(TimeZone::UTC),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("history closed known");
        assert_eq!(rep_known.summary.elapsed_working_secs, Some(2 * 3_600));
        assert!(!rep_known.summary.elapsed_is_open);
    }

    /// Finding #8: Safe-preview validation rejects raw controls BEFORE trimming or lone-CR
    /// normalization across BOTH TOML and Markdown formats.
    #[test]
    fn hold_plan_parser_rejects_raw_controls_before_normalization_in_toml_and_markdown() {
        let toml_rejects = [
            // Trailing escaped \n in impact
            (
                "action = \"approve\"\nimpact = \"Approves fix\\n\"\nreview = \"Looks good.\"\n",
                Role::Reviewer,
            ),
            // Trailing escaped \r in impact
            (
                "action = \"approve\"\nimpact = \"Approves fix\\r\"\nreview = \"Looks good.\"\n",
                Role::Reviewer,
            ),
            // Trailing escaped \n in merge.base_branch
            (
                "action = \"merge\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\\n\"\nsummary = \"Squash into main.\"\n",
                Role::Author,
            ),
            // Lone \r in review_lines
            (
                "action = \"approve\"\nreview_lines = [\"Looks good.\\rSpoofed\"]\n",
                Role::Reviewer,
            ),
            // Lone \r in review
            (
                "action = \"approve\"\nreview = \"Looks good.\\rSpoofed\"\n",
                Role::Reviewer,
            ),
            // ANSI in impact
            (
                "action = \"approve\"\nimpact = \"Deploys \\u001b[31mprod\\u001b[0m\"\nreview = \"Looks good.\"\n",
                Role::Reviewer,
            ),
            // BiDi in merge.base_branch
            (
                "action = \"merge\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\\u202E\"\nsummary = \"Squash into main.\"\n",
                Role::Author,
            ),
            // ANSI in merge.summary
            (
                "action = \"merge\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\"\nsummary = \"Squash \\u001b[31mmain\\u001b[0m\"\n",
                Role::Author,
            ),
            // BiDi in merge.summary
            (
                "action = \"merge\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\"\nsummary = \"Squash \\u202Emain\"\n",
                Role::Author,
            ),
        ];
        for (plan, role) in toml_rejects {
            assert_eq!(
                parse_hold_plan_input(plan, role)
                    .expect_err(&format!("expected TOML rejection for: {plan:?}"))
                    .exit_code(),
                2
            );
        }

        let md_rejects = [
            // Lone \r in Markdown review lines
            (
                "Action: approve\nReview:\nLine 1\rSpoofed\n",
                Role::Reviewer,
            ),
            // Trailing tab / C0 control in Markdown Impact
            (
                "Action: approve\nImpact: Approves fix\t\nReview:\nLooks good.\n",
                Role::Reviewer,
            ),
            // ANSI in Markdown Impact
            (
                "Action: approve\nImpact: Approves \x1b[31mfix\x1b[0m\nReview:\nLooks good.\n",
                Role::Reviewer,
            ),
            // BiDi in Markdown Base-Branch
            (
                "Action: merge\nMerge-Method: squash\nBase-Branch: main\u{202E}\nMerge-Summary: Squash into main.\n",
                Role::Author,
            ),
            // ANSI in Markdown Merge-Summary
            (
                "Action: merge\nMerge-Method: squash\nBase-Branch: main\nMerge-Summary: Squash \x1b[31minto\x1b[0m main.\n",
                Role::Author,
            ),
            // BiDi in Markdown Merge-Summary
            (
                "Action: merge\nMerge-Method: squash\nBase-Branch: main\nMerge-Summary: Squash \u{202E}into main.\n",
                Role::Author,
            ),
            // BiDi in Markdown Review
            (
                "Action: approve\nReview:\nLooks \u{202E}good.\n",
                Role::Reviewer,
            ),
            // Trailing ANSI on Markdown Base-Branch (previously stripped by .trim() if whitespace/controls)
            (
                "Action: merge\nMerge-Method: squash\nBase-Branch: main\x0b\nMerge-Summary: Squash into main.\n",
                Role::Author,
            ),
        ];
        for (plan, role) in md_rejects {
            assert_eq!(
                parse_hold_plan_input(plan, role)
                    .expect_err(&format!("expected Markdown rejection for: {plan:?}"))
                    .exit_code(),
                2
            );
        }

        // Valid CRLF line endings remain accepted in both TOML and Markdown.
        let valid_crlf_md = "Action: approve\r\nImpact: Approves retry fix\r\n\r\nReview:\r\nLine 1.\r\nLine 2.\r\n";
        let parsed_md = parse_hold_plan_input(valid_crlf_md, Role::Reviewer).expect("valid CRLF");
        assert_eq!(parsed_md.review_lines, vec!["Line 1.", "Line 2."]);

        let valid_crlf_toml = "action = \"approve\"\r\nreview = \"Line 1.\\r\\nLine 2.\"\r\n";
        let parsed_toml =
            parse_hold_plan_input(valid_crlf_toml, Role::Reviewer).expect("valid TOML CRLF");
        assert_eq!(parsed_toml.review_lines, vec!["Line 1.", "Line 2."]);
    }

    /// Finding #9 (part 1): When viewer login is empty, `state` resolves viewer + teams via
    /// `GitHubReader::fetch_viewer()` and matches direct and team review requests accurately.
    #[tokio::test]
    async fn state_resolves_viewer_and_teams_via_reader_when_unset() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = TokioSyncedClock::new(t0);
        let reader = FixtureReader::new(Viewer::with_teams("aiko", vec!["platform".to_owned()]));

        let mut direct_pr = make_pr("acme/api#201", "Mina", &sha('1'), t0);
        direct_pr.reviews.clear();
        direct_pr.review_requests = vec![ReviewRequest::Direct {
            login: "aiko".to_owned(),
            requested_at: Some(t0),
        }];
        reader.set_detail(direct_pr.clone());

        let state_direct = run_state(
            &reader,
            &store,
            &clock,
            StateRequest {
                pr_key: direct_pr.key.clone(),
                role: Role::Reviewer,
                all: false,
                viewer: Viewer::new(""),
                maintainer_repos: Vec::new(),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("state resolves direct viewer");
        assert!(
            state_direct
                .news
                .contains(&PrNews::ReviewRequested { direct: true })
        );
        assert_eq!(reader.viewer_calls(), 1);

        let mut team_pr = make_pr("acme/api#202", "Mina", &sha('2'), t0);
        team_pr.reviews.clear();
        team_pr.review_requests = vec![ReviewRequest::Team {
            team_slug: "platform".to_owned(),
            requested_at: Some(t0),
        }];
        reader.set_detail(team_pr.clone());

        let state_team = run_state(
            &reader,
            &store,
            &clock,
            StateRequest {
                pr_key: team_pr.key,
                role: Role::Reviewer,
                all: false,
                viewer: Viewer::new(""),
                maintainer_repos: Vec::new(),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("state resolves team viewer");
        assert!(
            state_team
                .news
                .contains(&PrNews::ReviewRequested { direct: false })
        );

        reader.set_auth_error(true);
        let state_auth = run_state(
            &reader,
            &store,
            &clock,
            StateRequest {
                pr_key: direct_pr.key,
                role: Role::Reviewer,
                all: false,
                viewer: Viewer::new(""),
                maintainer_repos: Vec::new(),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect_err("state auth required");
        assert_eq!(state_auth.exit_code(), 3);
        assert!(matches!(state_auth, FlowError::AuthRequired(_)));
    }

    /// Finding #9 (part 2): `watch` resolves viewer + teams via `GitHubReader::fetch_viewer()`
    /// when unset and propagates `AuthRequired` as exit code `3`.
    #[tokio::test(start_paused = true)]
    async fn watch_resolves_viewer_via_reader_and_propagates_auth_required_exit_3() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::with_teams(
            "aiko",
            vec!["platform".to_owned()],
        )));

        let mut watch_pr = make_pr("acme/api#203", "Mina", &sha('3'), t0);
        watch_pr.reviews.clear();
        watch_pr.review_requests = vec![ReviewRequest::Team {
            team_slug: "platform".to_owned(),
            requested_at: Some(t0),
        }];
        reader.set_detail(watch_pr.clone());

        let cancel = CancellationToken::new();
        let watch_handle = {
            let (reader, store, clock, cancel, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                cancel.clone(),
                watch_pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    WatchRequest {
                        pr_key,
                        role: Role::Reviewer,
                        watch_checks: false,
                        max_hours: Some(1),
                        viewer: Viewer::new(""),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };

        advance_and_settle(Duration::from_secs(65)).await;
        let watch_out = watch_handle
            .await
            .expect("join watch")
            .expect("watch detects team request");
        let WatchOutcome::News { news, .. } = watch_out else {
            assert!(matches!(watch_out, WatchOutcome::News { .. }));
            return;
        };
        assert!(news.contains(&PrNews::ReviewRequested { direct: false }));

        reader.set_auth_error(true);
        let watch_auth = run_watch(
            reader.as_ref(),
            &store,
            clock.as_ref(),
            &CancellationToken::new(),
            WatchRequest {
                pr_key: watch_pr.key,
                role: Role::Reviewer,
                watch_checks: false,
                max_hours: Some(1),
                viewer: Viewer::new(""),
                session_ctx: SessionContext::default(),
                timings: WatchTimings::default(),
            },
        )
        .await
        .expect_err("watch auth required");
        assert_eq!(watch_auth.exit_code(), 3);
        assert!(matches!(watch_auth, FlowError::AuthRequired(_)));
    }

    fn spawn_sqlite_write_lock_blocker(
        db_path: std::path::PathBuf,
    ) -> (
        Arc<tokio::sync::Notify>,
        Arc<tokio::sync::Notify>,
        std::thread::JoinHandle<()>,
    ) {
        let acquired = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let (acq_bg, rel_bg) = (Arc::clone(&acquired), Arc::clone(&release));
        let handle = std::thread::spawn(move || {
            let conn = rusqlite::Connection::open(&db_path).expect("open blocker conn");
            conn.execute_batch("BEGIN IMMEDIATE;").expect("write lock");
            acq_bg.notify_one();
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .expect("mini rt");
            rt.block_on(async {
                let _ = tokio::time::timeout(Duration::from_millis(500), rel_bg.notified()).await;
            });
            conn.execute_batch("ROLLBACK;").expect("release write lock");
        });
        (acquired, release, handle)
    }

    async fn seed_approved_hold(
        store: &SqliteStore,
        pr_key: &PrKey,
        head: &str,
        now: Timestamp,
    ) -> HoldRecord {
        let plan = parse_hold_plan_input(
            "impact = \"Deploys web-app\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\"\nsummary = \"Squash\"\n",
            Role::Author,
        )
        .expect("valid plan");
        let session = riposte_app::store::StoredSession {
            session_id: "sess-sqlite-cancel".to_owned(),
            pr_key: pr_key.clone(),
            provider: AgentProvider::Claude,
            role: Role::Author,
            finish_mode: riposte_core::agent::FinishMode::Hold,
            external_session_id: None,
            rex_block_id: None,
            activity: None,
            watching: false,
            terminal_prompt: None,
            stopped: false,
            launch_state: riposte_app::store::SessionLaunchState::Active,
            unexpected_exit_at: None,
            heartbeat_at: Some(now),
            state_changed_at: now,
            created_at: now,
            updated_at: now,
        };
        store.upsert_session(session).await.expect("upsert session");
        let hold = HoldRecord {
            id: "hold-contended-1".to_owned(),
            revision: 1,
            session_id: "sess-sqlite-cancel".to_owned(),
            pr_key: pr_key.clone(),
            head_sha: head.to_owned(),
            action_kind: plan.action_kind,
            review_lines: plan.review_lines,
            merge_plan: plan.merge_plan,
            impact: plan.impact,
            readiness_evidence: Some(riposte_core::agent::HoldReadinessEvidence {
                head_sha: head.to_owned(),
                checks_summary: "Required checks passing".to_owned(),
                checks_passing: true,
                checks_pending: false,
                approvers: vec!["Mina".to_owned()],
                unresolved_points: 0,
                mergeable_clean: true,
                mergeability: Some(Mergeability::Mergeable),
            }),
            state: HoldState::Open,
            verification: HoldVerification::Verified,
            created_at: now,
            heartbeat_at: Some(now),
        };
        let reg = store
            .upsert_hold_replacing_open(hold, now)
            .await
            .expect("register hold");
        let dec = store
            .decide_hold(
                HoldDecisionRequest {
                    hold_id: reg.id.clone(),
                    revision: reg.revision,
                    session_id: reg.session_id.clone(),
                    pr_key: pr_key.clone(),
                    head_sha: head.to_owned(),
                    decision: HoldDecision::Go,
                },
                ts(now.as_second() + 1),
            )
            .await
            .expect("approve hold");
        assert!(matches!(dec, HoldDecisionOutcome::Accepted(_)));
        reg
    }

    #[tokio::test]
    async fn confirm_hold_dispatchable_cancels_cleanly_under_sqlite_write_contention() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("contended-dispatch.db");
        let store = SqliteStore::open(&db_path).await.expect("open store");
        let now = ts(1_766_320_000);
        let head = sha('f');
        let pr_key = PrKey::parse("acme/web-app#195").expect("valid key");
        let reg = seed_approved_hold(&store, &pr_key, &head, now).await;

        let (lock_acquired, lock_release, blocker) = spawn_sqlite_write_lock_blocker(db_path);
        lock_acquired.notified().await;

        let cancel = CancellationToken::new();
        let (store_task, cancel_task, hold_id) = (store.clone(), cancel.clone(), reg.id.clone());
        let dispatch_handle = tokio::spawn(async move {
            store_task
                .confirm_hold_dispatchable(
                    hold_id,
                    reg.revision,
                    reg.session_id,
                    pr_key,
                    head,
                    None,
                    Some(cancel_task),
                    ts(now.as_second() + 2),
                )
                .await
        });

        tokio::time::sleep(Duration::from_millis(60)).await;
        cancel.cancel();
        lock_release.notify_one();
        blocker.join().expect("join blocker");

        assert_eq!(
            dispatch_handle.await.expect("join").expect("dispatch"),
            riposte_app::store::HoldDispatchOutcome::Cancelled
        );
        let stored = store
            .load_hold_with_meta(reg.id)
            .await
            .expect("load hold meta")
            .expect("hold exists");
        assert!(matches!(stored.record.state, HoldState::Gone { .. }));
        assert!(stored.dispatched_at.is_none());
    }

    async fn exhaust_rolling_budget(store: &SqliteStore, now: Timestamp) {
        let decision = store
            .reserve_graphql_points(now, 500, true, false)
            .await
            .expect("exhaust budget");
        let riposte_app::store::BudgetDecision::Reserved(reservation) = decision else {
            assert!(matches!(
                decision,
                riposte_app::store::BudgetDecision::Reserved(_)
            ));
            return;
        };
        store
            .reconcile_graphql_points(reservation.reservation_id, 500)
            .await
            .expect("reconcile 500");
    }

    #[tokio::test]
    async fn viewer_queries_respect_rolling_graphql_budget_cap() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("budget.db"))
            .await
            .expect("open store");
        let now = ts(1_766_320_000);
        let clock = TokioSyncedClock::new(now);
        let reader = FixtureReader::new(Viewer::with_teams("aiko", vec!["platform".to_owned()]));
        let pr = make_pr("acme/web-app#95", "jonas", &sha('b'), now);
        reader.set_detail(pr.clone());
        exhaust_rolling_budget(&store, now).await;

        let state_err = run_state(
            &reader,
            &store,
            &clock,
            StateRequest {
                pr_key: pr.key.clone(),
                role: Role::Reviewer,
                all: false,
                viewer: Viewer::new(""),
                maintainer_repos: Vec::new(),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect_err("budget capped with no cache");
        assert!(state_err.to_string().contains("budget"));
        assert_eq!(reader.viewer_calls(), 0);

        let mut cached_pr = pr.clone();
        cached_pr.reviews.clear();
        cached_pr.review_requests = vec![riposte_core::pull::ReviewRequest::Direct {
            login: "aiko".to_owned(),
            requested_at: Some(now),
        }];
        store
            .upsert_snapshot(riposte_app::store::StoredSnapshot {
                pr: cached_pr.clone(),
                overview_fingerprint: "fp-cached".to_owned(),
                updated_at: now,
                detail_refreshed_at: Some(now),
            })
            .await
            .expect("seed cached snapshot");
        let cached_report = run_state(
            &reader,
            &store,
            &clock,
            StateRequest {
                pr_key: cached_pr.key.clone(),
                role: Role::Reviewer,
                all: false,
                viewer: Viewer::new(""),
                maintainer_repos: Vec::new(),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("cached fallback succeeds");
        assert!(cached_report.from_cache);
        assert!(
            store
                .load_seen(cached_pr.key.clone(), Role::Reviewer)
                .await
                .expect("load seen")
                .is_none()
        );

        let later = ts(now.as_second() + 3_700);
        let later_clock = TokioSyncedClock::new(later);
        reader.set_detail(cached_pr.clone());
        let recovered = run_state(
            &reader,
            &store,
            &later_clock,
            StateRequest {
                pr_key: cached_pr.key,
                role: Role::Reviewer,
                all: false,
                viewer: Viewer::new(""),
                maintainer_repos: Vec::new(),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("recovered state");
        assert!(!recovered.from_cache);
        assert!(
            recovered
                .news
                .contains(&PrNews::ReviewRequested { direct: true })
        );
    }

    #[tokio::test]
    async fn viewer_failure_retains_reserved_graphql_points_including_offline_timeouts() {
        let dir2 = tempfile::tempdir().expect("tempdir2");
        let store2 = SqliteStore::open(dir2.path().join("budget-err.db"))
            .await
            .expect("open store2");
        let now = ts(1_766_320_000);
        let pr_key = PrKey::parse("acme/web-app#95").expect("valid key");
        let err_clock = TokioSyncedClock::new(now);

        let auth_reader = FixtureReader::new(Viewer::new("aiko"));
        auth_reader.set_auth_error(true);
        let _ = run_state(
            &auth_reader,
            &store2,
            &err_clock,
            StateRequest {
                pr_key: pr_key.clone(),
                role: Role::Reviewer,
                all: false,
                viewer: Viewer::new(""),
                maintainer_repos: Vec::new(),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect_err("auth error");
        assert_eq!(store2.graphql_budget_used(now).await.expect("rolling"), 2);

        // Offline/timeout/connection-reset errors can happen after GitHub consumed quota and must
        // also retain the 2-point reservation instead of refunding to 0.
        let offline_reader = FixtureReader::new(Viewer::new("aiko"));
        offline_reader.set_offline_error(true);
        let _ = run_state(
            &offline_reader,
            &store2,
            &err_clock,
            StateRequest {
                pr_key,
                role: Role::Reviewer,
                all: false,
                viewer: Viewer::new(""),
                maintainer_repos: Vec::new(),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect_err("offline error");
        assert_eq!(store2.graphql_budget_used(now).await.expect("rolling"), 4);
    }

    #[tokio::test]
    async fn watch_rejects_unrepresentable_max_hours_without_panicking() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("maxhours.db"))
            .await
            .expect("open store");
        let now = ts(1_766_320_000);
        let clock = TokioSyncedClock::new(now);
        let reader = FixtureReader::new(Viewer::new("aiko"));
        let pr_key = PrKey::parse("acme/web-app#95").expect("valid key");

        let err = run_watch(
            &reader,
            &store,
            &clock,
            &CancellationToken::new(),
            WatchRequest {
                pr_key,
                role: Role::Reviewer,
                watch_checks: false,
                max_hours: Some(u64::MAX),
                viewer: Viewer::new("aiko"),
                session_ctx: SessionContext::default(),
                timings: WatchTimings::default(),
            },
        )
        .await
        .expect_err("overflowing max_hours must return InvalidInput");
        assert_eq!(err.exit_code(), 2);
        assert!(matches!(err, FlowError::InvalidInput(_)));
        // Ensure no session row was created before validation failed.
        assert_eq!(store.load_sessions().await.expect("load sessions").len(), 0);
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn approval_hold_verifies_on_protected_branch_and_open_threads_while_catching_later_changes()
     {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let head = sha('e');
        let pr_key = PrKey::parse("acme/api#98").expect("key");

        // Reproduce the exact reviewer `/attack` round-2 state:
        // - Teammate PR on a protected branch (`Mergeability::Blocked`, 0 approvals, checks passing)
        // - Reviewer's own 2 review threads are STILL open (about to be resolved upon approval)
        // - Reviewer's earlier `ChangesRequested` review is still effective on GitHub
        let mut pr = make_pr("acme/api#98", "Mina", &head, t0);
        pr.mergeability = Mergeability::Blocked;
        pr.required_approvals = 1;
        pr.reviews = vec![Review {
            author: "jonas".to_owned(),
            verdict: ReviewVerdict::ChangesRequested,
            submitted_at: ts(t0.as_second() - 1_200),
            is_bot: false,
            commit_sha: Some(sha('1')),
        }];
        pr.resolved_threads = 1;
        pr.total_threads = 2;
        pr.review_threads = vec![
            riposte_core::pull::ReviewThreadSummary {
                id: Some("PRRT_1".to_owned()),
                is_resolved: false,
                author: Some("jonas".to_owned()),
            },
            riposte_core::pull::ReviewThreadSummary {
                id: Some("PRRT_2".to_owned()),
                is_resolved: true,
                author: Some("jonas".to_owned()),
            },
        ];

        let make_approve_hold = |id: &str, sess: &str| HoldRecord {
            id: id.to_owned(),
            revision: 1,
            session_id: sess.to_owned(),
            pr_key: pr_key.clone(),
            head_sha: head.clone(),
            action_kind: HoldActionKind::Approve,
            review_lines: vec!["Both points are fixed and CI is green.".to_owned()],
            merge_plan: None,
            impact: Some("Posts your approval without merging.".to_owned()),
            readiness_evidence: None,
            state: HoldState::Open,
            verification: HoldVerification::CacheLag,
            created_at: t0,
            heartbeat_at: Some(t0),
        };

        // 1. Approve hold MUST verify cleanly (neither `MissingEvidence` nor spurious `ReviewsChanged`),
        //    retaining truthful mergeability evidence (`mergeable_clean = false, mergeability = Blocked`).
        let approve_hold = store
            .upsert_hold_replacing_open(make_approve_hold("h-app-open", "sess-app-1"), t0)
            .await
            .expect("insert approve hold");
        assert_eq!(
            verify_once(
                &store,
                &approve_hold,
                ts(t0.as_second() + 1),
                detail_res(pr.clone()),
            )
            .await,
            HoldVerification::Verified
        );
        let stored_verified = store
            .load_hold("h-app-open".to_owned())
            .await
            .expect("load")
            .expect("present");
        assert!(stored_verified.can_accept_go("h-app-open", 1, "sess-app-1", &head));
        let ev = stored_verified
            .readiness_evidence
            .as_ref()
            .expect("evidence");
        assert_eq!(ev.unresolved_points, 1);
        assert!(!ev.mergeable_clean);
        assert_eq!(ev.mergeability, Some(Mergeability::Blocked));

        // 2. Repeating verification against the SAME unchanged PR stays `Verified`.
        assert_eq!(
            verify_once(
                &store,
                &approve_hold,
                ts(t0.as_second() + 2),
                detail_res(pr.clone()),
            )
            .await,
            HoldVerification::Verified
        );

        // 3a. Same-count thread swap (resolve PRRT_1 and reopen PRRT_2: totals stay 2/1/1) MUST
        //     supersede as `ReviewsChanged` even after recovering through `Offline` and `MissingEvidence`!
        assert_eq!(
            verify_once(
                &store,
                &approve_hold,
                ts(t0.as_second() + 3),
                HoldReadResult::Offline,
            )
            .await,
            HoldVerification::Offline
        );
        let mut pr_trunc = pr.clone();
        pr_trunc.threads_truncated = true;
        assert_eq!(
            verify_once(
                &store,
                &approve_hold,
                ts(t0.as_second() + 4),
                detail_res(pr_trunc),
            )
            .await,
            HoldVerification::MissingEvidence
        );
        let mut pr_swapped_threads = pr.clone();
        pr_swapped_threads.review_threads[0].is_resolved = true;
        pr_swapped_threads.review_threads[1].is_resolved = false;
        assert_eq!(
            verify_once(
                &store,
                &approve_hold,
                ts(t0.as_second() + 5),
                detail_res(pr_swapped_threads),
            )
            .await,
            HoldVerification::Superseded {
                reason: StaleReason::ReviewsChanged,
            }
        );

        // 3b. Author-submitted review added after verification MUST supersede as `ReviewsChanged`.
        let h_author_rev = store
            .upsert_hold_replacing_open(make_approve_hold("h-app-authrev", "sess-app-ar"), t0)
            .await
            .expect("insert author-review hold");
        assert_eq!(
            verify_once(
                &store,
                &h_author_rev,
                ts(t0.as_second() + 1),
                detail_res(pr.clone()),
            )
            .await,
            HoldVerification::Verified
        );
        let mut pr_author_commented = pr.clone();
        pr_author_commented.reviews.push(Review {
            author: "Mina".to_owned(),
            verdict: ReviewVerdict::Commented,
            submitted_at: ts(t0.as_second() + 10),
            is_bot: false,
            commit_sha: Some(head.clone()),
        });
        assert_eq!(
            verify_once(
                &store,
                &h_author_rev,
                ts(t0.as_second() + 2),
                detail_res(pr_author_commented),
            )
            .await,
            HoldVerification::Superseded {
                reason: StaleReason::ReviewsChanged,
            }
        );

        // 4. Approve hold also verifies on `Behind` branches, `Blocked` branches with prior
        //    approval (CODEOWNERS/extra approval), and aggregate `CHANGES_REQUESTED`, while
        //    failing closed as `MissingEvidence` when thread evidence is truncated.
        let mut pr_behind = pr.clone();
        pr_behind.mergeability = Mergeability::Behind;
        let h_behind = store
            .upsert_hold_replacing_open(make_approve_hold("h-app-behind", "sess-app-2"), t0)
            .await
            .expect("insert behind hold");
        assert_eq!(
            verify_once(
                &store,
                &h_behind,
                ts(t0.as_second() + 1),
                detail_res(pr_behind),
            )
            .await,
            HoldVerification::Verified
        );

        let mut pr_codeowners_blocked = pr.clone();
        pr_codeowners_blocked.reviews.push(Review {
            author: "Aiko".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: ts(t0.as_second() - 300),
            is_bot: false,
            commit_sha: Some(head.clone()),
        });
        let h_codeowners = store
            .upsert_hold_replacing_open(make_approve_hold("h-app-co", "sess-app-3"), t0)
            .await
            .expect("insert codeowners hold");
        assert_eq!(
            verify_once(
                &store,
                &h_codeowners,
                ts(t0.as_second() + 1),
                detail_res(pr_codeowners_blocked),
            )
            .await,
            HoldVerification::Verified
        );

        let mut pr_incomplete_threads = pr.clone();
        pr_incomplete_threads.threads_truncated = true;
        let h_incomplete = store
            .upsert_hold_replacing_open(make_approve_hold("h-app-inc", "sess-app-inc"), t0)
            .await
            .expect("insert incomplete hold");
        assert_eq!(
            verify_once(
                &store,
                &h_incomplete,
                ts(t0.as_second() + 1),
                detail_res(pr_incomplete_threads),
            )
            .await,
            HoldVerification::MissingEvidence
        );

        // 5. Merge and ApproveAndMerge holds remain strictly fail-closed on open threads, Behind,
        //    aggregate CHANGES_REQUESTED, 2+ missing approvals, and Blocked branches (unrelated
        //    or unproven repository rules).
        let h_merge_blocked = store
            .upsert_hold_replacing_open(
                make_merge_hold("h-merge-open", "sess-merge-1", pr_key.clone(), &head, t0),
                t0,
            )
            .await
            .expect("insert merge hold");
        assert_eq!(
            verify_once(
                &store,
                &h_merge_blocked,
                ts(t0.as_second() + 1),
                detail_res(pr.clone()),
            )
            .await,
            HoldVerification::Superseded {
                reason: StaleReason::ReviewsChanged,
            }
        );

        let make_fleche_hold = |id: &str, sess: &str| {
            let mut h = make_approve_hold(id, sess);
            h.action_kind = HoldActionKind::ApproveAndMerge;
            h.merge_plan = Some(MergePlan {
                method: MergeMethod::Squash,
                base_branch: "main".to_owned(),
                summary: Some("Squash package update".to_owned()),
            });
            h
        };

        // 5a. Two missing approvals on BLOCKED branch -> rejected as ReviewsChanged.
        let mut pr_two_missing = make_pr("acme/api#98", "renovate[bot]", &head, t0);
        pr_two_missing.author_is_bot = true;
        pr_two_missing.mergeability = Mergeability::Blocked;
        pr_two_missing.review_decision = Some(riposte_core::pull::ReviewDecision::ReviewRequired);
        pr_two_missing.required_approvals = 2;
        pr_two_missing.reviews.clear();
        let h_fleche_2 = store
            .upsert_hold_replacing_open(make_fleche_hold("h-fleche-2", "sess-fl-2"), t0)
            .await
            .expect("insert fleche 2");
        assert_eq!(
            verify_once(
                &store,
                &h_fleche_2,
                ts(t0.as_second() + 1),
                detail_res(pr_two_missing),
            )
            .await,
            HoldVerification::Superseded {
                reason: StaleReason::ReviewsChanged,
            }
        );

        // 5b. BLOCKED branch with 1 missing approval or unrelated repo rules (no explicit proof
        //     that a single approval satisfies all rulesets) -> rejected fail-closed as PlanChanged.
        let mut pr_unrelated_block = make_pr("acme/api#98", "renovate[bot]", &head, t0);
        pr_unrelated_block.author_is_bot = true;
        pr_unrelated_block.mergeability = Mergeability::Blocked;
        pr_unrelated_block.review_decision = None;
        pr_unrelated_block.required_approvals = 1;
        pr_unrelated_block.reviews.clear();
        let h_fleche_blk = store
            .upsert_hold_replacing_open(make_fleche_hold("h-fleche-blk", "sess-fl-blk"), t0)
            .await
            .expect("insert fleche blk");
        assert_eq!(
            verify_once(
                &store,
                &h_fleche_blk,
                ts(t0.as_second() + 1),
                detail_res(pr_unrelated_block),
            )
            .await,
            HoldVerification::Superseded {
                reason: StaleReason::PlanChanged,
            }
        );

        // 5c. Aggregate GitHub `reviewDecision = CHANGES_REQUESTED` with faithful `CLEAN`
        //     (`Mergeability::Mergeable`) and no individual ChangesRequested review: ApproveAndMerge
        //     and Merge BOTH reject as ReviewsChanged, while Approve verifies and detects a
        //     subsequent real `Mergeable -> Blocked` transition as `PlanChanged`!
        let mut pr_agg_cr = make_pr("acme/api#98", "renovate[bot]", &head, t0);
        pr_agg_cr.author_is_bot = true;
        pr_agg_cr.mergeability = Mergeability::Mergeable;
        pr_agg_cr.review_decision = Some(riposte_core::pull::ReviewDecision::ChangesRequested);
        pr_agg_cr.required_approvals = 1;
        pr_agg_cr.reviews.clear();
        let h_fleche_cr = store
            .upsert_hold_replacing_open(make_fleche_hold("h-fleche-cr", "sess-fl-cr"), t0)
            .await
            .expect("insert fleche cr");
        assert_eq!(
            verify_once(
                &store,
                &h_fleche_cr,
                ts(t0.as_second() + 1),
                detail_res(pr_agg_cr.clone()),
            )
            .await,
            HoldVerification::Superseded {
                reason: StaleReason::ReviewsChanged,
            }
        );
        let h_merge_cr = store
            .upsert_hold_replacing_open(
                make_merge_hold("h-merge-cr", "sess-m-cr", pr_key.clone(), &head, t0),
                t0,
            )
            .await
            .expect("insert merge cr");
        assert_eq!(
            verify_once(
                &store,
                &h_merge_cr,
                ts(t0.as_second() + 1),
                detail_res(pr_agg_cr.clone()),
            )
            .await,
            HoldVerification::Superseded {
                reason: StaleReason::ReviewsChanged,
            }
        );
        let h_app_cr = store
            .upsert_hold_replacing_open(make_approve_hold("h-app-cr", "sess-app-cr"), t0)
            .await
            .expect("insert approve cr");
        assert_eq!(
            verify_once(
                &store,
                &h_app_cr,
                ts(t0.as_second() + 1),
                detail_res(pr_agg_cr.clone()),
            )
            .await,
            HoldVerification::Verified
        );
        let mut pr_agg_cr_now_blocked = pr_agg_cr;
        pr_agg_cr_now_blocked.mergeability = Mergeability::Blocked;
        assert_eq!(
            verify_once(
                &store,
                &h_app_cr,
                ts(t0.as_second() + 2),
                detail_res(pr_agg_cr_now_blocked),
            )
            .await,
            HoldVerification::Superseded {
                reason: StaleReason::PlanChanged,
            }
        );

        // 5d. Truncated or missing live review history (`reviews_truncated = true`) MUST fail
        //     closed as `MissingEvidence` on `ApproveAndMerge`, `Merge`, and `Approve`.
        let mut pr_missing_revs = make_pr("acme/api#98", "renovate[bot]", &head, t0);
        pr_missing_revs.author_is_bot = true;
        pr_missing_revs.mergeability = Mergeability::Mergeable;
        pr_missing_revs.required_approvals = 1;
        pr_missing_revs.reviews.clear();
        pr_missing_revs.reviews_truncated = true;
        let h_fl_trunc_rev = store
            .upsert_hold_replacing_open(make_fleche_hold("h-fl-trev", "sess-fl-trev"), t0)
            .await
            .expect("insert fleche trunc rev");
        assert_eq!(
            verify_once(
                &store,
                &h_fl_trunc_rev,
                ts(t0.as_second() + 1),
                detail_res(pr_missing_revs),
            )
            .await,
            HoldVerification::MissingEvidence
        );

        // 5e. Clean Mergeable PR with 0 open threads and no change requests -> ApproveAndMerge
        //     verifies cleanly with truthful `mergeable_clean = true, mergeability = Mergeable`.
        let mut pr_clean = make_pr("acme/api#98", "renovate[bot]", &head, t0);
        pr_clean.author_is_bot = true;
        pr_clean.mergeability = Mergeability::Mergeable;
        pr_clean.required_approvals = 0;
        pr_clean.reviews.clear();
        let h_fleche_ok = store
            .upsert_hold_replacing_open(make_fleche_hold("h-fleche-ok", "sess-fl-ok"), t0)
            .await
            .expect("insert fleche ok");
        assert_eq!(
            verify_once(
                &store,
                &h_fleche_ok,
                ts(t0.as_second() + 1),
                detail_res(pr_clean),
            )
            .await,
            HoldVerification::Verified
        );
        let stored_fl = store
            .load_hold("h-fleche-ok".to_owned())
            .await
            .expect("load")
            .expect("present");
        let fl_ev = stored_fl.readiness_evidence.as_ref().expect("ev");
        assert!(fl_ev.mergeable_clean);
        assert_eq!(fl_ev.mergeability, Some(Mergeability::Mergeable));
    }

    #[tokio::test]
    async fn history_condenses_comment_only_review_bursts_and_labels_inline_comments() {
        let (_dir, store) = open_temp_store().await;
        let now: Timestamp = "2026-12-22T17:08:00Z".parse().expect("ts");
        let clock = TokioSyncedClock::new(now);
        let reader = FixtureReader::new(Viewer::new("jonas"));
        let head = sha('9');
        let comment_review = |id: &str, at: &str, author: &str, points_raised: u32| PrEvent {
            id: id.to_owned(),
            at: at.parse().expect("ts"),
            kind: PrEventKind::ReviewSubmitted {
                author: author.to_owned(),
                verdict: ReviewVerdict::Commented,
                is_bot: false,
                points_raised,
            },
        };
        let mut pr = make_pr("acme/web-app#95", "jonas", &head, now);
        pr.timeline = vec![
            comment_review("c-1", "2026-12-22T16:55:02Z", "Mina", 1),
            comment_review("c-2", "2026-12-22T16:55:10Z", "Mina", 1),
            comment_review("c-3", "2026-12-22T16:55:18Z", "Mina", 1),
            comment_review("c-4", "2026-12-22T16:55:25Z", "Mina", 1),
            PrEvent {
                id: "p-1".to_owned(),
                at: "2026-12-22T17:03:00Z".parse().expect("ts"),
                kind: PrEventKind::CommitPushed {
                    sha: head.clone(),
                    author: "jonas".to_owned(),
                },
            },
            comment_review("c-5", "2026-12-22T17:04:00Z", "Aiko", 1),
            comment_review("c-6", "2026-12-22T17:05:00Z", "Jonas", 0),
        ];
        reader.set_detail(pr.clone());

        let report = run_history(
            &reader,
            &store,
            &clock,
            HistoryRequest {
                pr_key: pr.key,
                role: Some(Role::Author),
                calendar: WorkingCalendar::default_in(TimeZone::UTC),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("run history");

        assert_eq!(report.summary.rounds, 1);
        let text = format_history_report(&report);
        assert!(
            text.contains("16:55  Mina left 4 comments"),
            "expected condensed burst entry:\n{text}"
        );
        assert!(
            !text.contains("Reviewed by Mina"),
            "comment-only burst must not render as reviewed:\n{text}"
        );
        assert!(
            text.contains("17:04  Aiko left 1 comment"),
            "expected isolated single comment:\n{text}"
        );
        assert!(
            text.contains("17:05  Reviewed by Jonas"),
            "expected zero-comment review summary to stay reviewed:\n{text}"
        );
    }

    fn decode_zero_ci_pr_detail(
        pr_key: &PrKey,
        head: &str,
        status_check_rollup: &serde_json::Value,
        merge_state_status: &str,
    ) -> PullRequest {
        let keys = vec![pr_key.clone()];
        let payload = serde_json::json!({
            "data": {
                "rateLimit": { "cost": 1, "remaining": 4950, "resetAt": "2026-12-23T13:00:00Z" },
                "pr0": {
                    "defaultBranchRef": { "name": "main" },
                    "pullRequest": {
                        "number": pr_key.number(),
                        "title": "API-402 Fix summary test categories",
                        "state": "OPEN",
                        "isDraft": false,
                        "createdAt": "2026-12-23T10:00:00Z",
                        "updatedAt": "2026-12-23T10:05:00Z",
                        "mergedAt": null,
                        "baseRefName": "main",
                        "baseRef": { "branchProtectionRule": null },
                        "headRefOid": head,
                        "mergeable": "MERGEABLE",
                        "mergeStateStatus": merge_state_status,
                        "reviewDecision": "REVIEW_REQUIRED",
                        "author": { "__typename": "User", "login": "Mina" },
                        "commits": {
                            "nodes": [{
                                "commit": {
                                    "committedDate": "2026-12-23T10:05:00Z",
                                    "statusCheckRollup": status_check_rollup
                                }
                            }]
                        },
                        "reviews": {
                            "pageInfo": { "hasPreviousPage": false },
                            "nodes": []
                        },
                        "reviewRequests": {
                            "totalCount": 1,
                            "pageInfo": { "hasNextPage": false },
                            "nodes": [{
                                "requestedReviewer": { "__typename": "Team", "slug": "api-qa" }
                            }]
                        },
                        "reviewThreads": {
                            "totalCount": 0,
                            "pageInfo": { "hasNextPage": false },
                            "nodes": []
                        },
                        "timelineItems": { "nodes": [] }
                    }
                }
            }
        });
        parse_details_payload(&payload, &keys)
            .expect("decode detail")
            .pull_requests
            .into_iter()
            .next()
            .expect("single PR")
    }

    #[tokio::test]
    async fn approve_hold_verifies_on_null_status_check_rollup_and_catches_late_checks() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_485_200);
        let head = sha('a');
        let pr_key = PrKey::parse("acme/api#118").expect("key");

        let pr_no_ci =
            decode_zero_ci_pr_detail(&pr_key, &head, &serde_json::Value::Null, "BLOCKED");
        assert_eq!(pr_no_ci.checks, Some(Vec::new()));
        assert_eq!(pr_no_ci.mergeability, Mergeability::Blocked);

        let approve_hold = store
            .upsert_hold_replacing_open(
                HoldRecord {
                    id: "h-no-ci-approve".to_owned(),
                    revision: 1,
                    session_id: "sess-no-ci-1".to_owned(),
                    pr_key: pr_key.clone(),
                    head_sha: head.clone(),
                    action_kind: HoldActionKind::Approve,
                    review_lines: vec!["Verified locally; ready to approve.".to_owned()],
                    merge_plan: None,
                    impact: Some("Posts your approving review on acme/api#118.".to_owned()),
                    readiness_evidence: None,
                    state: HoldState::Open,
                    verification: HoldVerification::CacheLag,
                    created_at: t0,
                    heartbeat_at: Some(t0),
                },
                t0,
            )
            .await
            .expect("insert approve hold");

        assert_eq!(
            verify_once(
                &store,
                &approve_hold,
                ts(t0.as_second() + 1),
                detail_res(pr_no_ci),
            )
            .await,
            HoldVerification::Verified
        );
        let stored_verified = store
            .load_hold("h-no-ci-approve".to_owned())
            .await
            .expect("load")
            .expect("present");
        assert!(stored_verified.can_accept_go("h-no-ci-approve", 1, "sess-no-ci-1", &head));
        let ev = stored_verified
            .readiness_evidence
            .as_ref()
            .expect("readiness evidence");
        assert_eq!(ev.checks_summary, "No required checks");
        assert!(ev.checks_passing);
        assert_eq!(ev.mergeability, Some(Mergeability::Blocked));

        // Late-arriving check permanently supersedes the verified Approve hold as `ChecksChanged`.
        let pr_late_check = decode_zero_ci_pr_detail(
            &pr_key,
            &head,
            &serde_json::json!({
                "state": "FAILURE",
                "contexts": {
                    "totalCount": 1,
                    "pageInfo": { "hasNextPage": false },
                    "nodes": [{
                        "__typename": "CheckRun",
                        "name": "ci/e2e",
                        "status": "COMPLETED",
                        "conclusion": "FAILURE",
                        "isRequired": false
                    }]
                }
            }),
            "BLOCKED",
        );
        assert_eq!(
            verify_once(
                &store,
                &approve_hold,
                ts(t0.as_second() + 2),
                detail_res(pr_late_check),
            )
            .await,
            HoldVerification::Superseded {
                reason: StaleReason::ChecksChanged,
            }
        );
    }

    #[tokio::test]
    async fn merge_holds_stay_fail_closed_on_blocked_null_status_check_rollup() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_485_200);
        let head = sha('a');
        let pr_key = PrKey::parse("acme/api#118").expect("key");
        let pr_no_ci =
            decode_zero_ci_pr_detail(&pr_key, &head, &serde_json::Value::Null, "BLOCKED");

        let merge_hold = store
            .upsert_hold_replacing_open(
                make_merge_hold("h-no-ci-merge", "sess-no-ci-m", pr_key.clone(), &head, t0),
                t0,
            )
            .await
            .expect("insert merge hold");
        assert_eq!(
            verify_once(
                &store,
                &merge_hold,
                ts(t0.as_second() + 1),
                detail_res(pr_no_ci.clone()),
            )
            .await,
            HoldVerification::Superseded {
                reason: StaleReason::ReviewsChanged,
            }
        );

        let fleche_hold = store
            .upsert_hold_replacing_open(
                HoldRecord {
                    id: "h-no-ci-fleche".to_owned(),
                    revision: 1,
                    session_id: "sess-no-ci-f".to_owned(),
                    pr_key,
                    head_sha: head,
                    action_kind: HoldActionKind::ApproveAndMerge,
                    review_lines: vec!["Looks good.".to_owned()],
                    merge_plan: Some(MergePlan {
                        method: MergeMethod::Squash,
                        base_branch: "main".to_owned(),
                        summary: Some("Squash into main".to_owned()),
                    }),
                    impact: None,
                    readiness_evidence: None,
                    state: HoldState::Open,
                    verification: HoldVerification::CacheLag,
                    created_at: t0,
                    heartbeat_at: Some(t0),
                },
                t0,
            )
            .await
            .expect("insert fleche hold");
        assert_eq!(
            verify_once(
                &store,
                &fleche_hold,
                ts(t0.as_second() + 1),
                detail_res(pr_no_ci),
            )
            .await,
            HoldVerification::Superseded {
                reason: StaleReason::PlanChanged,
            }
        );
    }

    #[tokio::test(start_paused = true)]
    async fn run_hold_emits_go_for_approve_hold_on_null_status_check_rollup() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_485_200);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let head = sha('a');
        let pr_key = PrKey::parse("acme/api#118").expect("key");
        let pr = decode_zero_ci_pr_detail(&pr_key, &head, &serde_json::Value::Null, "BLOCKED");
        reader.set_detail(pr);

        let plan = parse_hold_plan_input(
            "action = \"approve\"\nimpact = \"Posts your approving review.\"\nreview_lines = [\"Verified locally; looks good.\"]\n",
            Role::Reviewer,
        )
        .expect("valid approve plan");

        let cancel = CancellationToken::new();
        let hold_handle = {
            let (reader, store, clock, cancel, pr_key, head) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                cancel.clone(),
                pr_key.clone(),
                head.clone(),
            );
            tokio::spawn(async move {
                run_hold(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    HoldRequest {
                        pr_key,
                        role: Role::Reviewer,
                        head_sha: head,
                        plan,
                        maintainer_repos: Vec::new(),
                        session_ctx: SessionContext {
                            provider: Some(AgentProvider::Claude),
                            session_id: Some("sess-no-ci-go".to_owned()),
                            ..SessionContext::default()
                        },
                    },
                )
                .await
            })
        };

        let hold = wait_for_open_verified_hold(&store).await;
        assert_eq!(
            hold.readiness_evidence
                .as_ref()
                .map(|e| e.checks_summary.as_str()),
            Some("No required checks")
        );

        let decided = store
            .decide_hold(
                HoldDecisionRequest {
                    hold_id: hold.id,
                    revision: hold.revision,
                    session_id: hold.session_id,
                    pr_key: hold.pr_key,
                    head_sha: head.clone(),
                    decision: HoldDecision::Go,
                },
                clock.now(),
            )
            .await
            .expect("decide go");
        assert!(matches!(decided, HoldDecisionOutcome::Accepted(_)));

        advance_and_settle(Duration::from_secs(2)).await;
        let outcome = hold_handle.await.expect("join").expect("exits GO");
        assert_eq!(format_hold_outcome(&outcome), format!("GO {head}\n"));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn verify_hold_waits_for_unstable_pending_optional_checks_and_supersedes_on_failure() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_490_000);
        let head = sha('b');
        let pr_key = PrKey::parse("acme/web-app#95").expect("key");

        // Merge holds wait as MissingEvidence on UNSTABLE pending optional checks, verify once
        // green, supersede if checks regress after verification, and supersede immediately on fail.
        let hold = make_merge_hold(
            "hold-opt-pending",
            "sess-opt-pending",
            pr_key.clone(),
            &head,
            t0,
        );
        let saved = store
            .upsert_hold_replacing_open(hold, t0)
            .await
            .expect("upsert");

        // 1. Live GitHub shape: UNSTABLE with 1 passing + 1 IN_PROGRESS optional checks.
        let approval = Review {
            author: "Aiko".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: ts(t0.as_second() - 60),
            is_bot: false,
            commit_sha: Some(head.clone()),
        };
        let mut pr_pending = make_pr("acme/web-app#95", "Mina", &head, t0);
        pr_pending.reviews = vec![approval.clone()];
        pr_pending.mergeability = Mergeability::Unstable;
        pr_pending.checks = Some(vec![
            CheckStatus::optional("links", CheckConclusion::Passing),
            CheckStatus::optional("e2e", CheckConclusion::Pending),
        ]);
        let seq1 = store.allocate_refresh_seq().await.expect("seq1");
        let res1 = verify_hold_revision(
            &store,
            &saved,
            HoldReadObservation {
                refresh_seq: seq1,
                read_started_at: ts(t0.as_second() + 5),
                is_cached: false,
                result: HoldReadResult::Detail(Some(Box::new(pr_pending.clone()))),
            },
            None,
            ts(t0.as_second() + 5),
        )
        .await
        .expect("verify pending");
        assert_eq!(res1.verification, HoldVerification::MissingEvidence);

        // 2. Optional check finishes green -> Clean/Mergeable -> transitions cleanly to Verified!
        let mut pr_clean = pr_pending.clone();
        pr_clean.mergeability = Mergeability::Mergeable;
        pr_clean.checks = Some(vec![
            CheckStatus::optional("links", CheckConclusion::Passing),
            CheckStatus::optional("e2e", CheckConclusion::Passing),
        ]);
        let seq2 = store.allocate_refresh_seq().await.expect("seq2");
        let res2 = verify_hold_revision(
            &store,
            &saved,
            HoldReadObservation {
                refresh_seq: seq2,
                read_started_at: ts(t0.as_second() + 20),
                is_cached: false,
                result: HoldReadResult::Detail(Some(Box::new(pr_clean))),
            },
            None,
            ts(t0.as_second() + 20),
        )
        .await
        .expect("verify clean");
        assert_eq!(res2.verification, HoldVerification::Verified);

        // 3. After verification, transitioning back to UNSTABLE (even pending) supersedes!
        let seq3 = store.allocate_refresh_seq().await.expect("seq3");
        let res3 = verify_hold_revision(
            &store,
            &saved,
            HoldReadObservation {
                refresh_seq: seq3,
                read_started_at: ts(t0.as_second() + 25),
                is_cached: false,
                result: HoldReadResult::Detail(Some(Box::new(pr_pending))),
            },
            None,
            ts(t0.as_second() + 25),
        )
        .await
        .expect("supersede after verified");
        assert_eq!(
            res3.verification,
            HoldVerification::Superseded {
                reason: StaleReason::ChecksChanged,
            }
        );

        // 4. Separate unverified hold seeing an actual failing optional check supersedes at once.
        let mut hold2 = saved.clone();
        hold2.id = "hold-opt-fail".to_owned();
        hold2.session_id = "sess-opt-fail".to_owned();
        let saved2 = store
            .upsert_hold_replacing_open(hold2, ts(t0.as_second() + 30))
            .await
            .expect("upsert2");
        let mut pr_failing = make_pr("acme/web-app#95", "Mina", &head, t0);
        pr_failing.reviews = vec![approval];
        pr_failing.mergeability = Mergeability::Unstable;
        pr_failing.checks = Some(vec![
            CheckStatus::optional("links", CheckConclusion::Passing),
            CheckStatus::optional("e2e", CheckConclusion::Failing),
        ]);
        let seq4 = store.allocate_refresh_seq().await.expect("seq4");
        let res4 = verify_hold_revision(
            &store,
            &saved2,
            HoldReadObservation {
                refresh_seq: seq4,
                read_started_at: ts(t0.as_second() + 35),
                is_cached: false,
                result: HoldReadResult::Detail(Some(Box::new(pr_failing))),
            },
            None,
            ts(t0.as_second() + 35),
        )
        .await
        .expect("verify failing");
        assert_eq!(
            res4.verification,
            HoldVerification::Superseded {
                reason: StaleReason::ChecksChanged,
            }
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn approve_hold_verifies_while_ci_checks_are_in_progress_and_catches_failures() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_492_000);
        let head = sha('d');
        let pr_key = PrKey::parse("acme/web-app#95").expect("key");

        let make_approve = |id: &str, sess: &str| HoldRecord {
            id: id.to_owned(),
            revision: 1,
            session_id: sess.to_owned(),
            pr_key: pr_key.clone(),
            head_sha: head.clone(),
            action_kind: HoldActionKind::Approve,
            review_lines: vec!["Reviewed locally and specs pass.".to_owned()],
            merge_plan: None,
            impact: Some("Posts your approving review without merging.".to_owned()),
            readiness_evidence: None,
            state: HoldState::Open,
            verification: HoldVerification::CacheLag,
            created_at: t0,
            heartbeat_at: Some(t0),
        };

        // 1. Required checks still running on a BLOCKED branch -> Approve verifies immediately!
        let hold_req = store
            .upsert_hold_replacing_open(make_approve("h-app-req-pend", "s-req-pend"), t0)
            .await
            .expect("upsert req");
        let mut pr_req_pending = make_pr("acme/web-app#95", "Mina", &head, t0);
        pr_req_pending.mergeability = Mergeability::Blocked;
        pr_req_pending.checks = Some(vec![
            CheckStatus::required("build", CheckConclusion::Passing),
            CheckStatus::required("test", CheckConclusion::Pending),
        ]);
        let seq1 = store.allocate_refresh_seq().await.expect("seq1");
        let res1 = verify_hold_revision(
            &store,
            &hold_req,
            HoldReadObservation {
                refresh_seq: seq1,
                read_started_at: ts(t0.as_second() + 1),
                is_cached: false,
                result: HoldReadResult::Detail(Some(Box::new(pr_req_pending.clone()))),
            },
            None,
            ts(t0.as_second() + 1),
        )
        .await
        .expect("verify req pending");
        assert_eq!(res1.verification, HoldVerification::Verified);
        let ev1 = res1.readiness_evidence.as_ref().expect("evidence");
        assert!(!ev1.checks_passing);
        assert!(ev1.checks_pending);
        assert_eq!(ev1.checks_summary, "Required checks running (1 pending)");
        let loaded = store
            .load_hold("h-app-req-pend".to_owned())
            .await
            .expect("load")
            .expect("present");
        assert!(loaded.can_accept_go("h-app-req-pend", 1, "s-req-pend", &head));

        // 2. Pending required check finishes green and branch clears to Mergeable -> stays Verified!
        let mut pr_req_passed = pr_req_pending.clone();
        pr_req_passed.mergeability = Mergeability::Mergeable;
        pr_req_passed.checks = Some(vec![
            CheckStatus::required("build", CheckConclusion::Passing),
            CheckStatus::required("test", CheckConclusion::Passing),
        ]);
        let seq2 = store.allocate_refresh_seq().await.expect("seq2");
        let res2 = verify_hold_revision(
            &store,
            &hold_req,
            HoldReadObservation {
                refresh_seq: seq2,
                read_started_at: ts(t0.as_second() + 5),
                is_cached: false,
                result: HoldReadResult::Detail(Some(Box::new(pr_req_passed))),
            },
            None,
            ts(t0.as_second() + 5),
        )
        .await
        .expect("verify req passed");
        assert_eq!(res2.verification, HoldVerification::Verified);
        let ev2 = res2.readiness_evidence.as_ref().expect("ev2");
        assert!(ev2.checks_passing);
        assert!(!ev2.checks_pending);
        assert_eq!(ev2.checks_summary, "Required checks passing");

        // 3. Pending required check instead FAILS -> permanently supersedes as ChecksChanged!
        let hold_fail = store
            .upsert_hold_replacing_open(make_approve("h-app-req-fail", "s-req-fail"), t0)
            .await
            .expect("upsert fail");
        let seq3 = store.allocate_refresh_seq().await.expect("seq3");
        assert_eq!(
            verify_hold_revision(
                &store,
                &hold_fail,
                HoldReadObservation {
                    refresh_seq: seq3,
                    read_started_at: ts(t0.as_second() + 1),
                    is_cached: false,
                    result: HoldReadResult::Detail(Some(Box::new(pr_req_pending.clone()))),
                },
                None,
                ts(t0.as_second() + 1),
            )
            .await
            .expect("verify")
            .verification,
            HoldVerification::Verified
        );
        let mut pr_req_failed = pr_req_pending;
        pr_req_failed.checks = Some(vec![
            CheckStatus::required("build", CheckConclusion::Passing),
            CheckStatus::required("test", CheckConclusion::Failing),
        ]);
        let seq4 = store.allocate_refresh_seq().await.expect("seq4");
        assert_eq!(
            verify_hold_revision(
                &store,
                &hold_fail,
                HoldReadObservation {
                    refresh_seq: seq4,
                    read_started_at: ts(t0.as_second() + 6),
                    is_cached: false,
                    result: HoldReadResult::Detail(Some(Box::new(pr_req_failed))),
                },
                None,
                ts(t0.as_second() + 6),
            )
            .await
            .expect("verify failed")
            .verification,
            HoldVerification::Superseded {
                reason: StaleReason::ChecksChanged,
            }
        );

        // 4. Optional checks pending on UNSTABLE PR -> Approve verifies cleanly, survives passing,
        //    and fails closed if optional check fails!
        let hold_opt = store
            .upsert_hold_replacing_open(make_approve("h-app-opt-pend", "s-opt-pend"), t0)
            .await
            .expect("upsert opt");
        let mut pr_opt_pending = make_pr("acme/web-app#95", "Mina", &head, t0);
        pr_opt_pending.mergeability = Mergeability::Unstable;
        pr_opt_pending.checks = Some(vec![
            CheckStatus::optional("links", CheckConclusion::Passing),
            CheckStatus::optional("e2e", CheckConclusion::Pending),
        ]);
        let seq5 = store.allocate_refresh_seq().await.expect("seq5");
        let res5 = verify_hold_revision(
            &store,
            &hold_opt,
            HoldReadObservation {
                refresh_seq: seq5,
                read_started_at: ts(t0.as_second() + 1),
                is_cached: false,
                result: HoldReadResult::Detail(Some(Box::new(pr_opt_pending.clone()))),
            },
            None,
            ts(t0.as_second() + 1),
        )
        .await
        .expect("verify opt pending");
        assert_eq!(res5.verification, HoldVerification::Verified);
        let ev5 = res5.readiness_evidence.as_ref().expect("ev5");
        assert!(!ev5.checks_passing);
        assert!(ev5.checks_pending);
        assert_eq!(ev5.checks_summary, "Checks running (1 pending)");
        assert_eq!(ev5.mergeability, Some(Mergeability::Unstable));

        // 5. Optional check finishes failing on UNSTABLE PR -> supersedes as ChecksChanged!
        let mut pr_opt_failed = pr_opt_pending;
        pr_opt_failed.checks = Some(vec![
            CheckStatus::optional("links", CheckConclusion::Passing),
            CheckStatus::optional("e2e", CheckConclusion::Failing),
        ]);
        let seq6 = store.allocate_refresh_seq().await.expect("seq6");
        assert_eq!(
            verify_hold_revision(
                &store,
                &hold_opt,
                HoldReadObservation {
                    refresh_seq: seq6,
                    read_started_at: ts(t0.as_second() + 7),
                    is_cached: false,
                    result: HoldReadResult::Detail(Some(Box::new(pr_opt_failed))),
                },
                None,
                ts(t0.as_second() + 7),
            )
            .await
            .expect("verify opt failed")
            .verification,
            HoldVerification::Superseded {
                reason: StaleReason::ChecksChanged,
            }
        );

        // 6. Approve hold verified while checks are passing STILL supersedes if checks regress to
        //    UNSTABLE pending!
        let hold_regress = store
            .upsert_hold_replacing_open(make_approve("h-app-reg", "s-app-reg"), t0)
            .await
            .expect("upsert reg");
        let mut pr_all_green = make_pr("acme/web-app#95", "Mina", &head, t0);
        pr_all_green.mergeability = Mergeability::Mergeable;
        pr_all_green.checks = Some(vec![
            CheckStatus::optional("links", CheckConclusion::Passing),
            CheckStatus::optional("e2e", CheckConclusion::Passing),
        ]);
        let seq7 = store.allocate_refresh_seq().await.expect("seq7");
        assert_eq!(
            verify_hold_revision(
                &store,
                &hold_regress,
                HoldReadObservation {
                    refresh_seq: seq7,
                    read_started_at: ts(t0.as_second() + 1),
                    is_cached: false,
                    result: HoldReadResult::Detail(Some(Box::new(pr_all_green.clone()))),
                },
                None,
                ts(t0.as_second() + 1),
            )
            .await
            .expect("verify green")
            .verification,
            HoldVerification::Verified
        );
        let mut pr_regressed = pr_all_green;
        pr_regressed.mergeability = Mergeability::Unstable;
        pr_regressed.checks = Some(vec![
            CheckStatus::optional("links", CheckConclusion::Passing),
            CheckStatus::optional("e2e", CheckConclusion::Pending),
        ]);
        let seq8 = store.allocate_refresh_seq().await.expect("seq8");
        assert_eq!(
            verify_hold_revision(
                &store,
                &hold_regress,
                HoldReadObservation {
                    refresh_seq: seq8,
                    read_started_at: ts(t0.as_second() + 8),
                    is_cached: false,
                    result: HoldReadResult::Detail(Some(Box::new(pr_regressed))),
                },
                None,
                ts(t0.as_second() + 8),
            )
            .await
            .expect("verify regressed")
            .verification,
            HoldVerification::Superseded {
                reason: StaleReason::ChecksChanged,
            }
        );
    }

    #[tokio::test(start_paused = true)]
    async fn run_hold_emits_go_for_approve_hold_when_pending_checks_stay_pending_or_turn_green() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_495_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let head = sha('e');
        let pr_key = PrKey::parse("acme/api#118").expect("key");
        let mut pr = make_pr("acme/api#118", "Mina", &head, t0);
        pr.mergeability = Mergeability::Blocked;
        pr.checks = Some(vec![
            CheckStatus::required("build", CheckConclusion::Passing),
            CheckStatus::required("specs", CheckConclusion::Pending),
        ]);
        reader.set_detail(pr.clone());

        let plan = parse_hold_plan_input(
            "action = \"approve\"\nimpact = \"Posts your approving review.\"\nreview_lines = [\"Local specs pass; approving while CI finishes.\"]\n",
            Role::Reviewer,
        )
        .expect("valid approve plan");

        let cancel = CancellationToken::new();
        let hold_handle = {
            let (reader, store, clock, cancel, pr_key, head) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                cancel.clone(),
                pr_key.clone(),
                head.clone(),
            );
            tokio::spawn(async move {
                run_hold(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    HoldRequest {
                        pr_key,
                        role: Role::Reviewer,
                        head_sha: head,
                        plan,
                        maintainer_repos: Vec::new(),
                        session_ctx: SessionContext {
                            provider: Some(AgentProvider::Claude),
                            session_id: Some("sess-pending-go".to_owned()),
                            ..SessionContext::default()
                        },
                    },
                )
                .await
            })
        };

        let hold = wait_for_open_verified_hold(&store).await;
        assert_eq!(
            hold.readiness_evidence.as_ref().map(|e| (
                e.checks_passing,
                e.checks_pending,
                e.checks_summary.as_str()
            )),
            Some((false, true, "Required checks running (1 pending)"))
        );

        // Simulate the pending check finishing green right before the final pre-GO re-check!
        let mut pr_green = pr;
        pr_green.mergeability = Mergeability::Mergeable;
        pr_green.checks = Some(vec![
            CheckStatus::required("build", CheckConclusion::Passing),
            CheckStatus::required("specs", CheckConclusion::Passing),
        ]);
        reader.set_detail(pr_green);

        let decided = store
            .decide_hold(
                HoldDecisionRequest {
                    hold_id: hold.id,
                    revision: hold.revision,
                    session_id: hold.session_id,
                    pr_key: hold.pr_key,
                    head_sha: head.clone(),
                    decision: HoldDecision::Go,
                },
                clock.now(),
            )
            .await
            .expect("decide go");
        assert!(matches!(decided, HoldDecisionOutcome::Accepted(_)));

        advance_and_settle(Duration::from_secs(2)).await;
        let outcome = hold_handle.await.expect("join").expect("exits GO");
        assert_eq!(format_hold_outcome(&outcome), format!("GO {head}\n"));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn run_watch_closes_open_session_holds_and_run_state_closes_expired_holds() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_500_000);
        let head = sha('c');
        let pr_key = PrKey::parse("acme/web-app#95").expect("key");
        let reader = FixtureReader::new(Viewer::new("jonas"));
        reader.set_detail(make_pr("acme/web-app#95", "Mina", &head, t0));

        // 1. Fresh hold survives `run_state`, while expired hold is marked `Gone`.
        let session_id = "sess-cleanup-1".to_owned();
        let fresh_hold = HoldRecord {
            id: "hold-fresh".to_owned(),
            revision: 1,
            session_id: session_id.clone(),
            pr_key: pr_key.clone(),
            head_sha: head.clone(),
            action_kind: HoldActionKind::Approve,
            review_lines: vec!["LGTM".to_owned()],
            merge_plan: None,
            impact: None,
            readiness_evidence: None,
            state: HoldState::Open,
            verification: HoldVerification::Verified,
            created_at: t0,
            heartbeat_at: Some(t0),
        };
        store
            .upsert_hold_replacing_open(fresh_hold.clone(), t0)
            .await
            .expect("upsert fresh");

        let clock_fresh = TokioSyncedClock::new(ts(t0.as_second() + 30));
        run_state(
            &reader,
            &store,
            &clock_fresh,
            StateRequest {
                pr_key: pr_key.clone(),
                role: Role::Reviewer,
                all: false,
                viewer: Viewer::new("jonas"),
                maintainer_repos: Vec::new(),
                session_ctx: SessionContext {
                    provider: Some(AgentProvider::Antigravity),
                    session_id: Some(session_id.clone()),
                    ..SessionContext::default()
                },
            },
        )
        .await
        .expect("run_state fresh");
        assert_eq!(
            store
                .load_hold("hold-fresh".to_owned())
                .await
                .expect("load")
                .expect("exists")
                .state,
            HoldState::Open
        );

        // Once 90s elapse without heartbeat, `run_state` closes the expired hold as Gone.
        let clock_expired = TokioSyncedClock::new(ts(t0.as_second() + 90));
        run_state(
            &reader,
            &store,
            &clock_expired,
            StateRequest {
                pr_key: pr_key.clone(),
                role: Role::Reviewer,
                all: false,
                viewer: Viewer::new("jonas"),
                maintainer_repos: Vec::new(),
                session_ctx: SessionContext {
                    provider: Some(AgentProvider::Antigravity),
                    session_id: Some(session_id.clone()),
                    ..SessionContext::default()
                },
            },
        )
        .await
        .expect("run_state expired");
        assert!(matches!(
            store
                .load_hold("hold-fresh".to_owned())
                .await
                .expect("load")
                .expect("exists")
                .state,
            HoldState::Gone { .. }
        ));

        // 2. Starting `run_watch` immediately closes even a fresh open hold for that session.
        let mut hold2 = fresh_hold;
        hold2.id = "hold-before-watch".to_owned();
        hold2.heartbeat_at = Some(ts(t0.as_second() + 100));
        store
            .upsert_hold_replacing_open(hold2, ts(t0.as_second() + 100))
            .await
            .expect("upsert before watch");

        let cancel = CancellationToken::new();
        cancel.cancel();
        let clock_watch = TokioSyncedClock::new(ts(t0.as_second() + 105));
        let _ = run_watch(
            &reader,
            &store,
            &clock_watch,
            &cancel,
            WatchRequest {
                pr_key: pr_key.clone(),
                role: Role::Reviewer,
                watch_checks: false,
                max_hours: Some(1),
                viewer: Viewer::new("jonas"),
                session_ctx: SessionContext {
                    provider: Some(AgentProvider::Antigravity),
                    session_id: Some(session_id),
                    ..SessionContext::default()
                },
                timings: WatchTimings::default(),
            },
        )
        .await;
        assert!(matches!(
            store
                .load_hold("hold-before-watch".to_owned())
                .await
                .expect("load")
                .expect("exists")
                .state,
            HoldState::Gone { .. }
        ));
    }

    #[tokio::test(start_paused = true)]
    #[allow(clippy::too_many_lines)]
    async fn watch_discards_stale_in_flight_github_poll_after_fresher_sqlite_snapshot() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(GatedGitHubReader::new(Viewer::new("jonas")));
        let mut pr = make_pr("acme/web-app#240", "jonas", &sha('1'), t0);
        pr.reviews.clear();
        pr.total_threads = 0;
        pr.resolved_threads = 0;
        pr.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Pending)]);
        reader.inner().set_detail(pr.clone());

        mark_initial_state(
            reader.inner(),
            &store,
            clock.as_ref(),
            pr.key.clone(),
            Role::Author,
            SessionContext::default(),
        )
        .await;

        let cancel = CancellationToken::new();
        let watch_handle = {
            let (reader, store, clock, cancel, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                cancel.clone(),
                pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: true,
                        max_hours: Some(1),
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };
        let _ = wait_for_watch_ready(&store, reader.inner(), &pr.key, 2).await;

        // Arm a slow Periodic poll at t=60s that observes a stale Failing check (which would
        // trigger an Immediate wake and mutate `seen` if not discarded as stale).
        let mut stale_fail_pr = pr.clone();
        stale_fail_pr.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Failing)]);
        reader.inner().set_detail(stale_fail_pr);
        let (entered, release) = reader.arm_next_detail_gate();

        advance_and_settle(Duration::from_secs(60)).await; // t=60s -> Periodic starts and pauses
        entered.notified().await;

        // While Periodic(t=60s) is still in flight, dashboard writes a fresher snapshot at t=61s
        // where checks are Pending again and Comment 1 arrived (starting 60s burst settling).
        advance_and_settle(Duration::from_secs(1)).await; // t=61s
        let fresh_at = clock.now();
        let mut fresh_pr = pr.clone();
        fresh_pr.total_threads = 1;
        fresh_pr.updated_at = fresh_at;
        fresh_pr.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Pending)]);
        fresh_pr
            .timeline
            .push(comment_event("ev-stale-race-c1", fresh_at, "Mina"));
        store
            .upsert_snapshot(StoredSnapshot {
                pr: fresh_pr.clone(),
                overview_fingerprint: "fp-fresh-c1".to_owned(),
                updated_at: fresh_at,
                detail_refreshed_at: Some(fresh_at),
            })
            .await
            .expect("upsert fresher snapshot");

        advance_and_settle(Duration::from_secs(2)).await; // t=63s -> SQLite observes t=61s
        for _ in 0..20 {
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(1));
        }

        // Release the older t=60s GitHub poll; it must be discarded without waking or mutating seen.
        release.notify_one();
        for _ in 0..30 {
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            !watch_handle.is_finished(),
            "stale in-flight Periodic poll must not trigger immediate wake"
        );
        assert_eq!(
            store
                .load_seen(pr.key.clone(), Role::Author)
                .await
                .expect("seen")
                .expect("baseline")
                .total_threads,
            0,
            "stale in-flight poll must not mutate seen marker"
        );

        // Once the 60s settle window finishes against the fresh PR, watch wakes with Comment 1.
        reader.inner().set_detail(fresh_pr);
        advance_and_settle(Duration::from_secs(60)).await;
        let out = await_without_advancing_time(
            watch_handle,
            "fresh burst must settle cleanly after discarding stale poll",
        )
        .await
        .expect("watch ok");
        let WatchOutcome::News { news, checks, .. } = out else {
            assert!(matches!(out, WatchOutcome::News { .. }));
            return;
        };
        assert_eq!(checks, None);
        assert!(news.contains(&PrNews::NewComments { count: 1 }));
    }

    #[tokio::test(start_paused = true)]
    #[allow(clippy::too_many_lines)]
    async fn watch_preserves_fresher_sqlite_burst_during_in_flight_settle_verify() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(GatedGitHubReader::new(Viewer::new("jonas")));
        let mut pr = make_pr("acme/web-app#241", "jonas", &sha('2'), t0);
        pr.reviews.clear();
        pr.total_threads = 0;
        pr.resolved_threads = 0;
        reader.inner().set_detail(pr.clone());

        mark_initial_state(
            reader.inner(),
            &store,
            clock.as_ref(),
            pr.key.clone(),
            Role::Author,
            SessionContext::default(),
        )
        .await;

        let cancel = CancellationToken::new();
        let watch_handle = {
            let (reader, store, clock, cancel, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                cancel.clone(),
                pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: false,
                        max_hours: Some(1),
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };
        let _ = wait_for_watch_ready(&store, reader.inner(), &pr.key, 2).await;

        // Comment 1 detected on 60s poll -> enters 60s settling (deadline t=120s).
        let c1_at = ts(t0.as_second() + 30);
        pr.total_threads = 1;
        pr.updated_at = c1_at;
        pr.timeline.push(comment_event("ev-sv-c1", c1_at, "Mina"));
        reader.inner().set_detail(pr.clone());
        advance_and_settle(Duration::from_secs(60)).await; // t=60s
        wait_for_detail_calls_without_advancing(reader.inner(), 3).await;
        assert!(!watch_handle.is_finished());

        // Arm gate on SettleVerify at t=120s (which still only saw Comment 1).
        let (entered, _release) = reader.arm_next_detail_gate();
        advance_and_settle(Duration::from_secs(60)).await; // t=120s -> SettleVerify starts & pauses
        entered.notified().await;

        // While SettleVerify is paused, dashboard writes Comment 2 into SQLite at t=121s!
        advance_and_settle(Duration::from_secs(1)).await;
        let second_at = clock.now();
        pr.total_threads = 2;
        pr.updated_at = second_at;
        pr.timeline
            .push(comment_event("ev-sv-c2", second_at, "Mina"));
        store
            .upsert_snapshot(StoredSnapshot {
                pr: pr.clone(),
                overview_fingerprint: "fp-sv-c2".to_owned(),
                updated_at: second_at,
                detail_refreshed_at: Some(second_at),
            })
            .await
            .expect("upsert c2 snapshot");
        reader.inner().set_detail(pr);

        // Next 2s SQLite tick cancels the stale SettleVerify and resets settling for 60s with c2.
        advance_and_settle(Duration::from_secs(2)).await; // t=123s
        for _ in 0..20 {
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!watch_handle.is_finished());

        advance_and_settle(Duration::from_secs(50)).await; // t=173s -> still settling
        assert!(!watch_handle.is_finished());

        advance_and_settle(Duration::from_secs(10)).await; // t=183s -> wakes with both comments
        let out = await_without_advancing_time(
            watch_handle,
            "watch must wake with both comments after SQLite burst interrupted SettleVerify",
        )
        .await
        .expect("watch ok");
        let WatchOutcome::News { news, .. } = out else {
            assert!(matches!(out, WatchOutcome::News { .. }));
            return;
        };
        assert!(news.contains(&PrNews::NewComments { count: 2 }));
    }

    #[tokio::test(start_paused = true)]
    async fn watch_resolves_live_viewer_teams_even_when_refresh_metadata_caches_login() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        // Dashboard overview previously saved login without team memberships.
        store
            .save_refresh_metadata(riposte_app::store::RefreshMetadata {
                viewer_login: Some("jonas".to_owned()),
                viewer_teams: Vec::new(),
                ..riposte_app::store::RefreshMetadata::default()
            })
            .await
            .expect("seed refresh metadata");

        let reader = Arc::new(FixtureReader::new(Viewer::with_teams(
            "jonas",
            vec!["acme/web".to_owned()],
        )));
        let mut pr = make_pr("acme/web-app#242", "Mina", &sha('3'), t0);
        pr.reviews.clear();
        pr.review_requests = vec![ReviewRequest::Team {
            team_slug: "acme/web".to_owned(),
            requested_at: Some(t0),
        }];
        reader.set_detail(pr.clone());

        let cancel = CancellationToken::new();
        let watch_handle = {
            let (reader, store, clock, cancel, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                cancel.clone(),
                pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    WatchRequest {
                        pr_key,
                        role: Role::Reviewer,
                        watch_checks: false,
                        max_hours: Some(1),
                        viewer: Viewer::new(""),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings {
                            poll_interval: Duration::from_secs(60),
                            settle_window: Duration::ZERO,
                            max_settle_window: Duration::from_secs(180),
                        },
                    },
                )
                .await
            })
        };

        let out = await_without_advancing_time(
            watch_handle,
            "live viewer lookup must resolve teams and detect team review request",
        )
        .await
        .expect("watch ok");
        assert!(
            reader.viewer_calls() >= 1,
            "cached viewer_login without teams must not bypass live resolve_viewer_via_reader"
        );
        let WatchOutcome::News { news, .. } = out else {
            assert!(matches!(out, WatchOutcome::News { .. }));
            return;
        };
        assert!(news.contains(&PrNews::ReviewRequested { direct: false }));
    }

    #[tokio::test(start_paused = true)]
    #[allow(clippy::too_many_lines)]
    async fn watch_avoids_double_fetch_with_nonzero_latency_and_handles_checks_and_stale_cache() {
        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_320_000);
        let clock = Arc::new(TokioSyncedClock::new(t0));
        let reader = Arc::new(GatedGitHubReader::new(Viewer::new("jonas")));
        let mut pr = make_pr("acme/web-app#243", "jonas", &sha('4'), t0);
        pr.reviews.clear();
        pr.total_threads = 0;
        pr.resolved_threads = 0;
        reader.inner().set_detail(pr.clone());

        mark_initial_state(
            reader.inner(),
            &store,
            clock.as_ref(),
            pr.key.clone(),
            Role::Author,
            SessionContext::default(),
        )
        .await;

        // 1. Default 60s poll + 60s settle with 2s simulated GitHub latency must NOT issue a
        //    redundant Periodic poll right before SettleVerify.
        let cancel1 = CancellationToken::new();
        let h1 = {
            let (reader, store, clock, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel1,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: false,
                        max_hours: Some(1),
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };
        let _ = wait_for_watch_ready(&store, reader.inner(), &pr.key, 2).await;

        let c1_at = ts(t0.as_second() + 20);
        pr.total_threads = 1;
        pr.updated_at = c1_at;
        pr.timeline.push(comment_event("ev-lat-c1", c1_at, "Mina"));
        reader.inner().set_detail(pr.clone());

        let (entered, release) = reader.arm_next_detail_gate();
        advance_and_settle(Duration::from_secs(60)).await; // t=60s -> Periodic starts
        entered.notified().await;
        advance_and_settle(Duration::from_secs(2)).await; // 2s fetch latency -> t=62s
        release.notify_one();
        for _ in 0..30 {
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(1));
        }
        let calls_after_burst_poll = reader.inner().recorded_detail_batches().len();
        assert_eq!(calls_after_burst_poll, 3);

        // Advance 60s to t=122s -> SettleVerify performs ONE single fetch (total 4, not 5).
        advance_and_settle(Duration::from_secs(60)).await;
        let out1 = await_without_advancing_time(h1, "settled with single verification read")
            .await
            .expect("watch ok");
        assert!(matches!(out1, WatchOutcome::News { .. }));
        assert_eq!(
            reader.inner().recorded_detail_batches().len(),
            calls_after_burst_poll + 1,
            "60s/60s with 2s latency must perform one SettleVerify read, not back-to-back Periodic + SettleVerify"
        );

        // 2. Formal review decision with `--checks`: attaches `None` when checks pending and
        //    `Some(Passed)` when checks already passed.
        let mut checks_rev_pr = make_pr("acme/web-app#244", "jonas", &sha('5'), clock.now());
        checks_rev_pr.reviews.clear();
        checks_rev_pr.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Pending)]);
        reader.inner().set_detail(checks_rev_pr.clone());
        mark_initial_state(
            reader.inner(),
            &store,
            clock.as_ref(),
            checks_rev_pr.key.clone(),
            Role::Author,
            SessionContext::default(),
        )
        .await;

        let calls_before_2 = reader.inner().recorded_detail_batches().len();
        let cancel2 = CancellationToken::new();
        let h2 = {
            let (reader, store, clock, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                checks_rev_pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel2,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: true,
                        max_hours: Some(1),
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };
        let _ = wait_for_watch_ready(
            &store,
            reader.inner(),
            &checks_rev_pr.key,
            calls_before_2 + 1,
        )
        .await;

        let rev_at = ts(clock.now().as_second() + 5);
        checks_rev_pr.updated_at = rev_at;
        checks_rev_pr.timeline.push(PrEvent {
            id: "ev-chk-approve".to_owned(),
            at: rev_at,
            kind: PrEventKind::ReviewSubmitted {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::Approved,
                is_bot: false,
                points_raised: 0,
            },
        });
        reader.inner().set_detail(checks_rev_pr);
        advance_and_settle(Duration::from_secs(60)).await;
        let out2 = await_without_advancing_time(
            h2,
            "Approved with --checks and pending CI must still wake immediately",
        )
        .await
        .expect("watch ok");
        assert!(matches!(out2, WatchOutcome::News { checks: None, .. }));

        // 3. When baseline_seen is None, a pre-existing stale SQLite snapshot from before watch
        //    started is ignored, while a post-start snapshot wakes within 2s.
        let mut fresh_watch_pr = make_pr("acme/web-app#245", "jonas", &sha('6'), clock.now());
        fresh_watch_pr.reviews.clear();
        fresh_watch_pr.total_threads = 0;
        fresh_watch_pr.resolved_threads = 0;
        reader.inner().set_detail(fresh_watch_pr.clone());

        let stale_ts = ts(clock.now().as_second() - 600);
        let mut stale_cached_pr = fresh_watch_pr.clone();
        stale_cached_pr.state = PrLifecycleState::Closed;
        store
            .upsert_snapshot(StoredSnapshot {
                pr: stale_cached_pr,
                overview_fingerprint: "fp-stale-cache".to_owned(),
                updated_at: stale_ts,
                detail_refreshed_at: Some(stale_ts),
            })
            .await
            .expect("seed old cache");

        let calls_before_3 = reader.inner().recorded_detail_batches().len();
        let cancel3 = CancellationToken::new();
        let h3 = {
            let (reader, store, clock, pr_key) = (
                Arc::clone(&reader),
                store.clone(),
                Arc::clone(&clock),
                fresh_watch_pr.key.clone(),
            );
            tokio::spawn(async move {
                run_watch(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel3,
                    WatchRequest {
                        pr_key,
                        role: Role::Author,
                        watch_checks: false,
                        max_hours: Some(1),
                        viewer: Viewer::new("jonas"),
                        session_ctx: SessionContext::default(),
                        timings: WatchTimings::default(),
                    },
                )
                .await
            })
        };
        let _ = wait_for_watch_ready(
            &store,
            reader.inner(),
            &fresh_watch_pr.key,
            calls_before_3 + 1,
        )
        .await;
        advance_and_settle(Duration::from_secs(4)).await;
        assert!(
            !h3.is_finished(),
            "stale pre-watch SQLite cache must not wake when baseline_seen is None"
        );

        let post_start_at = clock.now();
        fresh_watch_pr.state = PrLifecycleState::Closed;
        fresh_watch_pr.updated_at = post_start_at;
        store
            .upsert_snapshot(StoredSnapshot {
                pr: fresh_watch_pr,
                overview_fingerprint: "fp-post-close".to_owned(),
                updated_at: post_start_at,
                detail_refreshed_at: Some(post_start_at),
            })
            .await
            .expect("upsert post-start close");
        advance_and_settle(Duration::from_secs(2)).await;
        let out3 = await_without_advancing_time(
            h3,
            "post-start SQLite Close snapshot must wake watch within 2s",
        )
        .await
        .expect("watch ok");
        assert!(matches!(out3, WatchOutcome::News { .. }));
    }

    #[tokio::test]
    async fn state_reports_maintainer_landing_external_fork_origin_and_read_only_author() {
        use riposte_core::pull::{AuthorAssociation, LandingOwner, ViewerPermission};

        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_500_000);
        let clock = riposte_app::program::FakeClock::new(t0);
        let head = sha('b');

        // 1. External fork PR reviewed by maintainer with Admin access.
        let mut ext_pr = make_pr("acme/design-kit#64", "aiko", &head, t0);
        ext_pr.viewer_permission = Some(ViewerPermission::Admin);
        ext_pr.author_association = Some(AuthorAssociation::FirstTimeContributor);
        ext_pr.is_cross_repository = true;

        // 2. Authored PR on external repo where viewer only has Read permission.
        let mut ro_author_pr = make_pr("acme/api#200", "jonas", &head, t0);
        ro_author_pr.viewer_permission = Some(ViewerPermission::Read);
        ro_author_pr.is_cross_repository = true;

        let reader = FixtureReader::new(Viewer::new("jonas"));
        reader.set_detail(ext_pr.clone());
        reader.set_detail(ro_author_pr.clone());

        let ext_report = run_state(
            &reader,
            &store,
            &clock,
            StateRequest {
                pr_key: ext_pr.key.clone(),
                role: Role::Reviewer,
                all: true,
                viewer: Viewer::new("jonas"),
                maintainer_repos: vec!["acme/design-kit".to_owned()],
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("ext state");
        assert_eq!(ext_report.landing_owner, LandingOwner::Maintainer);
        assert!(ext_report.viewer_can_land);
        assert!(ext_report.is_external_contributor);
        let ext_text = format_state_report(&ext_report);
        assert!(ext_text.contains("Landing: maintainer (you can merge)"));
        assert!(ext_text.contains(
            "Origin: external fork (untrusted code — review statically before running local commands)"
        ));

        let ro_report = run_state(
            &reader,
            &store,
            &clock,
            StateRequest {
                pr_key: ro_author_pr.key.clone(),
                role: Role::Author,
                all: true,
                viewer: Viewer::new("jonas"),
                maintainer_repos: Vec::new(),
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("ro author state");
        assert_eq!(ro_report.landing_owner, LandingOwner::Maintainer);
        assert!(!ro_report.viewer_can_land);
        let ro_text = format_state_report(&ro_report);
        assert!(ro_text.contains("Landing: maintainer (read-only — you cannot merge)"));
        assert!(
            !ro_text.contains("Origin: external fork"),
            "author role must never label viewer's own fork PR as untrusted code: {ro_text}"
        );

        // 3. In-repo Renovate bot PR with AuthorAssociation::None MUST NOT print untrusted fork
        //    warning for lander role.
        let mut bot_pr = make_pr("acme/design-kit#65", "renovate[bot]", &head, t0);
        bot_pr.author_is_bot = true;
        bot_pr.is_cross_repository = false;
        bot_pr.author_association = Some(AuthorAssociation::None);
        bot_pr.viewer_permission = Some(ViewerPermission::Admin);
        reader.set_detail(bot_pr.clone());
        let bot_report = run_state(
            &reader,
            &store,
            &clock,
            StateRequest {
                pr_key: bot_pr.key.clone(),
                role: Role::Lander,
                all: true,
                viewer: Viewer::new("jonas"),
                maintainer_repos: vec!["acme/design-kit".to_owned()],
                session_ctx: SessionContext::default(),
            },
        )
        .await
        .expect("bot state");
        assert!(!bot_report.is_external_contributor);
        let bot_text = format_state_report(&bot_report);
        assert!(!bot_text.contains("Origin: external"));
    }

    #[tokio::test]
    async fn verify_hold_revision_rejects_merge_holds_on_read_only_permission_while_allowing_approve()
     {
        use riposte_core::pull::ViewerPermission;

        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_510_000);
        let head = sha('d');

        for perm in [ViewerPermission::Read, ViewerPermission::Triage] {
            let mut pr = make_pr("acme/api#205", "aiko", &head, t0);
            pr.viewer_permission = Some(perm);
            pr.mergeability = Mergeability::Mergeable;
            pr.reviews = vec![Review {
                author: "mina".to_owned(),
                verdict: ReviewVerdict::Approved,
                submitted_at: t0,
                is_bot: false,
                commit_sha: Some(head.clone()),
            }];

            // Merge and ApproveAndMerge MUST fail closed on Read/Triage permission.
            for action_kind in [HoldActionKind::Merge, HoldActionKind::ApproveAndMerge] {
                let mut hold = make_merge_hold(
                    &format!("h-ro-{perm:?}-{action_kind:?}"),
                    "sess-ro",
                    pr.key.clone(),
                    &head,
                    t0,
                );
                hold.action_kind = action_kind;
                if action_kind == HoldActionKind::ApproveAndMerge {
                    hold.review_lines = vec!["LGTM".to_owned()];
                }
                let saved = store
                    .upsert_hold_replacing_open(hold, t0)
                    .await
                    .expect("save");
                let res = verify_hold_revision(
                    &store,
                    &saved,
                    obs(
                        10,
                        t0 + jiff::SignedDuration::from_secs(5),
                        false,
                        HoldReadResult::Detail(Some(Box::new(pr.clone()))),
                    ),
                    None,
                    t0 + jiff::SignedDuration::from_secs(6),
                )
                .await
                .expect("verify");
                assert_eq!(
                    res.verification,
                    HoldVerification::Superseded {
                        reason: StaleReason::PlanChanged,
                    },
                    "{action_kind:?} hold must supersede on {perm:?} permission"
                );
            }

            // Approve-only hold STILL verifies cleanly on Read/Triage permission.
            let mut approve_hold = make_merge_hold(
                &format!("h-ro-approve-{perm:?}"),
                "sess-ro",
                pr.key.clone(),
                &head,
                t0,
            );
            approve_hold.action_kind = HoldActionKind::Approve;
            approve_hold.review_lines = vec!["Reviewed and verified.".to_owned()];
            approve_hold.merge_plan = None;
            let saved = store
                .upsert_hold_replacing_open(approve_hold, t0)
                .await
                .expect("save approve");
            let res = verify_hold_revision(
                &store,
                &saved,
                obs(
                    11,
                    t0 + jiff::SignedDuration::from_secs(5),
                    false,
                    HoldReadResult::Detail(Some(Box::new(pr))),
                ),
                None,
                t0 + jiff::SignedDuration::from_secs(6),
            )
            .await
            .expect("verify approve");
            assert_eq!(res.verification, HoldVerification::Verified);
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn reviewer_merge_holds_require_maintainer_landing_and_recheck_before_go() {
        use riposte_core::pull::{AuthorAssociation, ViewerPermission};

        let (_dir, store) = open_temp_store().await;
        let t0 = ts(1_766_520_000);
        let head = sha('e');

        // Seed a Reviewer session in SQLite so verify_hold_revision_with_maintainers resolves Role::Reviewer.
        let reviewer_session = link_or_update_session(
            &store,
            &PrKey::parse("acme/api#206").expect("key"),
            Role::Reviewer,
            &SessionContext {
                session_id: Some("sess-rev-guard".to_owned()),
                provider: Some(AgentProvider::Claude),
                ..SessionContext::default()
            },
            false,
            t0,
        )
        .await
        .expect("link reviewer session");

        // 1. Author-landed Member PR with Write permission on a NON-maintainer repo:
        //    reviewer Merge & ApproveAndMerge MUST supersede; Approve still verifies.
        let mut member_pr = make_pr("acme/api#206", "aiko", &head, t0);
        member_pr.viewer_permission = Some(ViewerPermission::Write);
        member_pr.author_association = Some(AuthorAssociation::Member);
        member_pr.is_cross_repository = false;
        member_pr.mergeability = Mergeability::Mergeable;
        member_pr.reviews = vec![Review {
            author: "mina".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: t0,
            is_bot: false,
            commit_sha: Some(head.clone()),
        }];

        for action_kind in [HoldActionKind::Merge, HoldActionKind::ApproveAndMerge] {
            let mut hold = make_merge_hold(
                &format!("h-rev-member-{action_kind:?}"),
                &reviewer_session.session_id,
                member_pr.key.clone(),
                &head,
                t0,
            );
            hold.action_kind = action_kind;
            if action_kind == HoldActionKind::ApproveAndMerge {
                hold.review_lines = vec!["LGTM".to_owned()];
            }
            let saved = store
                .upsert_hold_replacing_open(hold, t0)
                .await
                .expect("save");
            let res = verify_hold_revision_with_maintainers(
                &store,
                &saved,
                obs(
                    20,
                    t0 + SignedDuration::from_secs(5),
                    false,
                    HoldReadResult::Detail(Some(Box::new(member_pr.clone()))),
                ),
                None,
                &[],
                t0 + SignedDuration::from_secs(6),
            )
            .await
            .expect("verify member");
            assert_eq!(
                res.verification,
                HoldVerification::Superseded {
                    reason: StaleReason::PlanChanged,
                },
                "reviewer {action_kind:?} must fail closed on author-landed member PR"
            );
        }

        // 2. External fork PR with missing viewer_permission: reviewer merge holds MUST supersede;
        //    Approve-only hold STILL verifies cleanly.
        let mut ext_unknown_perm = member_pr.clone();
        ext_unknown_perm.author_association = Some(AuthorAssociation::FirstTimeContributor);
        ext_unknown_perm.is_cross_repository = true;
        ext_unknown_perm.viewer_permission = None;

        let mut ext_hold = make_merge_hold(
            "h-rev-ext-noperm",
            &reviewer_session.session_id,
            ext_unknown_perm.key.clone(),
            &head,
            t0,
        );
        ext_hold.action_kind = HoldActionKind::ApproveAndMerge;
        ext_hold.review_lines = vec!["LGTM".to_owned()];
        let saved_ext = store
            .upsert_hold_replacing_open(ext_hold, t0)
            .await
            .expect("save ext");
        let res_ext = verify_hold_revision_with_maintainers(
            &store,
            &saved_ext,
            obs(
                21,
                t0 + SignedDuration::from_secs(5),
                false,
                HoldReadResult::Detail(Some(Box::new(ext_unknown_perm.clone()))),
            ),
            None,
            &[],
            t0 + SignedDuration::from_secs(6),
        )
        .await
        .expect("verify ext missing perm");
        assert_eq!(
            res_ext.verification,
            HoldVerification::Superseded {
                reason: StaleReason::PlanChanged,
            }
        );

        let mut ext_approve = make_merge_hold(
            "h-rev-ext-approve",
            &reviewer_session.session_id,
            ext_unknown_perm.key.clone(),
            &head,
            t0,
        );
        ext_approve.action_kind = HoldActionKind::Approve;
        ext_approve.review_lines = vec!["Looks good.".to_owned()];
        ext_approve.merge_plan = None;
        let saved_approve = store
            .upsert_hold_replacing_open(ext_approve, t0)
            .await
            .expect("save ext approve");
        let res_approve = verify_hold_revision_with_maintainers(
            &store,
            &saved_approve,
            obs(
                22,
                t0 + SignedDuration::from_secs(5),
                false,
                HoldReadResult::Detail(Some(Box::new(ext_unknown_perm))),
            ),
            None,
            &[],
            t0 + SignedDuration::from_secs(6),
        )
        .await
        .expect("verify ext approve");
        assert_eq!(res_approve.verification, HoldVerification::Verified);

        // 3. End-to-end run_hold on maintainer repo with Write permission: verifies cleanly, and
        //    if permission drops to Read right before final GO recheck, returns Stale (never GO!).
        tokio::time::pause();
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let mut maint_pr = member_pr.clone();
        maint_pr.viewer_permission = Some(ViewerPermission::Write);
        reader.set_detail(maint_pr.clone());

        let clock = Arc::new(TokioSyncedClock::new(t0));
        let cancel = CancellationToken::new();
        let plan = parse_hold_plan_input(
            r#"
action = "approve_and_merge"
impact = "Approves and squash-merges."
review_lines = ["LGTM"]

[merge]
method = "squash"
base_branch = "main"
summary = "Squash-merge into main."
"#,
            Role::Reviewer,
        )
        .expect("parse plan");

        let hold_handle = tokio::spawn({
            let reader = reader.clone();
            let store = store.clone();
            let clock = clock.clone();
            let cancel = cancel.clone();
            let pr_key = maint_pr.key.clone();
            let head = head.clone();
            async move {
                run_hold(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &cancel,
                    HoldRequest {
                        pr_key,
                        role: Role::Reviewer,
                        head_sha: head,
                        plan,
                        session_ctx: SessionContext {
                            session_id: Some("sess-rev-guard".to_owned()),
                            provider: Some(AgentProvider::Claude),
                            ..SessionContext::default()
                        },
                        maintainer_repos: vec!["acme/api".to_owned()],
                    },
                )
                .await
            }
        });

        let open_verified = wait_for_open_verified_hold(&store).await;
        assert_eq!(open_verified.verification, HoldVerification::Verified);

        // Downgrade permission to Read before user confirms Go -> final recheck MUST return Stale!
        let mut downgraded = maint_pr.clone();
        downgraded.viewer_permission = Some(ViewerPermission::Read);
        reader.set_detail(downgraded);

        let dec = store
            .decide_hold(
                HoldDecisionRequest {
                    hold_id: open_verified.id.clone(),
                    revision: open_verified.revision,
                    session_id: open_verified.session_id.clone(),
                    pr_key: open_verified.pr_key.clone(),
                    head_sha: open_verified.head_sha.clone(),
                    decision: HoldDecision::Go,
                },
                clock.now(),
            )
            .await
            .expect("apply go");
        assert!(matches!(dec, HoldDecisionOutcome::Accepted(_)));

        advance_and_settle(Duration::from_secs(3)).await;
        let outcome = hold_handle.await.expect("join").expect("hold outcome");
        assert!(
            matches!(
                outcome,
                HoldOutcome::Stale {
                    reason: StaleReason::PlanChanged,
                    ..
                }
            ),
            "permission drop before final GO recheck must emit Stale(PlanChanged), got {outcome:?}"
        );
    }
}

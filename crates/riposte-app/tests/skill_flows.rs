//! Deterministic virtual-time integration tests for `riposte_app::flows` covering every skill
//! workflow command (`state`, `watch`, `history`, `ask`, `hold`, `done`), 30-second heartbeats,
//! 60 s / 150 s settling bursts, 2-second answer/decision polling, backend hold-revision
//! verification (`CacheLag`, `Offline`, `MissingEvidence`, permanent `Superseded`, `Verified`),
//! TOCTOU final `GO` -> `STALE` protection, hostile preview rejection, `SIGINT` cancellation, and
//! exit code mapping.

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use jiff::tz::TimeZone;
    use jiff::{SignedDuration, Timestamp};
    use riposte_app::flows::{
        AskRequest, AskSettledRequest, DoneRequest, FlowError, HistoryRequest, HoldReadObservation,
        HoldReadResult, HoldRequest, HoldVerificationTracker, SessionContext, StateRequest,
        WatchCheckOutcome, WatchOutcome, WatchRequest, fetch_and_verify_hold_revision,
        format_history_report, format_hold_outcome, format_state_report, format_watch_outcome,
        parse_hold_plan_input, parse_pr_arg, parse_question_input, run_ask, run_ask_settled,
        run_done, run_history, run_hold, run_state, run_watch, verify_hold_revision,
    };
    use riposte_app::github::{EventStreamSupport, FixtureReader};
    use riposte_app::program::Clock;
    use riposte_app::store::{
        HoldDecision, HoldDecisionOutcome, HoldDecisionRequest, QuestionAnswerOutcome,
        QuestionAnswerRequest, SqliteStore,
    };
    use riposte_core::agent::{
        AgentProvider, HoldActionKind, HoldRecord, HoldState, HoldVerification, MergeMethod,
        MergePlan, QuestionAnswer, QuestionState, Role, SessionSignal, resolve_session_signal,
    };
    use riposte_core::pull::{
        CheckConclusion, CheckStatus, Mergeability, PrEvent, PrEventKind, PrKey, PrLifecycleState,
        PrNews, PullRequest, Review, ReviewVerdict, Viewer,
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
            required_approvals: 1,
            reviews: vec![Review {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::Approved,
                submitted_at: ts(now.as_second() - 300),
                is_bot: false,
                commit_sha: Some(head_sha.to_owned()),
            }],
            review_requests: Vec::new(),
            resolved_threads: 2,
            total_threads: 2,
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
                for _ in 0..10 {
                    tokio::task::yield_now().await;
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
        let beat_30 = store.load_sessions().await.expect("sessions")[0]
            .heartbeat_at
            .expect("heartbeat");
        assert!(beat_30.as_second() >= t0.as_second() + 30);

        pr.total_threads = 1;
        pr.updated_at = ts(t0.as_second() + 85);
        pr.timeline
            .push(comment_event("ev-c1", pr.updated_at, "Mina"));
        reader.set_detail(pr.clone());
        advance_and_settle(Duration::from_secs(60)).await; // t=90s -> 60s settle deadline t=150s
        assert!(!watch_handle.is_finished());

        advance_and_settle(Duration::from_secs(30)).await; // t=120s
        pr.total_threads = 2;
        pr.updated_at = ts(t0.as_second() + 120);
        pr.timeline
            .push(comment_event("ev-c2", pr.updated_at, "Mina"));
        reader.set_detail(pr.clone());

        advance_and_settle(Duration::from_secs(30)).await; // t=150s -> reset to t=210s
        assert!(!watch_handle.is_finished());
        advance_and_settle(Duration::from_secs(50)).await; // t=200s
        assert!(!watch_handle.is_finished());

        advance_and_settle(Duration::from_secs(10)).await; // t=210s -> settled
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
    async fn watch_reviewer_150s_settling_resets_on_second_push() {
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
                    },
                )
                .await
            })
        };

        let _ = wait_for_watch_ready(&store, &reader, &pr.key, 2).await;

        // Push 1 at t=80s -> 90s poll starts 150s reviewer settling window (deadline t=240s).
        pr.head_sha.clone_from(&sha2);
        pr.updated_at = ts(t0.as_second() + 80);
        pr.timeline.push(PrEvent {
            id: "ev-p1".to_owned(),
            at: ts(t0.as_second() + 80),
            kind: PrEventKind::CommitPushed {
                sha: sha2,
                author: "Mina".to_owned(),
            },
        });
        reader.set_detail(pr.clone());
        advance_and_settle(Duration::from_secs(90)).await; // t=90s
        assert!(!watch_handle.is_finished());

        // Push 2 lands -> 180s poll resets settling window to 180 + 150 = 330s.
        pr.head_sha.clone_from(&sha3);
        pr.updated_at = ts(t0.as_second() + 150);
        pr.timeline.push(PrEvent {
            id: "ev-p2".to_owned(),
            at: ts(t0.as_second() + 150),
            kind: PrEventKind::CommitPushed {
                sha: sha3,
                author: "Mina".to_owned(),
            },
        });
        reader.set_detail(pr);
        advance_and_settle(Duration::from_secs(90)).await; // t=180s
        assert!(!watch_handle.is_finished());
        advance_and_settle(Duration::from_secs(120)).await; // t=300s
        assert!(!watch_handle.is_finished());

        advance_and_settle(Duration::from_secs(30)).await; // t=330s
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
    async fn watch_wakes_within_2s_on_sqlite_answer_without_waiting_for_90s_poll() {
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
                    },
                )
                .await
            })
        };

        let _ = wait_for_watch_ready(&store, &reader, &pr.key, 1).await;
        pr.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Passing)]);
        reader.set_detail(pr.clone());
        advance_and_settle(Duration::from_secs(90)).await;
        let res = handle.await.expect("join").expect("checks passed");
        assert!(matches!(
            res,
            WatchOutcome::News {
                checks: Some(WatchCheckOutcome::Passed),
                ..
            }
        ));

        // Merged PR wakes reviewer immediately without 150s settling delay.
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
                    },
                )
                .await
            })
        };
        let _ = wait_for_watch_ready(&store, &reader, &pr.key, calls_before + 1).await;
        pr.state = PrLifecycleState::Merged;
        pr.merged_at = Some(clock.now());
        reader.set_detail(pr);
        advance_and_settle(Duration::from_secs(90)).await;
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
                "action = \"merge\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\"\nsummary = \"Merge.\"\n",
                Role::Reviewer,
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
        generation: u64,
        started: Timestamp,
        is_cached: bool,
        result: HoldReadResult,
    ) -> HoldReadObservation {
        HoldReadObservation {
            generation,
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
        let hold = store
            .upsert_hold_replacing_open(
                make_merge_hold("h-verify", "sess-1", pr_key, &head, t0),
                t0,
            )
            .await
            .expect("insert hold");

        let tracker = HoldVerificationTracker::new();
        let pre_gen = tracker.next_read_generation();
        tracker.mark_hold_registered(&hold.id, hold.revision);
        let ready_pr = make_pr("acme/web-app#95", "jonas", &head, t0);

        let pre = verify_hold_revision(
            &store,
            &hold,
            obs(
                pre_gen,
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

        let cached = verify_hold_revision(
            &store,
            &hold,
            obs(
                tracker.next_read_generation(),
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

        let off = verify_hold_revision(
            &store,
            &hold,
            obs(
                tracker.next_read_generation(),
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
        let miss = verify_hold_revision(
            &store,
            &hold,
            obs(
                tracker.next_read_generation(),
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
        tracker.mark_hold_registered(&hold.id, hold.revision);
        let ready_pr = make_pr("acme/web-app#95", "jonas", &head, t0);

        let g_old = tracker.next_read_generation();
        let g_new = tracker.next_read_generation();
        let ok = verify_hold_revision(
            &store,
            &hold,
            obs(
                g_new,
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
                g_old,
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

            let res = verify_hold_revision(
                &store,
                &hold,
                HoldReadObservation {
                    generation: 2,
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
            let later = verify_hold_revision(
                &store,
                &hold,
                HoldReadObservation {
                    generation: 3,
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
        let refreshed = store
            .load_hold(hold.id.clone())
            .await
            .expect("load")
            .expect("exists");
        assert!(refreshed.heartbeat_at.expect("hb").as_second() >= t0.as_second() + 60);
        let sess = store.load_sessions().await.expect("sessions").remove(0);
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
}

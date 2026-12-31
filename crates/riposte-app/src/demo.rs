//! Deterministic offline `DemoBackend` for `--demo`, `riposte list --demo`, `riposte palette --demo`,
//! and golden TUI snapshot tests (`#14`/`#15`/`#17`).
//!
//! Uses a frozen local clock (Wednesday `2026-03-18 14:30 UTC`), strictly invented fixtures
//! (`acme/web-app`, `acme/api`, `acme/design-kit`, teams `WEB`, `API`, `KIT`, people Mina, Jonas,
//! and Aiko), and performs zero network, filesystem, or subprocess I/O.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use riposte_core::agent::{
    AgentActivity, AgentProvider, FinishMode, HoldActionKind, HoldReadinessEvidence, HoldRecord,
    HoldState, HoldVerification, MergeMethod, MergePlan, QuestionAnswer, QuestionOption,
    QuestionRecord, QuestionState, Role, StaleReason, WorkflowKind, is_valid_full_sha,
    resolve_session_signal,
};
use riposte_core::alert::format_tab_title;
use riposte_core::board::{BoardContext, DEFAULT_RESPOND_WITHIN_SECS, assign_team, classify_board};
use riposte_core::clean::clean_single_line;
use riposte_core::pull::{
    AuthorAssociation, CheckConclusion, CheckStatus, LandingOwner, Mergeability, PrEvent,
    PrEventKind, PrKey, PrLifecycleState, PullRequest, RepoMergeMethods, Review, ReviewRequest,
    ReviewThreadSummary, ReviewVerdict, Viewer, has_effective_approval, is_direct_merge_eligible,
    is_merge_ready, landing_owner, primary_role, should_clamp_default_finish_to_hold,
    viewer_can_land,
};
use riposte_core::week::{
    IsoWeek, ProviderParticipation, StuckPr, TrendDirection as CoreTrendDirection, WeekChartWindow,
    WeeklyMetricSeries, WeeklyMetrics, WorkingCalendar, anchored_chart_window,
    format_rounds_tenths, format_working_hours_tenths,
};
use tokio::sync::watch;

use crate::agent::{
    AgentCapabilities, AttachOutcome, ProviderReadiness, ProviderReadinessState,
    RepoFolderDiagnostic, SessionTarget, check_workflow_eligibility, resolve_next_launch,
};
use crate::backend::{
    ActionOutcome, ActionOutcomeKind, ActionOutcomeRecord, ActionStateSnapshot, AlertsSnapshot,
    AutoExposureSnapshot, BackendError, BackfillState, ConfigSnapshot, DashboardSnapshot,
    DirectMergeRequest, PrDetailSnapshot, RefreshSnapshot, ReportSnapshot, ReportStatus,
    SessionSnapshot, UiBackend, UserAction, WeekSnapshot, compute_observed_pr_counts,
    merge_newest_first_history,
};
use crate::config::{
    AgentConfig, AlertsConfig, Config, Keymap, LookConfig, MeConfig, RefreshConfig, RepoConfig,
    TeamConfig, UpdatesConfig, WatchConfig,
};
use crate::host::{ColorDepth, HostCapabilities, HostPlatform, RgbColor, TerminalAppearance};
use crate::program::BoxFuture;
use crate::report::{
    WeeklyReportFacts, build_weekly_report_facts, render_facts_only_markdown, verify_report_draft,
};
use crate::skills::sha256_hex;
use crate::store::{HoldDecision, SessionLaunchState, StoredSession};

/// Frozen demo instant: Wednesday `2026-03-18 14:30:00 UTC`.
pub const DEMO_FROZEN_EPOCH_SECS: i64 = 1_773_844_200;

/// Full 40-character demo commit SHA matching `docs/design.md`.
pub const DEMO_HOLD_SHA: &str = "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10";

/// Canonical current ISO week for the deterministic demo Week screen (`docs/design.md#week`).
pub const DEMO_ISO_WEEK: &str = "2026-W51";
const DEMO_WEEK_RANGE: &str = "14\u{2013}20 Dec 2026";

#[derive(Debug, Clone)]
struct DemoSavedReport {
    snapshot: ReportSnapshot,
    markdown: String,
    sha256_hex: String,
}

#[derive(Debug)]
struct DemoState {
    now: Timestamp,
    time_zone: TimeZone,
    viewer: Viewer,
    config: Config,
    settings: String,
    auto_exposure: Option<crate::config::AutoExposure>,
    next_exposure_id: u64,
    prs: BTreeMap<PrKey, PullRequest>,
    sessions: BTreeMap<String, StoredSession>,
    questions: BTreeMap<String, QuestionRecord>,
    holds: BTreeMap<String, HoldRecord>,
    provider_readiness: Vec<ProviderReadiness>,
    host: HostCapabilities,
    focused: bool,
    generation: u64,
    next_action_id: u64,
    next_session_seq: u64,
    last_outcome: Option<ActionOutcomeRecord>,
    week: WeekSnapshot,
    report: ReportSnapshot,
    saved_reports: BTreeMap<String, DemoSavedReport>,
}

/// Completely offline, deterministic [`UiBackend`] driving `--demo` and golden snapshot fixtures.
#[derive(Debug, Clone)]
pub struct DemoBackend {
    state: Arc<Mutex<DemoState>>,
    snapshot_tx: Arc<watch::Sender<Arc<DashboardSnapshot>>>,
}

impl Default for DemoBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl DemoBackend {
    /// Creates a new deterministic [`DemoBackend`] at Wednesday `2026-03-18 14:30 UTC` with zero
    /// external I/O.
    pub fn new() -> Self {
        let mut state = build_initial_demo_state();
        let initial_snapshot = Arc::new(state.build_snapshot());
        let (tx, _rx) = watch::channel(initial_snapshot);
        Self {
            state: Arc::new(Mutex::new(state)),
            snapshot_tx: Arc::new(tx),
        }
    }

    /// Returns the currently published deterministic [`DashboardSnapshot`].
    pub fn current_snapshot(&self) -> Arc<DashboardSnapshot> {
        self.snapshot_tx.borrow().clone()
    }

    /// Configures a simulated newly exposed `finish = "auto"` banner (useful for TUI golden tests).
    pub fn set_auto_exposure(&self, exposure: Option<AutoExposureSnapshot>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.auto_exposure = exposure.map(|e| crate::config::AutoExposure {
                exposure_id: e.exposure_id,
                teams: e.newly_exposed_teams,
                repos: e.newly_exposed_repos,
            });
            let snap = Arc::new(guard.build_snapshot());
            drop(guard);
            let _ = self.snapshot_tx.send_replace(snap);
        }
    }

    /// Toggles `[look].emoji` on the demo backend for preview/snapshot testing.
    pub fn set_emoji(&self, emoji: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.config.look.emoji = emoji;
            let snap = Arc::new(guard.build_snapshot());
            drop(guard);
            let _ = self.snapshot_tx.send_replace(snap);
        }
    }

    /// Configures whether the Friday-afternoon weekly report reminder is active (for tests).
    pub fn set_report_reminder_due(&self, reminder_due: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.report.reminder_due = reminder_due;
            let snap = Arc::new(guard.build_snapshot());
            drop(guard);
            let _ = self.snapshot_tx.send_replace(snap);
        }
    }

    /// Replaces the demo [`WeekSnapshot`] directly (useful for TUI golden snapshot fixtures).
    pub fn set_week_snapshot(&self, week: WeekSnapshot) {
        if let Ok(mut guard) = self.state.lock() {
            guard.week = week;
            let snap = Arc::new(guard.build_snapshot());
            drop(guard);
            let _ = self.snapshot_tx.send_replace(snap);
        }
    }

    /// Replaces the demo [`ReportSnapshot`] directly (useful for TUI golden snapshot fixtures).
    pub fn set_report_snapshot(&self, report: ReportSnapshot) {
        if let Ok(mut guard) = self.state.lock() {
            guard.report = report;
            let snap = Arc::new(guard.build_snapshot());
            drop(guard);
            let _ = self.snapshot_tx.send_replace(snap);
        }
    }

    /// Returns the verified in-memory `(markdown, sha256_hex)` produced by `WriteReport` for
    /// `iso_week`, if generated.
    pub fn saved_demo_report(&self, iso_week: &str) -> Option<(String, String)> {
        let key = clean_single_line(iso_week);
        self.state.lock().ok().and_then(|guard| {
            guard
                .saved_reports
                .get(&key)
                .map(|r| (r.markdown.clone(), r.sha256_hex.clone()))
        })
    }
}

impl UiBackend for DemoBackend {
    fn open_settings(&self) -> Result<crate::settings::SettingsDocument, String> {
        let state = self.state.lock().map_err(|_| "Demo unavailable")?;
        Ok(crate::settings::SettingsDocument::demo(
            state.settings.clone(),
        ))
    }

    fn save_settings(
        &self,
        original: &crate::settings::SettingsDocument,
        text: &str,
    ) -> Result<(), String> {
        let config = crate::settings::validate(text)?;
        let mut state = self.state.lock().map_err(|_| "Demo unavailable")?;
        if state.settings != original.text() {
            return Err("Demo settings changed. Reopen Settings.".into());
        }
        let DemoState {
            config: previous,
            auto_exposure,
            next_exposure_id,
            ..
        } = &mut *state;
        crate::config::update_exposure(previous, &config, auto_exposure, next_exposure_id);
        state.config = config;
        text.clone_into(&mut state.settings);
        let snapshot = Arc::new(state.build_snapshot());
        drop(state);
        self.snapshot_tx.send_replace(snapshot);
        Ok(())
    }

    fn subscribe(&self) -> watch::Receiver<Arc<DashboardSnapshot>> {
        self.snapshot_tx.subscribe()
    }

    fn dispatch(&self, action: UserAction) -> BoxFuture<'_, Result<ActionOutcome, BackendError>> {
        Box::pin(async move {
            let mut guard = self.state.lock().map_err(|_| BackendError::ActorClosed)?;
            let outcome = guard.apply_action(action);
            let snap = Arc::new(guard.build_snapshot());
            drop(guard);
            let _ = self.snapshot_tx.send_replace(snap);
            Ok(outcome)
        })
    }

    fn attach_handoff<'a>(
        &'a self,
        target: &'a SessionTarget,
    ) -> BoxFuture<'a, Result<AttachOutcome, BackendError>> {
        let target = target.clone();
        Box::pin(async move {
            let guard = self.state.lock().map_err(|_| BackendError::ActorClosed)?;
            let Some(session) = guard.sessions.get(&target.session_id) else {
                return Err(BackendError::Agent(
                    crate::agent::AgentError::SessionStaleOrEnded("Session ended.".to_owned()),
                ));
            };
            if session.stopped || session.pr_key != target.pr_key {
                return Err(BackendError::Agent(
                    crate::agent::AgentError::SessionStaleOrEnded("Session ended.".to_owned()),
                ));
            }
            let dest = session
                .rex_block_id
                .clone()
                .unwrap_or_else(|| session.pr_key.repo().to_owned());
            let session_clone = session.clone();
            drop(guard);
            Ok(AttachOutcome::FocusedRex {
                session: Box::new(session_clone),
                destination: dest,
            })
        })
    }

    fn report_preview(&self, iso_week: &str) -> Option<String> {
        self.saved_demo_report(iso_week)
            .map(|(markdown, _)| markdown)
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

impl DemoState {
    #[allow(clippy::too_many_lines)]
    fn apply_action(&mut self, action: UserAction) -> ActionOutcome {
        let action_id = self.next_action_id;
        self.next_action_id = self.next_action_id.saturating_add(1);

        let outcome = match action {
            UserAction::Refresh { force_pr } => force_pr.map_or_else(
                || ActionOutcome::Accepted {
                    message: "Refreshed demo board.".to_owned(),
                },
                |pr_key| ActionOutcome::Accepted {
                    message: format!("Refreshed {} (demo).", pr_key.slug()),
                },
            ),
            UserAction::RefreshProviderReadiness => ActionOutcome::Accepted {
                message: "Refreshed agent readiness (demo).".to_owned(),
            },
            UserAction::SetFocused { focused } => {
                self.focused = focused;
                ActionOutcome::Accepted {
                    message: if focused {
                        "Dashboard focused.".to_owned()
                    } else {
                        "Dashboard unfocused.".to_owned()
                    },
                }
            }
            UserAction::AcknowledgeAutoExposure { exposure_id } => {
                if self
                    .auto_exposure
                    .as_ref()
                    .is_some_and(|e| e.exposure_id == exposure_id)
                {
                    self.auto_exposure = None;
                    ActionOutcome::Accepted {
                        message: "Auto-finish warning acknowledged.".to_owned(),
                    }
                } else {
                    ActionOutcome::Stale {
                        message: "Auto-finish warning changed or already dismissed.".to_owned(),
                    }
                }
            }
            UserAction::StartWorkflow {
                pr_key,
                workflow,
                provider_override,
                finish_override,
            } => self.apply_start_workflow(&pr_key, workflow, provider_override, finish_override),
            UserAction::EmbeddedClosed { target, .. } | UserAction::StopSession { target } => {
                self.apply_stop_session(&target)
            }
            UserAction::AttachSession { target } => self.apply_attach_session(&target),
            UserAction::OpenBrowser { pr_key } => ActionOutcome::FocusedExternal {
                message: format!("Opened {} (demo)", pr_key.github_url()),
            },
            UserAction::OpenCommit { pr_key, sha } => pr_key.github_commit_url(&sha).map_or_else(
                || ActionOutcome::Refused {
                    message: "Invalid commit SHA for GitHub link.".to_owned(),
                },
                |url| ActionOutcome::FocusedExternal {
                    message: format!("Opened {url} (demo)"),
                },
            ),
            UserAction::OpenRelease { version } => ActionOutcome::FocusedExternal {
                message: format!("Opened {} (demo)", version.github_release_url()),
            },
            UserAction::AnswerQuestion { request } => self.apply_answer_question(request),
            UserAction::DecideHold { request } => self.apply_decide_hold(request),
            UserAction::MergePullRequest { request } => self.apply_merge_pull_request(&request),
            UserAction::LoadWeek { iso_week } => {
                let current_demo = IsoWeek::parse(DEMO_ISO_WEEK)
                    .unwrap_or_else(|_| IsoWeek::from_timestamp_in_tz(self.now, &self.time_zone));
                let parsed = iso_week.map_or(Ok(current_demo), |raw| {
                    let clean = clean_single_line(&raw);
                    if clean.is_empty() {
                        Ok(current_demo)
                    } else {
                        match IsoWeek::parse(&clean) {
                            Ok(w) if w > current_demo => {
                                Err("Cannot navigate past the current week.".to_owned())
                            }
                            Ok(w) => Ok(w),
                            Err(_) => {
                                Err(format!("Invalid ISO week {clean:?}; expected YYYY-WNN."))
                            }
                        }
                    }
                });
                match parsed {
                    Ok(target_week) => {
                        let week_id = target_week.to_string();
                        self.week = build_demo_week_snapshot(target_week, current_demo);
                        self.report = self.saved_reports.get(&week_id).map_or_else(
                            || ReportSnapshot {
                                iso_week: week_id.clone(),
                                reminder_due: false,
                                provider: self.config.agent.report,
                                status: ReportStatus::Absent,
                                local_path: None,
                                can_open: false,
                            },
                            |r| r.snapshot.clone(),
                        );
                        self.report.reminder_due = false;
                        ActionOutcome::Accepted {
                            message: format!("Loaded {week_id} (demo)."),
                        }
                    }
                    Err(message) => ActionOutcome::Refused { message },
                }
            }
            UserAction::WriteReport { iso_week } => {
                let current_demo = demo_current_iso_week();
                let clean_week = clean_single_line(&iso_week);
                let target_week = match IsoWeek::parse(&clean_week) {
                    Ok(w) if w <= current_demo => w,
                    Ok(_) => {
                        return ActionOutcome::Refused {
                            message: "Cannot draft a weekly report for a future week.".to_owned(),
                        };
                    }
                    Err(_) => {
                        return ActionOutcome::Refused {
                            message: format!("Invalid ISO week {clean_week:?}; expected YYYY-WNN."),
                        };
                    }
                };
                let week_id = target_week.to_string();
                let facts = build_demo_weekly_report_facts(target_week);
                let raw_md = render_facts_only_markdown(&facts);
                let verified = verify_report_draft(&raw_md, &facts);
                let digest = sha256_hex(verified.markdown.as_bytes());
                let status = if verified.needs_review {
                    ReportStatus::NeedsReview
                } else {
                    ReportStatus::FactsOnly
                };
                let reminder_due = if target_week == current_demo {
                    false
                } else {
                    self.report.reminder_due
                };
                // Pure in-memory demo mode NEVER fabricates a nonexistent filesystem path.
                let saved_snap = ReportSnapshot {
                    iso_week: week_id.clone(),
                    reminder_due,
                    provider: self.config.agent.report,
                    status,
                    local_path: None,
                    can_open: true,
                };
                self.saved_reports.insert(
                    week_id.clone(),
                    DemoSavedReport {
                        snapshot: saved_snap.clone(),
                        markdown: verified.markdown,
                        sha256_hex: digest,
                    },
                );
                self.week = build_demo_week_snapshot(target_week, current_demo);
                self.report = saved_snap;
                ActionOutcome::Accepted {
                    message: format!("Facts verified in memory for {week_id} (demo)."),
                }
            }
            UserAction::OpenReport { iso_week, .. } => {
                let clean_week = clean_single_line(&iso_week);
                self.saved_reports.get(&clean_week).map_or_else(
                    || ActionOutcome::Refused {
                        message: format!("No demo report generated for {clean_week} yet."),
                    },
                    |saved| ActionOutcome::FocusedExternal {
                        message: format!(
                            "Opened {clean_week} demo report in memory ({} bytes).",
                            saved.markdown.len()
                        ),
                    },
                )
            }
        };

        let (kind, message) = match &outcome {
            ActionOutcome::Accepted { message } => {
                (ActionOutcomeKind::Accepted, clean_single_line(message))
            }
            ActionOutcome::Refused { message } => {
                (ActionOutcomeKind::Refused, clean_single_line(message))
            }
            ActionOutcome::Stale { message } => {
                (ActionOutcomeKind::Stale, clean_single_line(message))
            }
            ActionOutcome::InteractiveHandoff { session, .. } => (
                ActionOutcomeKind::InteractiveHandoff,
                format!(
                    "Opening {} on {}...",
                    session.provider.display_name(),
                    session.pr_key.slug()
                ),
            ),
            ActionOutcome::FocusedExternal { message } => (
                ActionOutcomeKind::FocusedExternal,
                clean_single_line(message),
            ),
        };
        self.last_outcome = Some(ActionOutcomeRecord {
            action_id,
            kind,
            message,
            completed_at: self.now,
        });
        outcome
    }

    fn apply_start_workflow(
        &mut self,
        pr_key: &PrKey,
        workflow: WorkflowKind,
        provider_override: Option<AgentProvider>,
        finish_override: Option<FinishMode>,
    ) -> ActionOutcome {
        if let Some(existing) = self
            .sessions
            .values()
            .find(|s| !s.stopped && &s.pr_key == pr_key)
        {
            return ActionOutcome::FocusedExternal {
                message: format!(
                    "Focused {} on {} (demo).",
                    existing.provider.display_name(),
                    existing.pr_key.slug()
                ),
            };
        }

        let Some(pr) = self.prs.get(pr_key) else {
            return ActionOutcome::Refused {
                message: format!("Pull request {} not found.", pr_key.slug()),
            };
        };

        if let Err(err) =
            check_workflow_eligibility(workflow, pr, &self.viewer, &self.config.update_bots)
        {
            return ActionOutcome::Refused {
                message: clean_single_line(&err.to_string()),
            };
        }

        let rules = self.config.team_rules();
        let team_key = assign_team(&pr.key, &pr.title, &rules);
        let mut resolution =
            resolve_next_launch(&self.config, pr_key, team_key.as_deref(), provider_override);
        if should_clamp_default_finish_to_hold(pr, &self.viewer, &self.config.update_bots) {
            resolution.effective_finish = FinishMode::Hold;
        }
        let resolution = resolution.with_finish_override(finish_override);

        let seq = self.next_session_seq;
        self.next_session_seq = self.next_session_seq.saturating_add(1);
        let session_id = format!("demo-sess-{seq}");
        let activity = match workflow {
            WorkflowKind::Defend => AgentActivity::Working,
            WorkflowKind::Attack | WorkflowKind::Fleche => AgentActivity::Reviewing,
        };

        let session = StoredSession {
            session_id: session_id.clone(),
            pr_key: pr_key.clone(),
            provider: resolution.provider,
            role: workflow.role(),
            finish_mode: resolution.effective_finish,
            external_session_id: Some(format!("demo-ext-{seq}")),
            rex_block_id: Some(format!("demo-blk-{seq}")),
            activity: Some(activity),
            watching: false,
            terminal_prompt: None,
            stopped: false,
            launch_state: SessionLaunchState::Active,
            unexpected_exit_at: None,
            heartbeat_at: Some(self.now),
            state_changed_at: self.now,
            created_at: self.now,
            updated_at: self.now,
        };
        self.sessions.insert(session_id, session);

        ActionOutcome::Accepted {
            message: format!(
                "Started {} ({}, {}) on {} (demo).",
                resolution.provider.display_name(),
                workflow.role().as_str(),
                resolution.effective_finish.as_str(),
                pr_key.slug()
            ),
        }
    }

    fn apply_stop_session(&mut self, target: &SessionTarget) -> ActionOutcome {
        let Some(session) = self.sessions.get_mut(&target.session_id) else {
            return ActionOutcome::Stale {
                message: "Session ended. Nothing stopped.".to_owned(),
            };
        };
        if session.stopped || session.pr_key != target.pr_key {
            return ActionOutcome::Stale {
                message: "Session ended. Nothing stopped.".to_owned(),
            };
        }
        session.stopped = true;
        session.watching = false;
        session.activity = None;
        session.updated_at = self.now;
        let provider = session.provider;
        let slug = session.pr_key.slug();

        for hold in self.holds.values_mut() {
            if hold.session_id == target.session_id && hold.is_open() {
                hold.state = HoldState::Gone {
                    reason: Some("session stopped".to_owned()),
                };
            }
        }
        for question in self.questions.values_mut() {
            if question.session_id == target.session_id && question.is_open() {
                question.state = QuestionState::Settled;
            }
        }

        ActionOutcome::Accepted {
            message: format!("Stopped {} on {slug}.", provider.display_name()),
        }
    }

    fn apply_attach_session(&self, target: &SessionTarget) -> ActionOutcome {
        let Some(session) = self.sessions.get(&target.session_id) else {
            return ActionOutcome::Stale {
                message: "Session ended.".to_owned(),
            };
        };
        if session.stopped || session.pr_key != target.pr_key {
            return ActionOutcome::Stale {
                message: "Session ended.".to_owned(),
            };
        }
        ActionOutcome::FocusedExternal {
            message: format!(
                "Focused {} on {} (demo).",
                session.provider.display_name(),
                session.pr_key.slug()
            ),
        }
    }

    fn apply_answer_question(
        &mut self,
        request: crate::store::QuestionAnswerRequest,
    ) -> ActionOutcome {
        let Some(question) = self.questions.get_mut(&request.question_id) else {
            return ActionOutcome::Stale {
                message: "Already answered. Close to return.".to_owned(),
            };
        };
        if !question.can_accept_answer(&request.question_id, request.revision, &request.session_id)
        {
            return ActionOutcome::Stale {
                message: "Already answered. Close to return.".to_owned(),
            };
        }

        let cleaned_answer = match request.answer {
            QuestionAnswer::Option { option_id } => {
                if !question.options.iter().any(|opt| opt.id == option_id) {
                    return ActionOutcome::Refused {
                        message: format!("Option {option_id:?} is not valid for this question."),
                    };
                }
                QuestionAnswer::Option { option_id }
            }
            QuestionAnswer::CustomReply { text } => {
                let cleaned = clean_single_line(&text);
                if cleaned.is_empty() {
                    return ActionOutcome::Refused {
                        message: "Reply text cannot be empty.".to_owned(),
                    };
                }
                QuestionAnswer::CustomReply { text: cleaned }
            }
            QuestionAnswer::Delegated => QuestionAnswer::Delegated,
        };

        question.state = QuestionState::Answered;
        question.answer = Some(cleaned_answer);
        let session_id = question.session_id.clone();

        if let Some(session) = self.sessions.get_mut(&session_id) {
            session.activity = Some(AgentActivity::Reviewing);
            session.state_changed_at = self.now;
            session.updated_at = self.now;
        }

        ActionOutcome::Accepted {
            message: "Reply sent.".to_owned(),
        }
    }

    fn apply_decide_hold(&mut self, request: crate::store::HoldDecisionRequest) -> ActionOutcome {
        let Some(hold) = self.holds.get_mut(&request.hold_id) else {
            return ActionOutcome::Stale {
                message: "Plan changed. Nothing sent.".to_owned(),
            };
        };
        if hold.pr_key != request.pr_key || hold.revision != request.revision {
            return ActionOutcome::Stale {
                message: "Plan changed. Nothing sent.".to_owned(),
            };
        }
        let session_id = hold.session_id.clone();
        let provider_name = self
            .sessions
            .get(&session_id)
            .map_or("Agent", |s| s.provider.display_name());

        match request.decision {
            HoldDecision::Go => {
                if let Err(err) = hold.validate_for_go_at(
                    &request.hold_id,
                    request.revision,
                    &request.session_id,
                    &request.head_sha,
                    self.now,
                ) {
                    if matches!(err, riposte_core::agent::HoldValidationError::Expired) {
                        return ActionOutcome::Stale {
                            message: "Hold expired. Nothing sent.".to_owned(),
                        };
                    }
                    return ActionOutcome::Stale {
                        message: clean_single_line(&err.to_string()),
                    };
                }
                hold.state = HoldState::Approved;
                if let Some(session) = self.sessions.get_mut(&session_id) {
                    session.activity = Some(AgentActivity::Custom {
                        text: "finishing merge".to_owned(),
                    });
                    session.state_changed_at = self.now;
                    session.updated_at = self.now;
                }
                ActionOutcome::Accepted {
                    message: format!("Decision sent to {provider_name}."),
                }
            }
            HoldDecision::NotYet { note } => {
                if !hold.is_open() || hold.session_id != request.session_id {
                    return ActionOutcome::Stale {
                        message: "Plan changed. Nothing sent.".to_owned(),
                    };
                }
                if !is_valid_full_sha(&hold.head_sha) || !is_valid_full_sha(&request.head_sha) {
                    return ActionOutcome::Stale {
                        message: "Commit SHA is invalid. Nothing sent.".to_owned(),
                    };
                }
                if hold.head_sha != request.head_sha {
                    return ActionOutcome::Stale {
                        message: StaleReason::NewCommit {
                            latest_head_sha: None,
                        }
                        .sentence()
                        .to_owned(),
                    };
                }
                let cleaned_note = note
                    .map(|n| clean_single_line(&n))
                    .filter(|n| !n.is_empty());
                hold.state = HoldState::Deferred { note: cleaned_note };
                if let Some(session) = self.sessions.get_mut(&session_id) {
                    session.activity = None;
                    session.watching = true;
                    session.heartbeat_at = Some(self.now);
                    session.state_changed_at = self.now;
                    session.updated_at = self.now;
                }
                ActionOutcome::Accepted {
                    message: format!("{provider_name} will wait."),
                }
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn apply_merge_pull_request(&mut self, request: &DirectMergeRequest) -> ActionOutcome {
        if !is_valid_full_sha(&request.head_sha) {
            return ActionOutcome::Refused {
                message: "Cannot merge without a verified 40-character commit SHA.".to_owned(),
            };
        }
        let has_active_session = self
            .sessions
            .values()
            .any(|s| s.pr_key == request.pr_key && !s.stopped);
        let has_open_hold = self
            .holds
            .values()
            .any(|h| h.pr_key == request.pr_key && h.is_open());
        let has_open_question = self
            .questions
            .values()
            .any(|q| q.pr_key == request.pr_key && q.is_open());
        if has_active_session || has_open_hold || has_open_question {
            return ActionOutcome::Refused {
                message: "An active agent session is already handling this pull request."
                    .to_owned(),
            };
        }
        let maintainer_repos = self.config.maintainer_repos();
        let Some(pr) = self.prs.get_mut(&request.pr_key) else {
            return ActionOutcome::Stale {
                message: "Pull request is no longer available.".to_owned(),
            };
        };
        let role = primary_role(pr, &self.viewer, &self.config.update_bots);
        match role {
            Role::Lander => {
                return ActionOutcome::Refused {
                    message: "Use Flèche to review and merge bot package updates.".to_owned(),
                };
            }
            Role::Author => {
                if !viewer_can_land(pr, Role::Author, &maintainer_repos) {
                    return ActionOutcome::Refused {
                        message: "You do not have merge permission on this repository.".to_owned(),
                    };
                }
            }
            Role::Reviewer => {
                if landing_owner(pr, Role::Reviewer, &maintainer_repos) != LandingOwner::Maintainer
                {
                    return ActionOutcome::Refused {
                        message: "Direct merge is only available for your own or maintainer-landed pull requests."
                            .to_owned(),
                    };
                }
                if !viewer_can_land(pr, Role::Reviewer, &maintainer_repos) {
                    return ActionOutcome::Refused {
                        message: "You do not have merge permission on this repository.".to_owned(),
                    };
                }
            }
        }
        match pr.state {
            PrLifecycleState::Merged => {
                return ActionOutcome::Stale {
                    message: "Pull request is already merged.".to_owned(),
                };
            }
            PrLifecycleState::Closed => {
                return ActionOutcome::Stale {
                    message: "Pull request is closed. Nothing merged.".to_owned(),
                };
            }
            PrLifecycleState::Draft => {
                return ActionOutcome::Stale {
                    message: "Pull request is a draft. Nothing merged.".to_owned(),
                };
            }
            PrLifecycleState::Open => {}
        }
        if pr.head_sha != request.head_sha {
            return ActionOutcome::Stale {
                message: "New commit pushed. Nothing merged.".to_owned(),
            };
        }
        if pr.base_branch != request.base_branch {
            return ActionOutcome::Stale {
                message: "Target branch changed. Nothing merged.".to_owned(),
            };
        }
        if pr.in_merge_queue {
            return ActionOutcome::Stale {
                message: "Pull request is already in the merge queue.".to_owned(),
            };
        }
        if !is_merge_ready(pr) {
            return ActionOutcome::Stale {
                message: "Pull request is no longer ready to merge. Nothing merged.".to_owned(),
            };
        }
        if role == Role::Reviewer && !has_effective_approval(pr) {
            return ActionOutcome::Refused {
                message: "Approve this pull request before merging.".to_owned(),
            };
        }
        if !is_direct_merge_eligible(pr, role, &maintainer_repos, false, false, false) {
            return ActionOutcome::Refused {
                message: "Pull request is not eligible for direct merge.".to_owned(),
            };
        }
        if pr.merge_queue_enabled {
            if request.method.is_some() {
                return ActionOutcome::Stale {
                    message: "Target branch requires a merge queue. Reopen merge confirmation."
                        .to_owned(),
                };
            }
            pr.in_merge_queue = true;
            pr.updated_at = self.now;
            return ActionOutcome::Accepted {
                message: format!(
                    "Added {} to the merge queue for {} (demo).",
                    request.pr_key.slug(),
                    clean_single_line(&pr.base_branch)
                ),
            };
        }
        let Some(method) = request.method else {
            return ActionOutcome::Refused {
                message: "Choose a merge method before confirming.".to_owned(),
            };
        };
        let Some(allowed) = pr.repo_merge_methods else {
            return ActionOutcome::Refused {
                message: "Repository merge settings are unavailable.".to_owned(),
            };
        };
        if !allowed.allows(method) {
            return ActionOutcome::Stale {
                message: "Selected merge method is not allowed by this repository.".to_owned(),
            };
        }

        let target_base = clean_single_line(&pr.base_branch);
        pr.state = PrLifecycleState::Merged;
        pr.merged_at = Some(self.now);
        pr.updated_at = self.now;
        pr.timeline.push(PrEvent {
            id: format!("demo-merge-{}", request.pr_key.number()),
            at: self.now,
            kind: PrEventKind::Merged {
                by: Some(self.viewer.login.clone()),
            },
        });
        ActionOutcome::Accepted {
            message: format!(
                "Merged {} into {target_base} (demo).",
                request.pr_key.slug()
            ),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn build_snapshot(&mut self) -> DashboardSnapshot {
        self.generation = self.generation.saturating_add(1);

        let mut open_hold_by_session: BTreeMap<String, HoldRecord> = BTreeMap::new();
        let mut open_hold_by_pr: BTreeMap<PrKey, HoldRecord> = BTreeMap::new();
        for hold in self.holds.values() {
            if hold.is_open() {
                open_hold_by_session.insert(hold.session_id.clone(), hold.clone());
                open_hold_by_pr.insert(hold.pr_key.clone(), hold.clone());
            }
        }

        let mut open_question_by_session: BTreeMap<String, QuestionRecord> = BTreeMap::new();
        let mut open_question_by_pr: BTreeMap<PrKey, QuestionRecord> = BTreeMap::new();
        for question in self.questions.values() {
            if question.is_open() {
                open_question_by_session.insert(question.session_id.clone(), question.clone());
                open_question_by_pr.insert(question.pr_key.clone(), question.clone());
            }
        }

        let active_sessions: Vec<StoredSession> = self
            .sessions
            .values()
            .filter(|s| !s.stopped)
            .cloned()
            .collect();
        let mut agent_states = Vec::with_capacity(active_sessions.len());
        let mut session_by_pr: BTreeMap<PrKey, StoredSession> = BTreeMap::new();
        for sess in &active_sessions {
            let q = open_question_by_session.get(&sess.session_id).cloned();
            let h = open_hold_by_session.get(&sess.session_id).cloned();
            agent_states.push(sess.clone().into_agent_state(q, h));
            session_by_pr
                .entry(sess.pr_key.clone())
                .or_insert_with(|| sess.clone());
        }

        let prs: Vec<PullRequest> = self.prs.values().cloned().collect();
        let team_rules = self.config.team_rules();
        let configured_repos = self.config.configured_repos();
        let maintainer_repos = self.config.maintainer_repos();
        let calendar =
            WorkingCalendar::new(self.config.me.working_schedule(), self.time_zone.clone());
        let ctx = BoardContext {
            viewer: &self.viewer,
            teams: &team_rules,
            configured_repos: &configured_repos,
            maintainer_repos: &maintainer_repos,
            update_bots: &self.config.update_bots,
            calendar: &calendar,
            respond_within_secs: self.config.me.respond_within_secs,
            now: self.now,
        };
        let board = classify_board(&prs, &agent_states, &ctx);

        let mut pr_details = BTreeMap::new();
        for pr in &prs {
            let history = merge_newest_first_history(&pr.timeline, &[]);
            let observed = compute_observed_pr_counts(pr, &history, &calendar);
            let open_hold = open_hold_by_pr.get(&pr.key).cloned();
            let hold_verification = open_hold.as_ref().map(|h| h.verification.clone());
            let open_question = open_question_by_pr.get(&pr.key).cloned();

            let session = session_by_pr.get(&pr.key).map(|stored| {
                let q = open_question_by_session.get(&stored.session_id).cloned();
                let h = open_hold_by_session.get(&stored.session_id).cloned();
                let signal =
                    resolve_session_signal(&stored.clone().into_agent_state(q, h), self.now);
                let host_destination = stored.rex_block_id.clone().map(|b| format!("Rex {b}"));
                SessionSnapshot {
                    session: stored.clone(),
                    signal,
                    can_attach: !stored.stopped,
                    can_stop: !stored.stopped,
                    host_destination,
                    fallback_hint: None,
                }
            });

            let team_key = assign_team(&pr.key, &pr.title, &team_rules);
            let mut next_launch =
                resolve_next_launch(&self.config, &pr.key, team_key.as_deref(), None);
            if should_clamp_default_finish_to_hold(pr, &self.viewer, &self.config.update_bots) {
                next_launch.effective_finish = FinishMode::Hold;
            }
            let repo_diagnostic = demo_repo_diagnostic(&self.config, &pr.key);

            pr_details.insert(
                pr.key.clone(),
                PrDetailSnapshot {
                    pr_key: pr.key.clone(),
                    detail_refreshed_at: Some(self.now),
                    pull_request: pr.clone(),
                    history,
                    observed,
                    open_question,
                    open_hold,
                    hold_verification,
                    session,
                    next_launch,
                    repo_diagnostic,
                },
            );
        }

        let needs_you_count = board.all_needs_you_count;
        let tab_title = format_tab_title(needs_you_count, self.config.look.emoji);

        DashboardSnapshot {
            generation: self.generation,
            captured_at: self.now,
            config: ConfigSnapshot {
                team_keys: self.config.team_keys(),
                repo_mappings: self.config.repos.clone(),
                keymap: self.config.keys.clone(),
                emoji: self.config.look.emoji,
                motion: self.config.look.motion,
                agent_tab_owner: self.config.look.agent_tab_owner,
                updates_check: self.config.updates.check,
                refresh_focused_secs: self.config.refresh.focused_secs,
                refresh_unfocused_secs: self.config.refresh.unfocused_secs,
                watch: self.config.watch,
                alerts: self.config.alerts,
                respond_within_secs: self.config.me.respond_within_secs,
                working_schedule: self.config.me.working_schedule(),
                reload_error: None,
                auto_exposure: self.auto_exposure.as_ref().map(Into::into),
            },
            refresh: RefreshSnapshot {
                has_cache: true,
                last_complete_refresh_at: Some(self.now),
                refreshing: false,
                offline_since: None,
                signed_out: false,
                rate_limited: false,
                rate_limit_retry_at: None,
                rate_limit_remaining: Some(4_850),
                viewer_login: Some(self.viewer.login.clone()),
            },
            board,
            pr_details,
            provider_readiness: self.provider_readiness.clone(),
            alerts: AlertsSnapshot {
                needs_you_count,
                tab_title,
                quiet_active: false,
                deferred_count: 0,
                last_alert: None,
                alert_feed: Vec::new(),
                alert_feed_overflow: None,
            },
            action_state: ActionStateSnapshot {
                pending_action_id: None,
                last_outcome: self.last_outcome.clone(),
            },
            host: self.host.clone(),
            week: self.week.clone(),
            report: self.report.clone(),
            is_demo: true,
        }
    }
}

fn demo_repo_diagnostic(config: &Config, pr_key: &PrKey) -> RepoFolderDiagnostic {
    config.repo_for(pr_key).map_or_else(
        || RepoFolderDiagnostic::MissingRepoMapping {
            repo_slug: pr_key.repo_slug(),
        },
        |repo| RepoFolderDiagnostic::Mapped {
            repo_slug: pr_key.repo_slug(),
            folder: PathBuf::from(&repo.folder),
            rex_session: repo.rex_session.clone(),
        },
    )
}

fn demo_ts(offset_secs: i64) -> Timestamp {
    Timestamp::from_second(DEMO_FROZEN_EPOCH_SECS + offset_secs).unwrap_or(Timestamp::UNIX_EPOCH)
}

fn demo_key(owner: &str, repo: &str, number: u64) -> PrKey {
    PrKey::new(owner, repo, number).unwrap_or_else(|_| {
        // Unreachable for static validated invented demo keys.
        PrKey::new("acme", "web-app", 1).unwrap_or_else(|_| unreachable_fallback_key())
    })
}

fn unreachable_fallback_key() -> PrKey {
    // Only reachable if "acme"/"web-app"/1 ever failed validation (impossible).
    #[allow(clippy::option_if_let_else)]
    if let Ok(k) = PrKey::new("acme", "api", 1) {
        k
    } else {
        // Structurally unreachable because "acme", "api", 1 are statically valid.
        loop {
            std::hint::spin_loop();
        }
    }
}

#[allow(clippy::too_many_lines)]
fn build_initial_demo_state() -> DemoState {
    let now = demo_ts(0);
    let viewer = Viewer::with_teams("jonas", vec!["web-team".to_owned(), "api-team".to_owned()]);

    // Config showcases all three winning provider sources:
    // - acme/api -> Codex (Repo) -> Antigravity (Team API) -> Claude (Default)
    // - acme/design-kit -> Grok (Team KIT) -> Claude (Default)
    // - acme/web-app -> Claude (Default)
    let config = build_demo_config();

    let mut prs = BTreeMap::new();
    let mut sessions = BTreeMap::new();
    let mut questions = BTreeMap::new();
    let mut holds = BTreeMap::new();

    // -----------------------------------------------------------------------
    // Group 1: Needs you (3 PRs)
    // -----------------------------------------------------------------------

    // 1a. Overdue verified hold (Claude) with distinct review_lines AND merge_plan!
    // Created 2026-03-17 13:30 UTC -> 9 working hours by 2026-03-18 14:30 UTC (Overdue · 9h!).
    let k_web95 = demo_key("acme", "web-app", 95);
    let hold_created_at = demo_ts(-25 * 3_600);
    prs.insert(
        k_web95.clone(),
        PullRequest {
            key: k_web95.clone(),
            title: "WEB-311 Mark months held".to_owned(),
            author: "jonas".to_owned(),
            author_is_bot: false,
            overview_viewer_involved: false,
            detail_loaded: true,
            state: PrLifecycleState::Open,
            created_at: demo_ts(-28 * 3_600),
            updated_at: demo_ts(-10 * 60),
            ready_at: Some(demo_ts(-28 * 3_600)),
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: DEMO_HOLD_SHA.to_owned(),
            head_pushed_at: Some(demo_ts(-3 * 3_600)),
            checks: Some(vec![
                CheckStatus::required("ci/test", CheckConclusion::Passing),
                CheckStatus::required("ci/lint", CheckConclusion::Passing),
            ]),
            mergeability: Mergeability::Mergeable,
            review_decision: None,
            required_approvals: 1,
            reviews: vec![Review {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::Approved,
                submitted_at: demo_ts(-20 * 60),
                is_bot: false,
                commit_sha: Some(DEMO_HOLD_SHA.to_owned()),
            }],
            review_requests: Vec::new(),
            review_requests_total: None,
            review_requests_truncated: false,
            resolved_threads: 3,
            total_threads: 3,
            review_threads: vec![
                ReviewThreadSummary {
                    id: Some("demo-web95-t1".to_owned()),
                    is_resolved: true,
                    author: Some("mina".to_owned()),
                },
                ReviewThreadSummary {
                    id: Some("demo-web95-t2".to_owned()),
                    is_resolved: true,
                    author: Some("mina".to_owned()),
                },
                ReviewThreadSummary {
                    id: Some("demo-web95-t3".to_owned()),
                    is_resolved: true,
                    author: Some("mina".to_owned()),
                },
            ],
            threads_truncated: false,
            reviews_truncated: false,
            repo_merge_methods: Some(RepoMergeMethods::all_allowed(Some(MergeMethod::Squash))),
            merge_queue_enabled: false,
            in_merge_queue: false,
            viewer_permission: None,
            author_association: None,
            is_cross_repository: false,
            timeline: vec![
                PrEvent {
                    id: "web95-1".to_owned(),
                    at: demo_ts(-3 * 3_600),
                    kind: PrEventKind::CommitPushed {
                        sha: DEMO_HOLD_SHA.to_owned(),
                        author: "jonas".to_owned(),
                    },
                },
                PrEvent {
                    id: "web95-2".to_owned(),
                    at: demo_ts(-95 * 60),
                    kind: PrEventKind::ReviewSubmitted {
                        author: "mina".to_owned(),
                        verdict: ReviewVerdict::ChangesRequested,
                        is_bot: false,
                        points_raised: 3,
                    },
                },
                PrEvent {
                    id: "web95-3".to_owned(),
                    at: demo_ts(-55 * 60),
                    kind: PrEventKind::CommitPushed {
                        sha: DEMO_HOLD_SHA.to_owned(),
                        author: "jonas".to_owned(),
                    },
                },
                PrEvent {
                    id: "web95-4".to_owned(),
                    at: demo_ts(-20 * 60),
                    kind: PrEventKind::ReviewSubmitted {
                        author: "mina".to_owned(),
                        verdict: ReviewVerdict::Approved,
                        is_bot: false,
                        points_raised: 0,
                    },
                },
            ],
        },
    );
    sessions.insert(
        "demo-sess-claude".to_owned(),
        StoredSession {
            session_id: "demo-sess-claude".to_owned(),
            pr_key: k_web95.clone(),
            provider: AgentProvider::Claude,
            role: Role::Author,
            finish_mode: FinishMode::Hold,
            external_session_id: Some("claude-demo-95".to_owned()),
            rex_block_id: Some("blk-web-95".to_owned()),
            activity: None,
            watching: false,
            terminal_prompt: None,
            stopped: false,
            launch_state: SessionLaunchState::Active,
            unexpected_exit_at: None,
            heartbeat_at: Some(now),
            state_changed_at: hold_created_at,
            created_at: demo_ts(-26 * 3_600),
            updated_at: now,
        },
    );
    holds.insert(
        "demo-hold-95".to_owned(),
        HoldRecord {
            id: "demo-hold-95".to_owned(),
            revision: 1,
            session_id: "demo-sess-claude".to_owned(),
            pr_key: k_web95,
            head_sha: DEMO_HOLD_SHA.to_owned(),
            action_kind: HoldActionKind::ApproveAndMerge,
            review_lines: vec![
                "Verified monthly hold boundaries and rollback tests.".to_owned(),
                "All three review points from Mina are resolved.".to_owned(),
            ],
            merge_plan: Some(MergePlan {
                method: MergeMethod::Squash,
                base_branch: "main".to_owned(),
                summary: Some("Squash WEB-311 Mark months held into main".to_owned()),
            }),
            impact: Some("Deploys web-app after merge".to_owned()),
            readiness_evidence: Some(HoldReadinessEvidence {
                head_sha: DEMO_HOLD_SHA.to_owned(),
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
            created_at: hold_created_at,
            heartbeat_at: Some(now),
        },
    );

    // 1b. Open question (Antigravity) with 3 ordered options and recommendation first.
    let k_api121 = demo_key("acme", "api", 121);
    let q_created_at = demo_ts(-45 * 60);
    prs.insert(
        k_api121.clone(),
        PullRequest {
            key: k_api121.clone(),
            title: "API-408 Export history".to_owned(),
            author: "mina".to_owned(),
            author_is_bot: false,
            overview_viewer_involved: false,
            detail_loaded: true,
            state: PrLifecycleState::Open,
            created_at: demo_ts(-3 * 3_600),
            updated_at: demo_ts(-45 * 60),
            ready_at: Some(demo_ts(-3 * 3_600)),
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: "7a1d88f29e0411a4499b56c0a556ea2193eb5d11".to_owned(),
            head_pushed_at: Some(demo_ts(-90 * 60)),
            checks: Some(vec![CheckStatus::required(
                "ci/api",
                CheckConclusion::Passing,
            )]),
            mergeability: Mergeability::Blocked,
            review_decision: None,
            required_approvals: 1,
            reviews: vec![Review {
                author: "jonas".to_owned(),
                verdict: ReviewVerdict::Commented,
                submitted_at: demo_ts(-60 * 60),
                is_bot: false,
                commit_sha: None,
            }],
            review_requests: vec![ReviewRequest::Direct {
                login: "jonas".to_owned(),
                requested_at: Some(demo_ts(-2 * 3_600)),
            }],
            review_requests_total: None,
            review_requests_truncated: false,
            resolved_threads: 1,
            total_threads: 2,
            review_threads: vec![
                ReviewThreadSummary {
                    id: Some("demo-api121-t1".to_owned()),
                    is_resolved: true,
                    author: Some("jonas".to_owned()),
                },
                ReviewThreadSummary {
                    id: Some("demo-api121-t2".to_owned()),
                    is_resolved: false,
                    author: Some("jonas".to_owned()),
                },
            ],
            threads_truncated: false,
            reviews_truncated: false,
            repo_merge_methods: Some(RepoMergeMethods::all_allowed(Some(MergeMethod::Squash))),
            merge_queue_enabled: false,
            in_merge_queue: false,
            viewer_permission: None,
            author_association: Some(AuthorAssociation::Member),
            is_cross_repository: false,
            timeline: vec![
                PrEvent {
                    id: "api121-1".to_owned(),
                    at: demo_ts(-90 * 60),
                    kind: PrEventKind::CommitPushed {
                        sha: "7a1d88f29e0411a4499b56c0a556ea2193eb5d11".to_owned(),
                        author: "mina".to_owned(),
                    },
                },
                PrEvent {
                    id: "api121-2".to_owned(),
                    at: demo_ts(-60 * 60),
                    kind: PrEventKind::ReviewSubmitted {
                        author: "jonas".to_owned(),
                        verdict: ReviewVerdict::Commented,
                        is_bot: false,
                        points_raised: 2,
                    },
                },
            ],
        },
    );
    sessions.insert(
        "demo-sess-agy".to_owned(),
        StoredSession {
            session_id: "demo-sess-agy".to_owned(),
            pr_key: k_api121.clone(),
            provider: AgentProvider::Antigravity,
            role: Role::Reviewer,
            finish_mode: FinishMode::Hold,
            external_session_id: Some("agy-demo-121".to_owned()),
            rex_block_id: Some("blk-api-121".to_owned()),
            activity: Some(AgentActivity::Reviewing),
            watching: false,
            terminal_prompt: None,
            stopped: false,
            launch_state: SessionLaunchState::Active,
            unexpected_exit_at: None,
            heartbeat_at: Some(now),
            state_changed_at: q_created_at,
            created_at: demo_ts(-2 * 3_600),
            updated_at: now,
        },
    );
    questions.insert(
        "demo-q-121".to_owned(),
        QuestionRecord {
            id: "demo-q-121".to_owned(),
            revision: 1,
            session_id: "demo-sess-agy".to_owned(),
            pr_key: k_api121,
            state: QuestionState::Open,
            prompt: "Include archives?".to_owned(),
            context: Some(
                "Mina expects archived items.\nTwo integrations depend on the current export format."
                    .to_owned(),
            ),
            options: vec![
                QuestionOption {
                    id: "opt-1".to_owned(),
                    label: "Leave them out".to_owned(),
                    explanation: Some("Keeps both integrations working.".to_owned()),
                    recommended: true,
                },
                QuestionOption {
                    id: "opt-2".to_owned(),
                    label: "Include them".to_owned(),
                    explanation: Some("Matches Mina's request directly.".to_owned()),
                    recommended: false,
                },
                QuestionOption {
                    id: "opt-3".to_owned(),
                    label: "Add an opt-in query flag".to_owned(),
                    explanation: Some(
                        "Preserves existing integrations while exposing archived items."
                            .to_owned(),
                    ),
                    recommended: false,
                },
            ],
            independent_work: Some("Antigravity is testing the export.".to_owned()),
            answer: None,
            created_at: q_created_at,
        },
    );

    // 1c. Bot package update ready to land (no active session -> exercises launching /fleche).
    let k_kit64 = demo_key("acme", "design-kit", 64);
    prs.insert(
        k_kit64.clone(),
        PullRequest {
            key: k_kit64,
            title: "Update tokens to 4.2.1".to_owned(),
            author: "renovate[bot]".to_owned(),
            author_is_bot: true,
            overview_viewer_involved: false,
            detail_loaded: true,
            state: PrLifecycleState::Open,
            created_at: demo_ts(-2 * 3_600),
            updated_at: demo_ts(-18 * 60),
            ready_at: Some(demo_ts(-2 * 3_600)),
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: "44b21ca49786adc0a21b56c0a556ea2193eb5d12".to_owned(),
            head_pushed_at: Some(demo_ts(-18 * 60)),
            checks: Some(vec![CheckStatus::required(
                "ci/tokens",
                CheckConclusion::Passing,
            )]),
            mergeability: Mergeability::Mergeable,
            review_decision: None,
            required_approvals: 0,
            reviews: Vec::new(),
            review_requests: Vec::new(),
            review_requests_total: None,
            review_requests_truncated: false,
            resolved_threads: 0,
            total_threads: 0,
            review_threads: Vec::new(),
            threads_truncated: false,
            reviews_truncated: false,
            repo_merge_methods: Some(RepoMergeMethods::all_allowed(Some(MergeMethod::Squash))),
            merge_queue_enabled: false,
            in_merge_queue: false,
            viewer_permission: None,
            author_association: None,
            is_cross_repository: false,
            timeline: vec![PrEvent {
                id: "kit64-1".to_owned(),
                at: demo_ts(-18 * 60),
                kind: PrEventKind::CommitPushed {
                    sha: "44b21ca49786adc0a21b56c0a556ea2193eb5d12".to_owned(),
                    author: "renovate[bot]".to_owned(),
                },
            }],
        },
    );

    // -----------------------------------------------------------------------
    // Group 2: Delegated (2 PRs: Codex checking fixes + Grok watching)
    // -----------------------------------------------------------------------

    let k_api118 = demo_key("acme", "api", 118);
    prs.insert(
        k_api118.clone(),
        PullRequest {
            key: k_api118.clone(),
            title: "API-402 Retry webhook".to_owned(),
            author: "aiko".to_owned(),
            author_is_bot: false,
            overview_viewer_involved: false,
            detail_loaded: true,
            state: PrLifecycleState::Open,
            created_at: demo_ts(-4 * 3_600),
            updated_at: demo_ts(-15 * 60),
            ready_at: Some(demo_ts(-4 * 3_600)),
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: "55c92ab49786adc0a21b56c0a556ea2193eb5d13".to_owned(),
            head_pushed_at: Some(demo_ts(-15 * 60)),
            checks: Some(vec![CheckStatus::required(
                "ci/api",
                CheckConclusion::Passing,
            )]),
            mergeability: Mergeability::Blocked,
            review_decision: None,
            required_approvals: 1,
            reviews: vec![Review {
                author: "jonas".to_owned(),
                verdict: ReviewVerdict::ChangesRequested,
                submitted_at: demo_ts(-90 * 60),
                is_bot: false,
                commit_sha: None,
            }],
            review_requests: Vec::new(),
            review_requests_total: None,
            review_requests_truncated: false,
            resolved_threads: 3,
            total_threads: 4,
            review_threads: vec![
                ReviewThreadSummary {
                    id: Some("demo-api118-t1".to_owned()),
                    is_resolved: true,
                    author: Some("jonas".to_owned()),
                },
                ReviewThreadSummary {
                    id: Some("demo-api118-t2".to_owned()),
                    is_resolved: true,
                    author: Some("jonas".to_owned()),
                },
                ReviewThreadSummary {
                    id: Some("demo-api118-t3".to_owned()),
                    is_resolved: true,
                    author: Some("jonas".to_owned()),
                },
                ReviewThreadSummary {
                    id: Some("demo-api118-t4".to_owned()),
                    is_resolved: false,
                    author: Some("jonas".to_owned()),
                },
            ],
            threads_truncated: false,
            reviews_truncated: false,
            repo_merge_methods: Some(RepoMergeMethods::all_allowed(Some(MergeMethod::Squash))),
            merge_queue_enabled: false,
            in_merge_queue: false,
            viewer_permission: None,
            author_association: Some(AuthorAssociation::Member),
            is_cross_repository: false,
            timeline: vec![
                PrEvent {
                    id: "api118-1".to_owned(),
                    at: demo_ts(-90 * 60),
                    kind: PrEventKind::ReviewSubmitted {
                        author: "jonas".to_owned(),
                        verdict: ReviewVerdict::ChangesRequested,
                        is_bot: false,
                        points_raised: 4,
                    },
                },
                PrEvent {
                    id: "api118-2".to_owned(),
                    at: demo_ts(-15 * 60),
                    kind: PrEventKind::CommitPushed {
                        sha: "55c92ab49786adc0a21b56c0a556ea2193eb5d13".to_owned(),
                        author: "aiko".to_owned(),
                    },
                },
            ],
        },
    );
    sessions.insert(
        "demo-sess-codex".to_owned(),
        StoredSession {
            session_id: "demo-sess-codex".to_owned(),
            pr_key: k_api118,
            provider: AgentProvider::Codex,
            role: Role::Reviewer,
            finish_mode: FinishMode::Hold,
            external_session_id: Some("codex-demo-118".to_owned()),
            rex_block_id: Some("blk-api-118".to_owned()),
            activity: Some(AgentActivity::CheckingFixes),
            watching: false,
            terminal_prompt: None,
            stopped: false,
            launch_state: SessionLaunchState::Active,
            unexpected_exit_at: None,
            heartbeat_at: Some(now),
            state_changed_at: demo_ts(-15 * 60),
            created_at: demo_ts(-2 * 3_600),
            updated_at: now,
        },
    );

    let k_web98 = demo_key("acme", "web-app", 98);
    prs.insert(
        k_web98.clone(),
        PullRequest {
            key: k_web98.clone(),
            title: "WEB-319 Date picker".to_owned(),
            author: "jonas".to_owned(),
            author_is_bot: false,
            overview_viewer_involved: false,
            detail_loaded: true,
            state: PrLifecycleState::Open,
            created_at: demo_ts(-2 * 3_600),
            updated_at: demo_ts(-10 * 60),
            ready_at: Some(demo_ts(-2 * 3_600)),
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: "66d92ab49786adc0a21b56c0a556ea2193eb5d14".to_owned(),
            head_pushed_at: Some(demo_ts(-10 * 60)),
            checks: Some(vec![CheckStatus::required(
                "ci/test",
                CheckConclusion::Passing,
            )]),
            mergeability: Mergeability::Blocked,
            review_decision: None,
            required_approvals: 1,
            reviews: Vec::new(),
            review_requests: vec![ReviewRequest::Direct {
                login: "Mina".to_owned(),
                requested_at: Some(demo_ts(-10 * 60)),
            }],
            review_requests_total: None,
            review_requests_truncated: false,
            resolved_threads: 2,
            total_threads: 2,
            review_threads: vec![
                ReviewThreadSummary {
                    id: Some("demo-web98-t1".to_owned()),
                    is_resolved: true,
                    author: Some("mina".to_owned()),
                },
                ReviewThreadSummary {
                    id: Some("demo-web98-t2".to_owned()),
                    is_resolved: true,
                    author: Some("mina".to_owned()),
                },
            ],
            threads_truncated: false,
            reviews_truncated: false,
            repo_merge_methods: Some(RepoMergeMethods::all_allowed(Some(MergeMethod::Squash))),
            merge_queue_enabled: false,
            in_merge_queue: false,
            viewer_permission: None,
            author_association: None,
            is_cross_repository: false,
            timeline: vec![PrEvent {
                id: "web98-1".to_owned(),
                at: demo_ts(-10 * 60),
                kind: PrEventKind::CommitPushed {
                    sha: "66d92ab49786adc0a21b56c0a556ea2193eb5d14".to_owned(),
                    author: "jonas".to_owned(),
                },
            }],
        },
    );
    sessions.insert(
        "demo-sess-grok".to_owned(),
        StoredSession {
            session_id: "demo-sess-grok".to_owned(),
            pr_key: k_web98,
            provider: AgentProvider::Grok,
            role: Role::Author,
            finish_mode: FinishMode::Hold,
            external_session_id: Some("grok-demo-98".to_owned()),
            rex_block_id: Some("blk-web-98".to_owned()),
            activity: None,
            watching: true,
            terminal_prompt: None,
            stopped: false,
            launch_state: SessionLaunchState::Active,
            unexpected_exit_at: None,
            heartbeat_at: Some(now),
            state_changed_at: demo_ts(-10 * 60),
            created_at: demo_ts(-30 * 60),
            updated_at: now,
        },
    );

    // -----------------------------------------------------------------------
    // Group 3: Waiting (2 PRs)
    // -----------------------------------------------------------------------

    let k_web99 = demo_key("acme", "web-app", 99);
    prs.insert(
        k_web99.clone(),
        PullRequest {
            key: k_web99,
            title: "WEB-324 Sidebar width".to_owned(),
            author: "jonas".to_owned(),
            author_is_bot: false,
            overview_viewer_involved: false,
            detail_loaded: true,
            state: PrLifecycleState::Open,
            created_at: demo_ts(-30 * 60),
            updated_at: demo_ts(-5 * 60),
            ready_at: Some(demo_ts(-30 * 60)),
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: "77e92ab49786adc0a21b56c0a556ea2193eb5d15".to_owned(),
            head_pushed_at: Some(demo_ts(-5 * 60)),
            checks: Some(vec![CheckStatus::required(
                "ci/test",
                CheckConclusion::Pending,
            )]),
            mergeability: Mergeability::Mergeable,
            review_decision: None,
            required_approvals: 1,
            reviews: Vec::new(),
            review_requests: Vec::new(),
            review_requests_total: None,
            review_requests_truncated: false,
            resolved_threads: 0,
            total_threads: 0,
            review_threads: Vec::new(),
            threads_truncated: false,
            reviews_truncated: false,
            repo_merge_methods: Some(RepoMergeMethods::all_allowed(Some(MergeMethod::Squash))),
            merge_queue_enabled: false,
            in_merge_queue: false,
            viewer_permission: None,
            author_association: None,
            is_cross_repository: false,
            timeline: Vec::new(),
        },
    );

    let k_kit72 = demo_key("acme", "design-kit", 72);
    prs.insert(
        k_kit72.clone(),
        PullRequest {
            key: k_kit72,
            title: "KIT-90 Form labels".to_owned(),
            author: "jonas".to_owned(),
            author_is_bot: false,
            overview_viewer_involved: false,
            detail_loaded: true,
            state: PrLifecycleState::Open,
            created_at: demo_ts(-25 * 60),
            updated_at: demo_ts(-4 * 60),
            ready_at: Some(demo_ts(-25 * 60)),
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: "88f92ab49786adc0a21b56c0a556ea2193eb5d16".to_owned(),
            head_pushed_at: Some(demo_ts(-4 * 60)),
            checks: Some(vec![CheckStatus::required(
                "ci/tokens",
                CheckConclusion::Passing,
            )]),
            mergeability: Mergeability::Blocked,
            review_decision: None,
            required_approvals: 1,
            reviews: Vec::new(),
            review_requests: vec![
                ReviewRequest::Direct {
                    login: "Aiko".to_owned(),
                    requested_at: Some(demo_ts(-4 * 60)),
                },
                ReviewRequest::Team {
                    team_slug: "WEB".to_owned(),
                    requested_at: Some(demo_ts(-4 * 60)),
                },
            ],
            review_requests_total: Some(2),
            review_requests_truncated: false,
            resolved_threads: 0,
            total_threads: 0,
            review_threads: Vec::new(),
            threads_truncated: false,
            reviews_truncated: false,
            repo_merge_methods: Some(RepoMergeMethods::all_allowed(Some(MergeMethod::Squash))),
            merge_queue_enabled: false,
            in_merge_queue: false,
            viewer_permission: None,
            author_association: None,
            is_cross_repository: false,
            timeline: vec![
                PrEvent {
                    id: "kit72-1".to_owned(),
                    at: demo_ts(-20 * 60),
                    kind: PrEventKind::ReviewDismissed {
                        reviewer: Some("Mina".to_owned()),
                        dismissed_by: Some("Jonas".to_owned()),
                        previous_verdict: Some(ReviewVerdict::Approved),
                    },
                },
                PrEvent {
                    id: "kit72-2".to_owned(),
                    at: demo_ts(-5 * 60),
                    kind: PrEventKind::ReviewRequested {
                        target: riposte_core::pull::ReviewTarget::Team {
                            team_slug: "WEB".to_owned(),
                        },
                    },
                },
                PrEvent {
                    id: "kit72-3".to_owned(),
                    at: demo_ts(-4 * 60),
                    kind: PrEventKind::ReviewRequested {
                        target: riposte_core::pull::ReviewTarget::User {
                            login: "Aiko".to_owned(),
                        },
                    },
                },
            ],
        },
    );

    // -----------------------------------------------------------------------
    // Group 4: Done today (6 merged PRs -> exercises default 5-item cap + expansion)
    // -----------------------------------------------------------------------

    let done_specs = [
        (
            "design-kit",
            61u64,
            "KIT-88 Focus rings",
            "aiko",
            -40 * 60,
            2,
        ),
        ("api", 115, "API-399 Parse dates", "jonas", -80 * 60, 1),
        ("web-app", 94, "WEB-307 Save filters", "jonas", -130 * 60, 3),
        ("api", 114, "API-396 Stream CSV rows", "mina", -165 * 60, 2),
        (
            "web-app",
            92,
            "WEB-304 Keyboard focus trap",
            "jonas",
            -240 * 60,
            1,
        ),
        (
            "design-kit",
            59,
            "KIT-85 Button spacing",
            "aiko",
            -290 * 60,
            1,
        ),
    ];

    for (idx, (repo, num, title, author, merged_offset, rounds_n)) in
        done_specs.into_iter().enumerate()
    {
        let k = demo_key("acme", repo, num);
        let merged_at = demo_ts(merged_offset);
        let ready_at = demo_ts(merged_offset - 3 * 3_600);
        let sha = format!("99{idx:02}2ab49786adc0a21b56c0a556ea2193eb5d17");
        let reviewer = if author == "jonas" { "mina" } else { "jonas" };
        let mut timeline = Vec::new();
        for r in 0..rounds_n {
            timeline.push(PrEvent {
                id: format!("done-{num}-rev-{r}"),
                at: demo_ts(merged_offset - (2 * 3_600) + i64::from(r) * 1_200),
                kind: PrEventKind::ReviewSubmitted {
                    author: reviewer.to_owned(),
                    verdict: ReviewVerdict::ChangesRequested,
                    is_bot: false,
                    points_raised: 1,
                },
            });
            timeline.push(PrEvent {
                id: format!("done-{num}-push-{r}"),
                at: demo_ts(merged_offset - (2 * 3_600) + i64::from(r) * 1_200 + 600),
                kind: PrEventKind::CommitPushed {
                    sha: sha.clone(),
                    author: author.to_owned(),
                },
            });
        }
        timeline.push(PrEvent {
            id: format!("done-{num}-approved"),
            at: demo_ts(merged_offset - 600),
            kind: PrEventKind::ReviewSubmitted {
                author: reviewer.to_owned(),
                verdict: ReviewVerdict::Approved,
                is_bot: false,
                points_raised: 0,
            },
        });
        timeline.push(PrEvent {
            id: format!("done-{num}-merged"),
            at: merged_at,
            kind: PrEventKind::Merged {
                by: Some("jonas".to_owned()),
            },
        });

        prs.insert(
            k.clone(),
            PullRequest {
                key: k,
                title: title.to_owned(),
                author: author.to_owned(),
                author_is_bot: false,
                overview_viewer_involved: false,
                detail_loaded: true,
                state: PrLifecycleState::Merged,
                created_at: ready_at,
                updated_at: merged_at,
                ready_at: Some(ready_at),
                merged_at: Some(merged_at),
                base_branch: "main".to_owned(),
                default_branch: "main".to_owned(),
                head_sha: sha,
                head_pushed_at: Some(demo_ts(merged_offset - 900)),
                checks: Some(vec![CheckStatus::required(
                    "ci/test",
                    CheckConclusion::Passing,
                )]),
                mergeability: Mergeability::Mergeable,
                review_decision: None,
                required_approvals: 1,
                reviews: vec![Review {
                    author: reviewer.to_owned(),
                    verdict: ReviewVerdict::Approved,
                    submitted_at: demo_ts(merged_offset - 600),
                    is_bot: false,
                    commit_sha: None,
                }],
                review_requests: Vec::new(),
                review_requests_total: None,
                review_requests_truncated: false,
                resolved_threads: 1,
                total_threads: 1,
                review_threads: Vec::new(),
                threads_truncated: false,
                reviews_truncated: false,
                repo_merge_methods: Some(RepoMergeMethods::all_allowed(Some(MergeMethod::Squash))),
                merge_queue_enabled: false,
                in_merge_queue: false,
                viewer_permission: None,
                author_association: None,
                is_cross_repository: false,
                timeline,
            },
        );
    }

    let provider_readiness = vec![
        ProviderReadiness {
            provider: AgentProvider::Claude,
            binary: "claude".to_owned(),
            capabilities: AgentCapabilities {
                has_native_status_json: true,
                has_native_background: true,
                supports_session_id_flag: true,
                supports_print_report: true,
            },
            state: ProviderReadinessState::Ready,
            reason: "Ready".to_owned(),
            remedy: String::new(),
        },
        ProviderReadiness {
            provider: AgentProvider::Antigravity,
            binary: "agy".to_owned(),
            capabilities: AgentCapabilities {
                has_native_status_json: false,
                has_native_background: false,
                supports_session_id_flag: false,
                supports_print_report: false,
            },
            state: ProviderReadinessState::Ready,
            reason: "Ready".to_owned(),
            remedy: String::new(),
        },
        ProviderReadiness {
            provider: AgentProvider::Codex,
            binary: "codex".to_owned(),
            capabilities: AgentCapabilities {
                has_native_status_json: false,
                has_native_background: false,
                supports_session_id_flag: false,
                supports_print_report: false,
            },
            state: ProviderReadinessState::Ready,
            reason: "Ready".to_owned(),
            remedy: String::new(),
        },
        ProviderReadiness {
            provider: AgentProvider::Grok,
            binary: "grok".to_owned(),
            capabilities: AgentCapabilities {
                has_native_status_json: false,
                has_native_background: false,
                supports_session_id_flag: true,
                supports_print_report: false,
            },
            state: ProviderReadinessState::Ready,
            reason: "Ready".to_owned(),
            remedy: String::new(),
        },
    ];

    let current_demo_week = IsoWeek::parse(DEMO_ISO_WEEK)
        .unwrap_or_else(|_| IsoWeek::from_timestamp_in_tz(now, &TimeZone::UTC));
    let week = build_demo_week_snapshot(current_demo_week, current_demo_week);

    let report = ReportSnapshot {
        iso_week: DEMO_ISO_WEEK.to_owned(),
        reminder_due: false,
        provider: AgentProvider::Claude,
        status: ReportStatus::Absent,
        local_path: None,
        can_open: false,
    };

    let host = HostCapabilities {
        appearance: TerminalAppearance::Dark {
            background: RgbColor::new(0x1E, 0x1E, 0x2E),
        },
        color_depth: ColorDepth::TrueColor,
        no_color: false,
        osc7501_supported: true,
        osc7577_enabled: false,
        osc8_hyperlinks: true,
        in_rex: true,
        rex_client: true,
        over_ssh: false,
        in_multiplexer: false,
        interactive_tty: true,
        can_attach_interactive: false,
        in_wsl: false,
        platform: HostPlatform::MacOs,
    };

    DemoState {
        now,
        time_zone: TimeZone::UTC,
        viewer,
        config,
        settings: include_str!("demo.toml").into(),
        auto_exposure: None,
        next_exposure_id: 1,
        prs,
        sessions,
        questions,
        holds,
        provider_readiness,
        host,
        focused: true,
        generation: 0,
        next_action_id: 1,
        next_session_seq: 10,
        last_outcome: None,
        week,
        report,
        saved_reports: BTreeMap::new(),
    }
}

fn demo_current_iso_week() -> IsoWeek {
    IsoWeek::parse(DEMO_ISO_WEEK).unwrap_or_else(|_| {
        IsoWeek::new(2026, 51).unwrap_or_else(|_| {
            IsoWeek::from_timestamp_in_tz(Timestamp::UNIX_EPOCH, &TimeZone::UTC)
        })
    })
}

fn build_demo_config() -> Config {
    Config {
        owners: vec!["acme".to_owned()],
        update_bots: vec!["acme-renovate".to_owned()],
        agent: AgentConfig {
            default: AgentProvider::Claude,
            report: AgentProvider::Claude,
        },
        me: MeConfig {
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            ..MeConfig::default()
        },
        teams: vec![
            TeamConfig {
                key: "WEB".to_owned(),
                repos: vec!["acme/web-app".to_owned()],
                finish: FinishMode::Hold,
                agent: None,
            },
            TeamConfig {
                key: "API".to_owned(),
                repos: vec!["acme/api".to_owned()],
                finish: FinishMode::Hold,
                agent: Some(AgentProvider::Antigravity),
            },
            TeamConfig {
                key: "KIT".to_owned(),
                repos: vec!["acme/design-kit".to_owned()],
                finish: FinishMode::Hold,
                agent: Some(AgentProvider::Grok),
            },
        ],
        repos: vec![
            RepoConfig {
                name: "acme/web-app".to_owned(),
                folder: "/demo/acme/web-app".to_owned(),
                rex_session: "web-app".to_owned(),
                agent: None,
                maintainer: false,
            },
            RepoConfig {
                name: "acme/api".to_owned(),
                folder: "/demo/acme/api".to_owned(),
                rex_session: "backend".to_owned(),
                agent: Some(AgentProvider::Codex),
                maintainer: false,
            },
            RepoConfig {
                name: "acme/design-kit".to_owned(),
                folder: "/demo/acme/design-kit".to_owned(),
                rex_session: "design-kit".to_owned(),
                agent: None,
                maintainer: false,
            },
        ],
        alerts: AlertsConfig::default(),
        look: LookConfig::default(),
        updates: UpdatesConfig::default(),
        refresh: RefreshConfig::default(),
        watch: WatchConfig::default(),
        keys: Keymap::default(),
    }
}

/// Builds deterministic [`WeeklyMetrics`] for `selected` in demo mode.
///
/// Matches the `docs/design.md#week` wireframe (`2026-W51 · 14–20 Dec 2026`) on the current demo
/// week and produces realistic navigable older weeks across the 8-week window.
#[allow(clippy::too_many_lines)]
pub fn build_demo_weekly_metrics(selected: IsoWeek, current_demo: IsoWeek) -> WeeklyMetrics {
    const CURRENT_MERGED: [Option<u64>; 8] = [
        Some(1),
        Some(3),
        Some(2),
        Some(5),
        Some(2),
        Some(8),
        Some(3),
        Some(6),
    ];
    const CURRENT_READY: [Option<u64>; 8] = [
        Some(120 * 360),
        Some(150 * 360),
        Some(90 * 360),
        Some(210 * 360),
        Some(60 * 360),
        Some(120 * 360),
        Some(60 * 360),
        Some(42 * 360),
    ];
    const CURRENT_FIRST_REV: [Option<u64>; 8] = [
        Some(16 * 360),
        Some(24 * 360),
        Some(55 * 360),
        Some(16 * 360),
        Some(11 * 360),
        Some(16 * 360),
        Some(11 * 360),
        Some(11 * 360),
    ];
    const CURRENT_ROUNDS: [Option<u64>; 8] = [
        Some(32),
        Some(22),
        Some(75),
        Some(22),
        Some(22),
        Some(15),
        Some(15),
        Some(15),
    ];
    const CURRENT_GIVEN: [Option<u64>; 8] = [
        Some(3),
        Some(5),
        Some(3),
        Some(11),
        Some(3),
        Some(8),
        Some(5),
        Some(9),
    ];
    const CURRENT_RESP: [Option<u64>; 8] = [
        Some(90 * 360),
        Some(120 * 360),
        Some(60 * 360),
        Some(210 * 360),
        Some(90 * 360),
        Some(60 * 360),
        Some(30 * 360),
        Some(14 * 360),
    ];

    let (chart_weeks, chart_selected_index) = anchored_chart_window(selected, current_demo);
    let in_latest_window = chart_weeks == current_demo.rolling_eight_weeks();

    if selected == current_demo {
        return WeeklyMetrics {
            selected_week: selected,
            date_range_label: DEMO_WEEK_RANGE.to_owned(),
            compact_date_range_label: selected.format_date_range(false),
            rolling_weeks: selected.rolling_eight_weeks(),
            has_previous_week: true,
            has_next_week: false,
            team_merged_counts: vec![
                ("WEB".to_owned(), 3),
                ("API".to_owned(), 2),
                ("KIT".to_owned(), 1),
            ],
            // Produces exact `docs/design.md#week` sparklines:
            // Merged: `▂▄▃▅▃█▄▆`, Ready: `▅▆▄█▃▅▃▂`, First rev: `▃▄█▃▂▃▂▂`,
            // Rounds: `▄▃█▃▃▂▂▂`, Given: `▃▄▃█▃▆▄▇`, Response: `▄▅▃█▄▃▂▁`.
            merged_series: WeeklyMetricSeries {
                samples: CURRENT_MERGED,
                latest_display: Some("6".to_owned()),
                sample_size: 6,
                median_display: None,
                trend: None,
            },
            ready_to_merged_series: WeeklyMetricSeries {
                // Working seconds (tenths of an hour * 360) matching `WeeklyMetrics`.
                samples: CURRENT_READY,
                latest_display: Some("4.2h".to_owned()),
                sample_size: 6,
                median_display: Some("4.2h".to_owned()),
                trend: Some(CoreTrendDirection::Faster),
            },
            first_human_review_series: WeeklyMetricSeries {
                samples: CURRENT_FIRST_REV,
                latest_display: Some("1.1h".to_owned()),
                sample_size: 6,
                median_display: Some("1.1h".to_owned()),
                trend: Some(CoreTrendDirection::Steady),
            },
            rounds_series: WeeklyMetricSeries {
                samples: CURRENT_ROUNDS,
                latest_display: Some("1.5".to_owned()),
                sample_size: 6,
                median_display: Some("1.5".to_owned()),
                trend: Some(CoreTrendDirection::Steady),
            },
            reviews_given_series: WeeklyMetricSeries {
                samples: CURRENT_GIVEN,
                latest_display: Some("9".to_owned()),
                sample_size: 9,
                median_display: None,
                trend: None,
            },
            review_response_series: WeeklyMetricSeries {
                samples: CURRENT_RESP,
                latest_display: Some("1.4h".to_owned()),
                sample_size: 9,
                median_display: Some("1.4h".to_owned()),
                trend: Some(CoreTrendDirection::Faster),
            },
            chart: WeekChartWindow {
                weeks: chart_weeks,
                selected_index: chart_selected_index,
                merged: CURRENT_MERGED,
                ready_to_merged: CURRENT_READY,
                first_human_review: CURRENT_FIRST_REV,
                rounds: CURRENT_ROUNDS,
                reviews_given: CURRENT_GIVEN,
                review_response: CURRENT_RESP,
            },
            handled_rounds: 14,
            total_rounds: 18,
            handled_prs: 5,
            total_prs: 6,
            interventions: 2,
            provider_shares: vec![
                ProviderParticipation {
                    provider: AgentProvider::Claude,
                    rounds: 6,
                    distinct_prs: 2,
                },
                ProviderParticipation {
                    provider: AgentProvider::Antigravity,
                    rounds: 4,
                    distinct_prs: 1,
                },
                ProviderParticipation {
                    provider: AgentProvider::Codex,
                    rounds: 3,
                    distinct_prs: 1,
                },
                ProviderParticipation {
                    provider: AgentProvider::Grok,
                    rounds: 1,
                    distinct_prs: 1,
                },
            ],
            stuck: vec![
                StuckPr {
                    pr_key: demo_key("acme", "api", 110),
                    title: "API-390 Backfill ledger".to_owned(),
                    idle_secs: 6 * 86_400,
                    waiting_summary: "Waiting for Jonas to review".to_owned(),
                },
                StuckPr {
                    pr_key: demo_key("acme", "web-app", 88),
                    title: "WEB-303 Search filters".to_owned(),
                    idle_secs: 4 * 86_400,
                    waiting_summary: "Checks running".to_owned(),
                },
            ],
        };
    }

    // Deterministic older week fixture rotating realistic numbers across history.
    // Within the latest eight weeks, derive headline metrics directly from the anchored chart slot
    // so the headline numbers and highlighted bar tooltips always match.
    let offset = u32::from(current_demo.week().saturating_sub(selected.week()));
    let (merged_total, given_n, ready_secs, first_rev_secs, rounds_tenths, resp_secs) =
        if in_latest_window {
            (
                u32::try_from(CURRENT_MERGED[chart_selected_index].unwrap_or(0)).unwrap_or(0),
                u32::try_from(CURRENT_GIVEN[chart_selected_index].unwrap_or(0)).unwrap_or(0),
                CURRENT_READY[chart_selected_index].unwrap_or(46 * 360),
                CURRENT_FIRST_REV[chart_selected_index].unwrap_or(13 * 360),
                CURRENT_ROUNDS[chart_selected_index].unwrap_or(15),
                CURRENT_RESP[chart_selected_index].unwrap_or(15 * 360),
            )
        } else {
            let rot = (offset.saturating_sub(1) as usize) % 8;
            (
                [3u32, 8, 2, 5, 2, 3, 1, 4][rot],
                [5u32, 8, 3, 11, 3, 5, 3, 6][rot],
                [46u64, 55, 41, 78, 48, 62, 54, 50][rot] * 360,
                13 * 360,
                15,
                [15u64, 18, 22, 35, 19, 28, 24, 20][rot] * 360,
            )
        };
    let web_n = merged_total.div_ceil(2);
    let api_n = (merged_total.saturating_sub(web_n)).div_ceil(2);
    let kit_n = merged_total.saturating_sub(web_n + api_n);
    let ready_display = format_working_hours_tenths(ready_secs);
    let first_rev_display = format_working_hours_tenths(first_rev_secs);
    let rounds_display = format_rounds_tenths(rounds_tenths);
    let resp_display = format_working_hours_tenths(resp_secs);

    WeeklyMetrics {
        selected_week: selected,
        date_range_label: selected.format_date_range(true),
        compact_date_range_label: selected.format_date_range(false),
        rolling_weeks: selected.rolling_eight_weeks(),
        has_previous_week: selected.shift(-1).is_some(),
        has_next_week: selected < current_demo,
        team_merged_counts: vec![
            ("WEB".to_owned(), web_n),
            ("API".to_owned(), api_n),
            ("KIT".to_owned(), kit_n),
        ],
        merged_series: WeeklyMetricSeries {
            samples: [
                Some(2),
                Some(1),
                Some(3),
                Some(2),
                Some(5),
                Some(2),
                Some(8),
                Some(u64::from(merged_total)),
            ],
            latest_display: Some(merged_total.to_string()),
            sample_size: merged_total as usize,
            median_display: None,
            trend: None,
        },
        ready_to_merged_series: WeeklyMetricSeries {
            samples: [
                Some(110 * 360),
                Some(120 * 360),
                Some(150 * 360),
                Some(90 * 360),
                Some(210 * 360),
                Some(60 * 360),
                Some(120 * 360),
                Some(ready_secs),
            ],
            latest_display: Some(ready_display.clone()),
            sample_size: merged_total as usize,
            median_display: Some(ready_display),
            trend: (merged_total >= 3).then_some(CoreTrendDirection::Steady),
        },
        first_human_review_series: WeeklyMetricSeries {
            samples: [
                Some(18 * 360),
                Some(16 * 360),
                Some(24 * 360),
                Some(55 * 360),
                Some(16 * 360),
                Some(11 * 360),
                Some(16 * 360),
                Some(first_rev_secs),
            ],
            latest_display: Some(first_rev_display.clone()),
            sample_size: merged_total as usize,
            median_display: Some(first_rev_display),
            trend: (merged_total >= 3).then_some(CoreTrendDirection::Steady),
        },
        rounds_series: WeeklyMetricSeries {
            samples: [
                Some(20),
                Some(32),
                Some(22),
                Some(75),
                Some(22),
                Some(22),
                Some(15),
                Some(rounds_tenths),
            ],
            latest_display: Some(rounds_display.clone()),
            sample_size: merged_total as usize,
            median_display: Some(rounds_display),
            trend: (merged_total >= 3).then_some(CoreTrendDirection::Steady),
        },
        reviews_given_series: WeeklyMetricSeries {
            samples: [
                Some(4),
                Some(3),
                Some(5),
                Some(3),
                Some(11),
                Some(3),
                Some(8),
                Some(u64::from(given_n)),
            ],
            latest_display: Some(given_n.to_string()),
            sample_size: given_n as usize,
            median_display: None,
            trend: None,
        },
        review_response_series: WeeklyMetricSeries {
            samples: [
                Some(80 * 360),
                Some(90 * 360),
                Some(120 * 360),
                Some(60 * 360),
                Some(210 * 360),
                Some(90 * 360),
                Some(60 * 360),
                Some(resp_secs),
            ],
            latest_display: Some(resp_display.clone()),
            sample_size: given_n as usize,
            median_display: Some(resp_display),
            trend: (given_n >= 3).then_some(CoreTrendDirection::Steady),
        },
        chart: if in_latest_window {
            WeekChartWindow {
                weeks: chart_weeks,
                selected_index: chart_selected_index,
                merged: CURRENT_MERGED,
                ready_to_merged: CURRENT_READY,
                first_human_review: CURRENT_FIRST_REV,
                rounds: CURRENT_ROUNDS,
                reviews_given: CURRENT_GIVEN,
                review_response: CURRENT_RESP,
            }
        } else {
            let extra_shift = offset.saturating_sub(7) as usize;
            let shift_series = |base: [Option<u64>; 8], oldest_val: u64| -> [Option<u64>; 8] {
                let mut out = [None; 8];
                out[0] = Some(oldest_val);
                for (i, slot) in out.iter_mut().enumerate().skip(1) {
                    let src = i.saturating_sub(extra_shift);
                    *slot = base[src.min(7)];
                }
                out
            };
            WeekChartWindow {
                weeks: chart_weeks,
                selected_index: chart_selected_index,
                merged: shift_series(CURRENT_MERGED, u64::from(merged_total)),
                ready_to_merged: shift_series(CURRENT_READY, ready_secs),
                first_human_review: shift_series(CURRENT_FIRST_REV, first_rev_secs),
                rounds: shift_series(CURRENT_ROUNDS, rounds_tenths),
                reviews_given: shift_series(CURRENT_GIVEN, u64::from(given_n)),
                review_response: shift_series(CURRENT_RESP, resp_secs),
            }
        },
        handled_rounds: merged_total.saturating_mul(2),
        total_rounds: merged_total.saturating_mul(3),
        handled_prs: merged_total.saturating_sub(1).max(1).min(merged_total),
        total_prs: merged_total,
        interventions: 1,
        provider_shares: vec![
            ProviderParticipation {
                provider: AgentProvider::Claude,
                rounds: merged_total,
                distinct_prs: 1,
            },
            ProviderParticipation {
                provider: AgentProvider::Antigravity,
                rounds: merged_total / 2,
                distinct_prs: 1,
            },
            ProviderParticipation {
                provider: AgentProvider::Codex,
                rounds: merged_total.saturating_sub(merged_total / 2),
                distinct_prs: 1,
            },
            ProviderParticipation {
                provider: AgentProvider::Grok,
                rounds: 0,
                distinct_prs: 0,
            },
        ],
        stuck: vec![StuckPr {
            pr_key: demo_key("acme", "api", 110),
            title: "API-390 Backfill ledger".to_owned(),
            idle_secs: 6 * 86_400,
            waiting_summary: "Waiting for Jonas to review".to_owned(),
        }],
    }
}

/// Builds a deterministic [`WeekSnapshot`] for `selected` in `DemoBackend`.
fn build_demo_week_snapshot(selected: IsoWeek, current_demo: IsoWeek) -> WeekSnapshot {
    WeekSnapshot::from_metrics(
        &build_demo_weekly_metrics(selected, current_demo),
        BackfillState::Complete,
    )
}

/// Builds deterministic [`WeeklyReportFacts`] for `selected` in demo mode.
///
/// Passes invented demo pull requests and computed demo [`WeeklyMetrics`] through the real
/// [`build_weekly_report_facts`] pipeline with zero network calls or private names.
#[allow(clippy::too_many_lines)]
pub fn build_demo_weekly_report_facts(selected: IsoWeek) -> WeeklyReportFacts {
    let current_demo = demo_current_iso_week();
    let metrics = build_demo_weekly_metrics(selected, current_demo);
    let config = build_demo_config();
    let week_mid = Timestamp::from_second(
        selected
            .start_timestamp(&TimeZone::UTC)
            .as_second()
            .saturating_add(2 * 86_400 + 14 * 3_600),
    )
    .unwrap_or(Timestamp::UNIX_EPOCH);

    let make_pr = |repo: &str,
                   num: u64,
                   title: &str,
                   author: &str,
                   state: PrLifecycleState,
                   merged: bool,
                   reviewed_by_jonas: bool| PullRequest {
        key: demo_key("acme", repo, num),
        title: title.to_owned(),
        author: author.to_owned(),
        author_is_bot: false,
        overview_viewer_involved: false,
        detail_loaded: true,
        state,
        created_at: week_mid,
        updated_at: week_mid,
        ready_at: Some(week_mid),
        merged_at: merged.then_some(week_mid),
        base_branch: "main".to_owned(),
        default_branch: "main".to_owned(),
        head_sha: DEMO_HOLD_SHA.to_owned(),
        head_pushed_at: Some(week_mid),
        checks: Some(vec![CheckStatus::required(
            "ci/test",
            CheckConclusion::Passing,
        )]),
        mergeability: Mergeability::Mergeable,
        review_decision: None,
        required_approvals: 1,
        reviews: if reviewed_by_jonas {
            vec![Review {
                author: "jonas".to_owned(),
                verdict: ReviewVerdict::Approved,
                submitted_at: week_mid,
                is_bot: false,
                commit_sha: Some(DEMO_HOLD_SHA.to_owned()),
            }]
        } else {
            Vec::new()
        },
        review_requests: Vec::new(),
        review_requests_total: None,
        review_requests_truncated: false,
        resolved_threads: 1,
        total_threads: 1,
        review_threads: Vec::new(),
        threads_truncated: false,
        reviews_truncated: false,
        repo_merge_methods: Some(RepoMergeMethods::all_allowed(Some(MergeMethod::Squash))),
        merge_queue_enabled: false,
        in_merge_queue: false,
        viewer_permission: None,
        author_association: None,
        is_cross_repository: false,
        timeline: Vec::new(),
    };

    let demo_week_prs = vec![
        make_pr(
            "web-app",
            94,
            "WEB-307 Save filters",
            "jonas",
            PrLifecycleState::Merged,
            true,
            false,
        ),
        make_pr(
            "api",
            115,
            "API-399 Parse dates",
            "jonas",
            PrLifecycleState::Merged,
            true,
            false,
        ),
        make_pr(
            "design-kit",
            61,
            "KIT-88 Focus rings",
            "aiko",
            PrLifecycleState::Merged,
            true,
            true,
        ),
        make_pr(
            "api",
            121,
            "API-408 Export history",
            "mina",
            PrLifecycleState::Open,
            false,
            true,
        ),
        make_pr(
            "web-app",
            98,
            "WEB-319 Date picker",
            "jonas",
            PrLifecycleState::Open,
            false,
            false,
        ),
    ];

    build_weekly_report_facts(metrics, &demo_week_prs, "jonas", &config, &TimeZone::UTC)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use riposte_core::board::AttentionGroup;

    use super::*;
    use crate::agent::ProviderSource;
    use crate::store::{HoldDecisionRequest, QuestionAnswerRequest};

    #[test]
    fn demo_snapshot_is_deterministic_covers_all_groups_agents_sources_and_6_done_today() {
        let a = DemoBackend::new();
        let b = DemoBackend::new();
        let snap_a = a.current_snapshot();
        let snap_b = b.current_snapshot();
        assert_eq!(snap_a, snap_b, "DemoBackend must be 100% deterministic");
        assert!(snap_a.is_demo);
        assert_eq!(snap_a.generation, 1);

        // All 4 attention groups present; Done today has >= 6 merged PRs.
        let needs_you: Vec<_> = snap_a
            .board
            .items_in_group(AttentionGroup::NeedsYou)
            .collect();
        let done_today = snap_a.done_today();

        assert_eq!(needs_you.len(), 3);
        assert_eq!(
            snap_a
                .board
                .items_in_group(AttentionGroup::WithAgent)
                .count(),
            2
        );
        assert_eq!(
            snap_a.board.items_in_group(AttentionGroup::Waiting).count(),
            2
        );
        assert!(done_today.len() >= 6, "expected >= 6 Done today PRs");

        // All 4 coding agents represented in active sessions AND provider_readiness.
        let active_providers: BTreeSet<AgentProvider> = snap_a
            .pr_details
            .values()
            .filter_map(|d| d.session.as_ref().map(|s| s.session.provider))
            .collect();
        assert_eq!(active_providers.len(), 4);
        let ready_providers: Vec<AgentProvider> = snap_a
            .provider_readiness
            .iter()
            .map(|r| r.provider)
            .collect();
        assert_eq!(ready_providers, AgentProvider::ALL);

        // Overdue verified hold with distinct review_lines AND merge_plan.
        let web95 = PrKey::parse("acme/web-app#95").expect("key");
        let web95_row = needs_you
            .iter()
            .find(|item| item.key == web95)
            .expect("web95 in Needs you");
        assert!(web95_row.overdue, "web95 must showcase overdue hold");
        let web95_detail = snap_a.pr_details.get(&web95).expect("web95 detail");
        let hold = web95_detail.open_hold.as_ref().expect("open hold");
        assert_eq!(hold.verification, HoldVerification::Verified);
        assert_ne!(hold.review_lines, Vec::<String>::new());
        assert!(hold.merge_plan.is_some());

        // Open question with 3 options and recommendation first.
        let api121 = PrKey::parse("acme/api#121").expect("key");
        let q = snap_a
            .pr_details
            .get(&api121)
            .expect("api121 detail")
            .open_question
            .as_ref()
            .expect("open question");
        assert_eq!(q.options.len(), 3);
        assert!(q.options[0].recommended);

        // Distinct next-launch winning sources: Repo, Team, and Default.
        assert_eq!(
            snap_a.pr_details[&PrKey::parse("acme/api#118").expect("k")]
                .next_launch
                .winning_source,
            ProviderSource::Repo("acme/api".to_owned())
        );
        assert_eq!(
            snap_a.pr_details[&PrKey::parse("acme/design-kit#64").expect("k")]
                .next_launch
                .winning_source,
            ProviderSource::Team("KIT".to_owned())
        );
        assert_eq!(
            snap_a.pr_details[&web95].next_launch.winning_source,
            ProviderSource::Default
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn demo_backend_supports_full_interactive_dispatch_in_memory() {
        let backend = DemoBackend::new();
        let rx = backend.subscribe();
        assert_eq!(rx.borrow().generation, 1);

        // 1. Answer open question on acme/api#121.
        let ans = backend
            .dispatch(UserAction::AnswerQuestion {
                request: QuestionAnswerRequest {
                    question_id: "demo-q-121".to_owned(),
                    revision: 1,
                    session_id: "demo-sess-agy".to_owned(),
                    answer: QuestionAnswer::Option {
                        option_id: "opt-1".to_owned(),
                    },
                },
            })
            .await
            .expect("answer");
        assert!(matches!(ans, ActionOutcome::Accepted { .. }));
        assert_eq!(rx.borrow().generation, 2);
        assert!(
            rx.borrow().pr_details[&PrKey::parse("acme/api#121").expect("k")]
                .open_question
                .is_none()
        );

        // 2. Confirm Go ahead on overdue verified hold acme/web-app#95.
        let go = backend
            .dispatch(UserAction::DecideHold {
                request: HoldDecisionRequest {
                    hold_id: "demo-hold-95".to_owned(),
                    revision: 1,
                    session_id: "demo-sess-claude".to_owned(),
                    pr_key: PrKey::parse("acme/web-app#95").expect("k"),
                    head_sha: DEMO_HOLD_SHA.to_owned(),
                    decision: HoldDecision::Go,
                },
            })
            .await
            .expect("go");
        assert!(matches!(go, ActionOutcome::Accepted { .. }));
        assert_eq!(rx.borrow().generation, 3);
        assert!(
            rx.borrow().pr_details[&PrKey::parse("acme/web-app#95").expect("k")]
                .open_hold
                .is_none()
        );

        // 3. Start /fleche on bot PR acme/design-kit#64.
        let started = backend
            .dispatch(UserAction::StartWorkflow {
                pr_key: PrKey::parse("acme/design-kit#64").expect("k"),
                workflow: WorkflowKind::Fleche,
                provider_override: None,
                finish_override: Some(FinishMode::Hold),
            })
            .await
            .expect("start fleche");
        assert!(matches!(started, ActionOutcome::Accepted { .. }));
        assert_eq!(rx.borrow().generation, 4);
        assert!(
            rx.borrow().pr_details[&PrKey::parse("acme/design-kit#64").expect("k")]
                .session
                .is_some()
        );

        // 4. Stop Codex session on acme/api#118, then verify stale stop returns Stale.
        let stop_target = SessionTarget {
            session_id: "demo-sess-codex".to_owned(),
            pr_key: PrKey::parse("acme/api#118").expect("k"),
        };
        let stopped = backend
            .dispatch(UserAction::StopSession {
                target: stop_target.clone(),
            })
            .await
            .expect("stop");
        assert!(matches!(stopped, ActionOutcome::Accepted { .. }));
        let stale_stop = backend
            .dispatch(UserAction::StopSession {
                target: stop_target,
            })
            .await
            .expect("stale stop");
        assert!(matches!(stale_stop, ActionOutcome::Stale { .. }));

        // 5. Write demo weekly report in memory and verify interactive week switching.
        backend.set_report_reminder_due(true);
        assert!(rx.borrow().report.reminder_due);

        let older = backend
            .dispatch(UserAction::LoadWeek {
                iso_week: Some("2026-W50".to_owned()),
            })
            .await
            .expect("load older week");
        assert!(matches!(older, ActionOutcome::Accepted { .. }));
        assert_eq!(rx.borrow().week.iso_week, "2026-W50");
        assert!(rx.borrow().week.has_next_week);
        assert!(!rx.borrow().report.reminder_due);

        let future = backend
            .dispatch(UserAction::LoadWeek {
                iso_week: Some("2026-W52".to_owned()),
            })
            .await
            .expect("future refused");
        assert!(matches!(future, ActionOutcome::Refused { .. }));

        let back = backend
            .dispatch(UserAction::LoadWeek { iso_week: None })
            .await
            .expect("back to current");
        assert!(matches!(back, ActionOutcome::Accepted { .. }));
        assert_eq!(rx.borrow().week.iso_week, DEMO_ISO_WEEK);
        assert!(!rx.borrow().week.has_next_week);

        let wrote = backend
            .dispatch(UserAction::WriteReport {
                iso_week: DEMO_ISO_WEEK.to_owned(),
            })
            .await
            .expect("write report");
        assert!(matches!(wrote, ActionOutcome::Accepted { .. }));
        assert_eq!(rx.borrow().report.status, ReportStatus::FactsOnly);
        assert!(rx.borrow().report.local_path.is_none());
        assert!(rx.borrow().report.can_open);
        let (demo_md, demo_sha) = backend
            .saved_demo_report(DEMO_ISO_WEEK)
            .expect("verified demo report stored in memory");
        assert!(demo_md.contains("## Shipped"));
        assert!(demo_md.contains("## Reviewed"));
        assert!(demo_md.contains("## Stuck"));
        assert!(demo_md.contains("## Next"));
        assert_eq!(demo_sha.len(), 64);
        assert_eq!(demo_sha, sha256_hex(demo_md.as_bytes()));

        backend.shutdown().await;
    }

    #[tokio::test]
    async fn demo_decide_hold_not_yet_rejects_stale_and_invalid_sha() {
        let backend = DemoBackend::new();
        let pr_key = PrKey::parse("acme/web-app#95").expect("k");
        let rx = backend.subscribe();

        // 1. Wrong valid 40-char lowercase hex SHA MUST return Stale and leave hold open.
        let wrong_sha = "0".repeat(40);
        let stale = backend
            .dispatch(UserAction::DecideHold {
                request: HoldDecisionRequest {
                    hold_id: "demo-hold-95".to_owned(),
                    revision: 1,
                    session_id: "demo-sess-claude".to_owned(),
                    pr_key: pr_key.clone(),
                    head_sha: wrong_sha,
                    decision: HoldDecision::NotYet {
                        note: Some("wait for design".to_owned()),
                    },
                },
            })
            .await
            .expect("dispatch stale not_yet");
        assert!(matches!(stale, ActionOutcome::Stale { .. }));
        let hold_after_wrong = rx.borrow().pr_details[&pr_key]
            .open_hold
            .clone()
            .expect("hold must remain open");
        assert_eq!(hold_after_wrong.state, HoldState::Open);
        assert_eq!(hold_after_wrong.head_sha, DEMO_HOLD_SHA);

        // 2. Invalid short SHA MUST also return Stale and leave hold open.
        let invalid = backend
            .dispatch(UserAction::DecideHold {
                request: HoldDecisionRequest {
                    hold_id: "demo-hold-95".to_owned(),
                    revision: 1,
                    session_id: "demo-sess-claude".to_owned(),
                    pr_key: pr_key.clone(),
                    head_sha: "3f9c2ab".to_owned(),
                    decision: HoldDecision::NotYet { note: None },
                },
            })
            .await
            .expect("dispatch invalid sha not_yet");
        assert!(matches!(invalid, ActionOutcome::Stale { .. }));
        assert_eq!(
            rx.borrow().pr_details[&pr_key]
                .open_hold
                .as_ref()
                .map(|h| &h.state),
            Some(&HoldState::Open)
        );

        // 3. Matching full 40-char lowercase SHA succeeds.
        let ok = backend
            .dispatch(UserAction::DecideHold {
                request: HoldDecisionRequest {
                    hold_id: "demo-hold-95".to_owned(),
                    revision: 1,
                    session_id: "demo-sess-claude".to_owned(),
                    pr_key: pr_key.clone(),
                    head_sha: DEMO_HOLD_SHA.to_owned(),
                    decision: HoldDecision::NotYet {
                        note: Some("wait for design".to_owned()),
                    },
                },
            })
            .await
            .expect("dispatch valid not_yet");
        assert!(matches!(ok, ActionOutcome::Accepted { .. }));
        assert!(rx.borrow().pr_details[&pr_key].open_hold.is_none());

        backend.shutdown().await;
    }
}

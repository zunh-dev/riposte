use super::*;
use Intent::*;
use riposte_app::store::{HoldDecision, HoldDecisionRequest, QuestionAnswerRequest};
use riposte_core::agent::{
    HoldActionKind, HoldRecord, HoldVerification, MergeMethod, MergePlan, QuestionAnswer,
    QuestionRecord,
};
use riposte_core::pull::{PrLifecycleState, RepoMergeMethods};

#[derive(Clone, PartialEq, Eq)]
pub enum Dialog {
    Hold {
        plan: Box<HoldRecord>,
        agent: AgentProvider,
        defer: bool,
        stale: bool,
    },
    Merge {
        pr_key: PrKey,
        head_sha: String,
        base_branch: String,
        merge_queue: bool,
        method: Option<MergeMethod>,
        stale: bool,
        error_fallback: Option<String>,
    },
    Ask(Box<QuestionRecord>, AgentProvider),
    Session(SessionTarget),
    Picker(PrKey),
    Commands,
    Settings,
    Help,
    Notices,
    ReleaseNotes(ReleaseVersion),
    Report(Arc<str>),
    Quit,
    Launch(PrKey, WorkflowKind, AgentProvider),
}

pub(super) struct HoldLabels {
    pub status: &'static str,
    pub permission: &'static str,
    review: &'static str,
    confirm: &'static str,
}

pub(super) fn hold_labels(kind: HoldActionKind) -> HoldLabels {
    match kind {
        HoldActionKind::Approve => HoldLabels {
            status: "Approve?",
            permission: "approve",
            review: "Review approval…",
            confirm: "Confirm approval",
        },
        HoldActionKind::Merge => HoldLabels {
            status: "Merge?",
            permission: "merge",
            review: "Review merge…",
            confirm: "Confirm merge",
        },
        HoldActionKind::ApproveAndMerge => HoldLabels {
            status: "Approve & merge?",
            permission: "approve and merge",
            review: "Review approval & merge…",
            confirm: "Confirm approval & merge",
        },
    }
}

fn merge_target(plan: &MergePlan) -> Option<String> {
    let base = clean(&plan.base_branch);
    (!base.is_empty()).then_some(base)
}

// Name the permission even for squash and rebase, which both merge the PR.
pub(super) fn hold_action(h: &HoldRecord) -> String {
    let prefix = match h.action_kind {
        HoldActionKind::Approve => return "approve this PR without merging".into(),
        HoldActionKind::Merge => "",
        HoldActionKind::ApproveAndMerge => "approve, then ",
    };
    let Some(plan) = &h.merge_plan else {
        return format!("{prefix}merge this PR");
    };
    let method = match plan.method {
        MergeMethod::Merge => "merge",
        MergeMethod::Squash => "squash-merge",
        MergeMethod::Rebase => "rebase and merge",
    };
    let Some(base) = merge_target(plan) else {
        return format!("{prefix}{method} this PR");
    };
    let branch = riposte_core::clean::truncate_graphemes(&base, 32, "…");
    format!("{prefix}{method} into {branch}")
}

pub const PRESETS: [&str; 3] = ["Wait for me", "After the release", "I want to look first"];

pub fn ordered_options(q: &QuestionRecord) -> Vec<&riposte_core::agent::QuestionOption> {
    let mut options = q.options.iter().collect::<Vec<_>>();
    options.sort_by_key(|o| !o.recommended);
    options
}

pub fn workflow_name(kind: WorkflowKind) -> &'static str {
    match kind {
        WorkflowKind::Attack => "Attack",
        WorkflowKind::Defend => "Defend",
        WorkflowKind::Fleche => "Flèche",
    }
}

pub fn can_direct_merge(s: &DashboardSnapshot, d: &PrDetailSnapshot, item: &BoardItem) -> bool {
    let has_active_session = d.session.as_ref().is_some_and(|s| !s.session.stopped);
    let has_open_question = d.open_question.is_some();
    let has_open_hold = active_hold(d, s.captured_at).is_some();
    let maintainer_repos = s.config.maintainer_repos();
    riposte_core::pull::is_direct_merge_eligible(
        &d.pull_request,
        item.role,
        &maintainer_repos,
        has_active_session,
        has_open_question,
        has_open_hold,
    )
}

pub fn open_merge_dialog(d: &PrDetailSnapshot) -> Dialog {
    let pr = &d.pull_request;
    let method = if pr.merge_queue_enabled {
        None
    } else {
        pr.repo_merge_methods
            .and_then(RepoMergeMethods::preferred_method)
    };
    Dialog::Merge {
        pr_key: d.pr_key.clone(),
        head_sha: pr.head_sha.clone(),
        base_branch: pr.base_branch.clone(),
        merge_queue: pr.merge_queue_enabled,
        method,
        stale: false,
        error_fallback: None,
    }
}

pub fn same_direct_merge(
    s: &DashboardSnapshot,
    pr_key: &PrKey,
    head_sha: &str,
    base_branch: &str,
    merge_queue: bool,
    method: Option<MergeMethod>,
) -> Result<Option<MergeMethod>, &'static str> {
    let Some(d) = s.pr_details.get(pr_key) else {
        return Err("This PR is no longer available.");
    };
    let Some(item) = s.board.items.iter().find(|i| &i.key == pr_key) else {
        return Err("This PR is no longer available.");
    };
    let pr = &d.pull_request;
    match pr.state {
        PrLifecycleState::Merged => return Err("This PR is already merged."),
        PrLifecycleState::Closed => return Err("This PR is closed. Nothing merged."),
        PrLifecycleState::Draft => return Err("This PR is a draft. Nothing merged."),
        PrLifecycleState::Open => {}
    }
    if pr.head_sha != head_sha {
        return Err("New commit pushed. Nothing merged.");
    }
    if pr.base_branch != base_branch {
        return Err("Target branch changed. Nothing merged.");
    }
    if pr.merge_queue_enabled != merge_queue {
        return Err("Merge queue settings changed. Close and reopen to review.");
    }
    if !can_direct_merge(s, d, item) {
        return Err("This PR is no longer ready to merge. Nothing merged.");
    }
    if merge_queue {
        return Ok(None);
    }
    let Some(allowed) = pr.repo_merge_methods else {
        return Ok(None);
    };
    if let Some(chosen) = method {
        if !allowed.allows(chosen) {
            return Err("Selected merge method is no longer allowed.");
        }
        return Ok(Some(chosen));
    }
    Ok(allowed.preferred_method())
}

pub fn direct_merge_heading(
    base_branch: &str,
    merge_queue: bool,
    method: Option<MergeMethod>,
) -> String {
    let base = clean(base_branch);
    let branch = riposte_core::clean::truncate_graphemes(&base, 32, "…");
    if merge_queue {
        return if branch.is_empty() {
            "Add to merge queue?".into()
        } else {
            format!("Add to merge queue for {branch}?")
        };
    }
    let verb = match method {
        Some(MergeMethod::Squash) => "Squash-merge",
        Some(MergeMethod::Rebase) => "Rebase and merge",
        Some(MergeMethod::Merge) | None => "Merge",
    };
    if branch.is_empty() {
        format!("{verb} this PR?")
    } else {
        format!("{verb} into {branch}?")
    }
}

pub fn direct_merge_action(
    pr_key: &PrKey,
    head_sha: &str,
    base_branch: &str,
    method: Option<MergeMethod>,
) -> Intent {
    Send(UserAction::MergePullRequest {
        request: DirectMergeRequest {
            pr_key: pr_key.clone(),
            head_sha: head_sha.to_owned(),
            base_branch: base_branch.to_owned(),
            method,
        },
    })
}
pub fn active_hold(d: &PrDetailSnapshot, now: jiff::Timestamp) -> Option<&HoldRecord> {
    let hold = d.open_hold.as_ref()?;
    if !hold.is_open()
        || !hold.is_heartbeat_fresh(now)
        || hold.verification.is_superseded()
        || matches!(
            d.hold_verification,
            Some(HoldVerification::Superseded { .. })
        )
        || d.pull_request.state != riposte_core::pull::PrLifecycleState::Open
        || d.session
            .as_ref()
            .is_some_and(|s| s.session.stopped || s.session.watching)
    {
        return None;
    }
    if hold.verification.can_confirm()
        && !d.pull_request.head_sha.is_empty()
        && d.pull_request.head_sha != hold.head_sha
    {
        return None;
    }
    Some(hold)
}

pub fn same_plan(s: &DashboardSnapshot, h: &HoldRecord) -> bool {
    let Some(d) = s.pr_details.get(&h.pr_key) else {
        return false;
    };
    let Some(current) = active_hold(d, s.captured_at) else {
        return false;
    };
    current.id == h.id
        && current.revision == h.revision
        && current.session_id == h.session_id
        && current.head_sha == h.head_sha
        && current.pr_key == h.pr_key
        && current.action_kind == h.action_kind
        && current.merge_plan == h.merge_plan
        && current.review_lines == h.review_lines
        && current.impact == h.impact
        && (d.pull_request.head_sha == h.head_sha
            || matches!(
                d.hold_verification,
                Some(
                    HoldVerification::CacheLag
                        | HoldVerification::Offline
                        | HoldVerification::MissingEvidence
                )
            ))
}
pub(super) fn blocked(s: &DashboardSnapshot, h: &HoldRecord) -> Option<String> {
    let expired = s
        .pr_details
        .get(&h.pr_key)
        .and_then(|d| d.open_hold.as_ref())
        .filter(|cur| cur.id == h.id && cur.revision == h.revision)
        .map_or_else(
            || !h.is_heartbeat_fresh(s.captured_at),
            |cur| !cur.is_heartbeat_fresh(s.captured_at),
        );
    if expired {
        return Some("Hold expired. Nothing sent.".into());
    }
    if !same_plan(s, h) {
        return Some("This plan is out of date. Close it to review the latest version.".into());
    }
    if s.refresh.signed_out || s.refresh.offline_since.is_some() {
        return Some("Offline · Reconnect to verify this commit.".into());
    }
    let d = s.pr_details.get(&h.pr_key)?;
    match d.hold_verification {
        Some(HoldVerification::Verified) => {
            let current = active_hold(d, s.captured_at)?;
            current
                .validate_for_go_at(&h.id, h.revision, &h.session_id, &h.head_sha, s.captured_at)
                .err()
                .map(|e| clean(&e.to_string()))
        }
        Some(HoldVerification::CacheLag) => Some("Verifying this commit against GitHub…".into()),
        Some(HoldVerification::Offline) => {
            Some("Offline · Reconnect to verify this commit.".into())
        }
        _ => Some("Refresh to check the latest reviews and CI results.".into()),
    }
}
pub fn decide(h: &HoldRecord, decision: HoldDecision) -> Intent {
    Send(UserAction::DecideHold {
        request: HoldDecisionRequest {
            hold_id: h.id.clone(),
            session_id: h.session_id.clone(),
            revision: h.revision,
            pr_key: h.pr_key.clone(),
            head_sha: h.head_sha.clone(),
            decision,
        },
    })
}
pub fn answer(q: &QuestionRecord, answer: QuestionAnswer) -> Intent {
    Send(UserAction::AnswerQuestion {
        request: QuestionAnswerRequest {
            question_id: q.id.clone(),
            session_id: q.session_id.clone(),
            revision: q.revision,
            answer,
        },
    })
}
pub fn launch(
    key: &PrKey,
    workflow: WorkflowKind,
    provider: Option<AgentProvider>,
    finish: FinishMode,
) -> Intent {
    Send(UserAction::StartWorkflow {
        pr_key: key.clone(),
        workflow,
        provider_override: provider,
        finish_override: Some(finish),
    })
}

impl Inbox {
    // A snapshot can change after layout but before mouse-up. Never redirect a
    // click to a different prompt, even if its control has the same label.
    pub fn can_submit(&self, action: &UserAction) -> bool {
        match action {
            UserAction::DecideHold { request } => {
                let Some(Dialog::Hold {
                    plan,
                    defer,
                    stale: false,
                    ..
                }) = &self.dialog
                else {
                    return false;
                };
                let go = matches!(request.decision, HoldDecision::Go);
                go != *defer
                    && !self.decision_pending()
                    && same_plan(&self.snapshot, plan)
                    && request.hold_id == plan.id
                    && request.revision == plan.revision
                    && request.session_id == plan.session_id
                    && request.pr_key == plan.pr_key
                    && request.head_sha == plan.head_sha
                    && (!go || blocked(&self.snapshot, plan).is_none())
            }
            UserAction::AnswerQuestion { request } => {
                let Some(Dialog::Ask(q, _)) = &self.dialog else {
                    return false;
                };
                !self.decision_pending()
                    && q.can_accept_answer(
                        &request.question_id,
                        request.revision,
                        &request.session_id,
                    )
                    && self
                        .snapshot
                        .pr_details
                        .get(&q.pr_key)
                        .and_then(|d| d.open_question.as_ref())
                        .is_some_and(|v| v.can_accept_answer(&q.id, q.revision, &q.session_id))
            }
            UserAction::StartWorkflow {
                pr_key,
                workflow,
                provider_override,
                finish_override,
            } => {
                self.can_launch(pr_key, *workflow)
                    && match finish_override {
                        Some(FinishMode::Hold) => true,
                        Some(FinishMode::Auto) => matches!(&self.dialog,
                            Some(Dialog::Launch(key, kind, agent))
                            if key == pr_key
                                && kind == workflow
                                && Some(agent) == provider_override.as_ref()
                                && !launcher::launch_permission_pending(&self.snapshot, key, *kind)),
                        None => false,
                    }
            }
            UserAction::StopSession { target } => {
                matches!(&self.dialog,Some(Dialog::Session(t)) if t==target)
            }
            UserAction::MergePullRequest { request } => {
                let Some(Dialog::Merge {
                    pr_key,
                    head_sha,
                    base_branch,
                    merge_queue,
                    method,
                    stale: false,
                    ..
                }) = &self.dialog
                else {
                    return false;
                };
                !self.merge_pending_for(pr_key)
                    && !self.snapshot.refresh.signed_out
                    && self.snapshot.refresh.offline_since.is_none()
                    && request.pr_key == *pr_key
                    && request.head_sha == *head_sha
                    && request.base_branch == *base_branch
                    && request.method == *method
                    && (*merge_queue || request.method.is_some())
                    && same_direct_merge(
                        &self.snapshot,
                        pr_key,
                        head_sha,
                        base_branch,
                        *merge_queue,
                        *method,
                    )
                    .is_ok()
            }
            _ => true,
        }
    }

    fn decision_pending(&self) -> bool {
        self.pending.iter().any(|a| {
            matches!(
                a,
                UserAction::AnswerQuestion { .. } | UserAction::DecideHold { .. }
            )
        })
    }

    pub(crate) fn merge_pending_for(&self, pr_key: &PrKey) -> bool {
        self.pending.iter().any(|a| {
            matches!(
                a,
                UserAction::MergePullRequest { request } if request.pr_key == *pr_key
            )
        })
    }

    pub fn check_dialog(&mut self) {
        if let Some(Dialog::Hold { plan, stale, .. }) = &mut self.dialog {
            if same_plan(&self.snapshot, plan) {
                if let Some(current) = self
                    .snapshot
                    .pr_details
                    .get(&plan.pr_key)
                    .and_then(|d| active_hold(d, self.snapshot.captured_at))
                {
                    plan.heartbeat_at = current.heartbeat_at;
                }
            } else {
                *stale = true;
            }
        }
        if let Some(Dialog::Merge {
            pr_key,
            head_sha,
            base_branch,
            merge_queue,
            method,
            stale,
            ..
        }) = &mut self.dialog
        {
            match same_direct_merge(
                &self.snapshot,
                pr_key,
                head_sha,
                base_branch,
                *merge_queue,
                *method,
            ) {
                Ok(resolved) => {
                    if method.is_none() && resolved.is_some() {
                        *method = resolved;
                    }
                }
                Err(_) => *stale = true,
            }
        }
    }

    pub fn actions(&self, d: &PrDetailSnapshot, item: &BoardItem, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let key = &d.pr_key;
        let session = d.session.as_ref().filter(|s| !s.session.stopped);
        let agent = session.map_or(d.next_launch.provider, |s| s.session.provider);
        let callout = col()
            .gap(px(7.))
            .p(px(14.))
            .bg(rgb(c.soft))
            .border_1()
            .border_color(rgb(c.rim))
            .rounded(px(10.));
        let callout = callout.when_some(
            session.filter(|s| s.can_attach && self.current_pane().is_none()),
            |e, s| {
                e.child(row().child(self.link(
                    format!("Open {}", agent.display_name()),
                    Send(UserAction::AttachSession { target: target(s) }),
                    cx,
                )))
            },
        );
        if let Some(plan) = active_hold(d, self.snapshot.captured_at) {
            let show = |defer| {
                Show(Dialog::Hold {
                    plan: Box::new(plan.clone()),
                    agent,
                    defer,
                    stale: !same_plan(&self.snapshot, plan),
                })
            };
            return callout
                .child(bold(
                    format!("{} asks to {}", agent.display_name(), hold_action(plan)),
                    15.,
                    c.ink,
                ))
                .when_some(plan.impact.as_deref(), |e, impact| {
                    e.child(label(impact, 13.5, c.second))
                })
                .child(
                    row()
                        .gap(px(8.))
                        .mt(px(3.))
                        .child(self.primary(hold_labels(plan.action_kind).review, show(false), cx))
                        .child(self.button("Not yet", show(true), cx)),
                );
        }
        if let Some(q) = &d.open_question {
            return callout
                .child(bold(
                    format!("{} needs your input", agent.display_name()),
                    15.,
                    c.ink,
                ))
                .child(label(&q.prompt, 14., c.second))
                .child(row().child(self.primary(
                    "Review options…",
                    Show(Dialog::Ask(Box::new(q.clone()), agent)),
                    cx,
                )));
        }
        let direct_merge = can_direct_merge(&self.snapshot, d, item);
        let mut actions = col().gap(px(7.));
        if direct_merge {
            let pr = &d.pull_request;
            let short_sha: String = pr.head_sha.chars().take(8).collect();
            let summary = if pr.merge_queue_enabled {
                format!("Merge queue for {}  ·  {short_sha}", clean(&pr.base_branch))
            } else if let Some(method) = pr
                .repo_merge_methods
                .and_then(RepoMergeMethods::preferred_method)
            {
                format!("{}  ·  {short_sha}", method.describe(&pr.base_branch))
            } else {
                format!("Target {}  ·  {short_sha}", clean(&pr.base_branch))
            };
            let cta = if pr.merge_queue_enabled {
                "Add to merge queue…"
            } else {
                "Merge…"
            };
            actions = actions.child(
                callout
                    .id("direct-merge-callout")
                    .test_support()
                    .child(bold("Ready to merge", 15., c.ink))
                    .child(label(summary, 13.5, c.second))
                    .child(row().gap(px(8.)).mt(px(3.)).child(self.primary(
                        cta,
                        Show(open_merge_dialog(d)),
                        cx,
                    ))),
            );
        } else if session.is_some()
            || item.eligible_workflows.is_empty()
            || !item
                .readiness
                .iter()
                .any(|entry| entry.label == item.status_sentence)
        {
            actions = actions.child(bold(&item.status_sentence, 13.5, c.second));
        }
        if let Some(s) = session {
            if self.current_pane().is_none() {
                if s.can_attach {
                    actions = actions.child(row().child(self.button(
                        format!("Open {}", agent.display_name()),
                        Send(UserAction::AttachSession { target: target(s) }),
                        cx,
                    )));
                }
                if let Some(hint) = &s.fallback_hint {
                    actions = actions.child(label(hint, 13., c.sub));
                }
            }
            return actions;
        }
        if d.session
            .as_ref()
            .is_some_and(|s| s.session.unexpected_exit_at.is_some())
        {
            actions = actions.child(label(
                "Agent exited. Start a new workflow to continue.",
                13.,
                c.bad,
            ));
        }
        if item.eligible_workflows.is_empty() {
            return actions;
        }
        if !matches!(
            d.repo_diagnostic,
            riposte_app::agent::RepoFolderDiagnostic::Mapped { .. }
        ) {
            actions = actions.child(self.repo_folder_card(&d.repo_diagnostic, cx));
        }
        let choice = self.overrides.get(key).copied();
        let winner = choice.unwrap_or(d.next_launch.provider);
        if let Some(r) = self
            .snapshot
            .provider_readiness
            .iter()
            .find(|r| r.provider == winner && !r.is_ready())
        {
            actions = actions.child(label(format!("{}  {}", r.reason, r.remedy), 13., c.bad));
        }
        actions.child(self.launcher(d, item, winner, direct_merge, cx))
    }

    #[allow(clippy::too_many_arguments)]
    fn merge_form(
        &self,
        pr_key: &PrKey,
        head_sha: &str,
        base_branch: &str,
        merge_queue: bool,
        method: Option<MergeMethod>,
        stale: bool,
        error_fallback: Option<&str>,
        cx: &Context<Self>,
    ) -> Div {
        let c = self.colors;
        let detail = self.snapshot.pr_details.get(pr_key);
        let target_clean = clean(base_branch);
        let mut form = col()
            .gap(px(11.))
            .child(bold(pr_key.slug(), 14., c.accent))
            .when(!target_clean.is_empty(), |e| {
                let target = format!("Target · {target_clean}");
                e.child(
                    mono(&target, 13., c.second)
                        .id("merge-target")
                        .role(Role::Label)
                        .aria_label(target)
                        .test_support(),
                )
            })
            .child(
                mono(head_sha, 13., c.second)
                    .p(px(10.))
                    .bg(rgb(c.side))
                    .rounded(px(6.)),
            );

        let merge_pending = self.merge_pending_for(pr_key);
        let allowed_methods = detail
            .and_then(|d| d.pull_request.repo_merge_methods)
            .map(RepoMergeMethods::allowed_methods)
            .unwrap_or_default();
        if merge_queue {
            form = form.child(label("Method   ·   GitHub merge queue", 14., c.second));
        } else if allowed_methods.len() > 1 {
            let mut seg = row()
                .id("merge-method-selector")
                .test_support()
                .flex_shrink_0()
                .h(ACTION_HEIGHT)
                .p(px(2.))
                .gap(px(2.))
                .rounded(px(7.))
                .border_1()
                .border_color(rgb(c.cut))
                .bg(rgb(c.side));
            for allowed in allowed_methods {
                let title = allowed.label();
                let selected = method == Some(allowed);
                let cell = row().w(px(82.)).h_full().rounded(px(5.)).justify_center();
                let cell = if selected {
                    cell.bg(rgb(if gpui_cn::Theme::global(cx).is_dark() {
                        c.rim
                    } else {
                        c.paper
                    }))
                    .child(bold(title, 13., c.ink))
                } else {
                    cell.hover(|e| e.bg(rgb(c.hover)))
                        .child(label(title, 13., c.sub))
                };
                if stale || merge_pending {
                    seg = seg.child(cell.id(format!("merge-method-{title}")));
                } else {
                    seg = seg.child(self.control(
                        title,
                        cell,
                        Intent::SelectMergeMethod(allowed),
                        cx,
                    ));
                }
            }
            form = form.child(
                row()
                    .gap(px(10.))
                    .child(bold("Method", 13., c.second))
                    .child(seg),
            );
        } else if let Some(&only) = allowed_methods.first() {
            form = form.child(label(
                format!("Method   ·   {}", only.label()),
                14.,
                c.second,
            ));
        }

        if let Some(d) = detail {
            let pr = &d.pull_request;
            for entry in riposte_core::pull::readiness_items(pr) {
                let color = match entry.state {
                    riposte_core::pull::ReadinessState::Pass => c.second,
                    riposte_core::pull::ReadinessState::Pending => c.need,
                    riposte_core::pull::ReadinessState::Fail => c.bad,
                };
                let prefix = match entry.kind {
                    riposte_core::pull::ReadinessKind::Checks => "Checks",
                    riposte_core::pull::ReadinessKind::Approvals
                    | riposte_core::pull::ReadinessKind::ChangesRequested => "Reviews",
                    riposte_core::pull::ReadinessKind::Threads => "Threads",
                    riposte_core::pull::ReadinessKind::Mergeability
                    | riposte_core::pull::ReadinessKind::Draft
                    | riposte_core::pull::ReadinessKind::StackedBase => "Status",
                    riposte_core::pull::ReadinessKind::Completeness => "Details",
                };
                form = form.child(label(format!("{prefix}   ·   {}", entry.label), 14., color));
            }
        }

        let live_state = if stale {
            Err(same_direct_merge(
                &self.snapshot,
                pr_key,
                head_sha,
                base_branch,
                merge_queue,
                method,
            )
            .err()
            .unwrap_or("This PR is no longer ready to merge. Close and re-check."))
        } else {
            same_direct_merge(
                &self.snapshot,
                pr_key,
                head_sha,
                base_branch,
                merge_queue,
                method,
            )
        };

        let fallback_workflow = error_fallback.and_then(|_| {
            if !detail.is_some_and(|d| d.session.as_ref().is_none_or(|s| s.session.stopped)) {
                return None;
            }
            let item = self
                .snapshot
                .board
                .items
                .iter()
                .find(|i| &i.key == pr_key)?;
            if item.eligible_workflows.contains(&WorkflowKind::Defend) {
                Some(WorkflowKind::Defend)
            } else if item.eligible_workflows.contains(&WorkflowKind::Attack) {
                Some(WorkflowKind::Attack)
            } else {
                None
            }
        });

        let build_footer = || {
            let mut footer = row()
                .gap(px(8.))
                .justify_end()
                .child(self.button("Cancel", Cancel, cx));
            if let Some(wf) = fallback_workflow {
                footer = footer.child(self.button(
                    format!("Start {}", workflow_name(wf)),
                    Intent::FallbackDefendFromMerge(pr_key.clone()),
                    cx,
                ));
            }
            footer
        };

        if merge_pending {
            let pending_btn = primary_body(c)
                .id("merge-in-progress-button")
                .test_support()
                .opacity(0.85)
                .child(
                    Spinner::new("merge-progress-spinner")
                        .size(px(14.))
                        .text_color(rgb(c.on_fill))
                        .accessibility_label("Merging pull request"),
                )
                .child(bold(
                    if merge_queue {
                        "Adding to queue…"
                    } else {
                        "Merging…"
                    },
                    13.,
                    c.on_fill,
                ));
            return form
                .child(
                    label(
                        if merge_queue {
                            "Verifying latest commit and adding to GitHub merge queue…"
                        } else {
                            "Verifying latest commit and merging on GitHub…"
                        },
                        13.,
                        c.sub,
                    )
                    .id("merge-in-progress-status")
                    .test_support(),
                )
                .child(row().justify_end().child(pending_btn));
        }
        if let Err(reason) = live_state {
            form = form.child(bold(reason, 14., c.bad));
            return if fallback_workflow.is_some() {
                form.child(build_footer())
            } else {
                form
            };
        }
        if self.snapshot.refresh.signed_out {
            return form.child(bold("Signed out. Run gh auth login.", 14., c.bad));
        }
        if self.snapshot.refresh.offline_since.is_some() {
            return form.child(bold(
                "Offline · Reconnect to merge this pull request.",
                14.,
                c.bad,
            ));
        }
        if !merge_queue && method.is_none() {
            return form.child(label("Loading repository merge settings…", 14., c.sub));
        }

        let confirm_label = if merge_queue {
            "Add to merge queue"
        } else {
            "Confirm merge"
        };
        let footer = build_footer().child(self.primary(
            confirm_label,
            direct_merge_action(pr_key, head_sha, base_branch, method),
            cx,
        ));
        form.child(footer)
    }

    fn hold_form(
        &self,
        h: &HoldRecord,
        agent: AgentProvider,
        defer: bool,
        stale: bool,
        cx: &Context<Self>,
    ) -> Div {
        let c = self.colors;
        let merge_plan = h
            .merge_plan
            .as_ref()
            .filter(|_| h.action_kind != HoldActionKind::Approve);
        let mut form = col()
            .gap(px(11.))
            .child(bold(
                format!("{}  ·  {}", agent.display_name(), h.pr_key.slug()),
                14.,
                c.accent,
            ))
            .when_some(merge_plan.and_then(merge_target), |e, base| {
                // The heading can abbreviate the branch, but the plan must show it in full.
                let target = format!("Target · {base}");
                e.child(
                    mono(&target, 13., c.second)
                        .id("hold-target")
                        .role(Role::Label)
                        .aria_label(target)
                        .test_support(),
                )
            })
            .child(
                mono(&h.head_sha, 13., c.second)
                    .p(px(10.))
                    .bg(rgb(c.side))
                    .rounded(px(6.)),
            );
        let stale = stale || !same_plan(&self.snapshot, h);
        if defer {
            let text = self.draft.read(cx).value().trim().to_owned();
            let note = (!text.is_empty()).then_some(text);
            form = form
                .child(label(
                    format!(
                        "Choose a message or write a note for {}.",
                        agent.display_name()
                    ),
                    14.,
                    c.second,
                ))
                .child(
                    row()
                        .gap(px(8.))
                        .flex_wrap()
                        .children(PRESETS.into_iter().map(|v| {
                            self.button(
                                v,
                                decide(
                                    h,
                                    HoldDecision::NotYet {
                                        note: Some(v.into()),
                                    },
                                ),
                                cx,
                            )
                        })),
                )
                .child(
                    Input::new(&self.draft)
                        .id("note")
                        .cleanable(true)
                        .suffix(mono(self.hint(Binding::Note), 12., c.sub)),
                );
            if !stale && !self.decision_pending() {
                return form.child(
                    row()
                        .gap(px(8.))
                        .justify_end()
                        .child(self.button("Cancel", Cancel, cx))
                        .child(self.primary(
                            if note.is_some() {
                                "Send note"
                            } else {
                                "Ask to wait"
                            },
                            decide(h, HoldDecision::NotYet { note }),
                            cx,
                        )),
                );
            }
        } else {
            if let Some(summary) = merge_plan.and_then(|p| p.summary.as_ref()) {
                form = form.child(label(summary, 14., c.second));
            }
            let ev = self
                .snapshot
                .pr_details
                .get(&h.pr_key)
                .and_then(|d| d.open_hold.as_ref())
                .filter(|_| !stale)
                .and_then(|r| r.readiness_evidence.as_ref())
                .or(h.readiness_evidence.as_ref());
            if let Some(ev) = ev {
                let checks_color = if ev.checks_passing {
                    c.second
                } else if ev.checks_pending {
                    c.need
                } else {
                    c.bad
                };
                form = form
                    .child(label(
                        format!("Checks   ·   {}", ev.checks_summary),
                        14.,
                        checks_color,
                    ))
                    .child(label(
                        format!(
                            "Approvals   ·   {}",
                            if ev.approvers.is_empty() {
                                "None recorded".into()
                            } else {
                                ev.approvers.join(", ")
                            }
                        ),
                        14.,
                        c.second,
                    ));
            } else {
                form = form.child(label("Checks and approvals unavailable", 14., c.bad));
            }
            form = form.child(label(
                format!(
                    "Impact   ·   {}",
                    h.impact
                        .as_deref()
                        .unwrap_or("No additional impact reported")
                ),
                14.,
                c.second,
            ));
            if !h.review_lines.is_empty() {
                let review = riposte_core::clean::clean_multiline(&h.review_lines.join("\n"));
                form = form.child(bold("Proposed review", 13., c.ink)).child(
                    div()
                        .bg(rgb(c.side))
                        .rounded(px(7.))
                        .p(px(12.))
                        .text_size(px(14.))
                        .line_height(px(21.))
                        .child(review),
                );
            }
            if !stale {
                if let Some(reason) = blocked(&self.snapshot, h) {
                    return form.child(bold(reason, 14., c.bad));
                }
                if !self.decision_pending() {
                    return form.child(
                        row()
                            .gap(px(8.))
                            .justify_end()
                            .child(self.button("Cancel", Cancel, cx))
                            .child(self.primary(
                                hold_labels(h.action_kind).confirm,
                                decide(h, HoldDecision::Go),
                                cx,
                            )),
                    );
                }
            }
        }
        let expired = !h.is_heartbeat_fresh(self.snapshot.captured_at)
            || self
                .snapshot
                .pr_details
                .get(&h.pr_key)
                .and_then(|d| d.open_hold.as_ref())
                .is_some_and(|cur| {
                    cur.id == h.id
                        && cur.revision == h.revision
                        && !cur.is_heartbeat_fresh(self.snapshot.captured_at)
                });
        form.child(bold(
            if expired {
                "Hold expired. Nothing sent."
            } else if stale {
                "This plan is out of date. Close it to review the latest version."
            } else {
                "Waiting for confirmation…"
            },
            14.,
            c.bad,
        ))
    }

    fn question(&self, q: &QuestionRecord, agent: AgentProvider, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let mut out = col()
            .gap(px(10.))
            .child(bold(
                format!("{}  ·  {}", agent.display_name(), q.pr_key.slug()),
                14.,
                c.accent,
            ))
            .child(bold(&q.prompt, 16., c.ink))
            .when_some(q.context.as_ref(), |e, t| e.child(label(t, 14., c.second)));
        let valid = self
            .snapshot
            .pr_details
            .get(&q.pr_key)
            .and_then(|d| d.open_question.as_ref())
            .is_some_and(|v| v.can_accept_answer(&q.id, q.revision, &q.session_id));
        let enabled = valid && !self.decision_pending();
        for (o, binding) in ordered_options(q).into_iter().zip(keys::OPTIONS) {
            let body = col()
                .gap(px(3.))
                .p(px(10.))
                .border_1()
                .border_color(rgb(if o.recommended { c.rim } else { c.cut }))
                .bg(rgb(if o.recommended { c.soft } else { c.paper }))
                .rounded(px(7.))
                .child(
                    row()
                        .gap(px(7.))
                        .child(chip(self.hint(binding), c.second, c.hover))
                        .child(bold(&o.label, 14., c.ink).flex_1())
                        .when(o.recommended, |e| {
                            e.child(chip("Recommended", c.accent, c.tint))
                        }),
                )
                .when_some(o.explanation.as_ref(), |e, t| e.child(label(t, 13., c.sub)));
            out = if enabled {
                out.child(self.control(
                    format!("answer-{}", o.id),
                    body,
                    answer(
                        q,
                        QuestionAnswer::Option {
                            option_id: o.id.clone(),
                        },
                    ),
                    cx,
                ))
            } else {
                out.child(body)
            };
        }
        let text = self.draft.read(cx).value().trim().to_owned();
        out = out
            .child(
                Input::new(&self.draft)
                    .id("reply")
                    .cleanable(true)
                    .suffix(mono(self.hint(Binding::Reply), 12., c.sub)),
            )
            .when_some(q.independent_work.as_ref(), |e, t| {
                e.child(label(t, 13., c.sub))
            });
        if !enabled {
            return out.child(bold(
                if valid {
                    "Sending reply…"
                } else {
                    "This question changed. Close and review the new question."
                },
                14.,
                c.bad,
            ));
        }
        out.child(
            row()
                .child(self.button(
                    format!("Let {} decide", agent.display_name()),
                    answer(q, QuestionAnswer::Delegated),
                    cx,
                ))
                .child(space())
                .when(!text.is_empty(), |e| {
                    e.child(self.primary(
                        "Send reply",
                        answer(q, QuestionAnswer::CustomReply { text }),
                        cx,
                    ))
                }),
        )
    }
    fn picker(&self, key: &PrKey, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let Some(d) = self.snapshot.pr_details.get(key) else {
            return label("PR no longer available", 14., c.bad);
        };
        let next = &d.next_launch;
        let picked = self.overrides.get(key).copied();
        let winner = picked.unwrap_or(next.provider);
        let mut chain = vec![format!(
            "{} · {}",
            next.provider.display_name(),
            next.winning_source
        )];
        chain.extend(
            next.fallbacks
                .iter()
                .map(|(p, s)| format!("{} · {s}", p.display_name())),
        );
        let mut out = col()
            .gap(px(10.))
            .child(label(
                format!(
                    "Applies to the next workflow on {}. Running sessions keep their agent.",
                    key.slug()
                ),
                14.,
                c.second,
            ))
            .child(bold(
                format!(
                    "Next agent · {} · {}",
                    winner.display_name(),
                    if picked.is_some() {
                        "your choice".into()
                    } else {
                        next.winning_source.to_string()
                    }
                ),
                14.,
                c.accent,
            ))
            .child(label(
                format!("Agent priority   {}", chain.join("  →  ")),
                13.,
                c.sub,
            ));
        for (provider, binding) in AgentProvider::ALL.into_iter().zip(keys::OPTIONS) {
            let r = self
                .snapshot
                .provider_readiness
                .iter()
                .find(|r| r.provider == provider);
            let info = r.map_or_else(
                || "Checking availability".into(),
                |r| {
                    if r.is_ready() {
                        "Ready".into()
                    } else {
                        format!("{}  {}", r.reason, r.remedy)
                    }
                },
            );
            let body = row()
                .gap(px(9.))
                .p(px(11.))
                .rounded(px(7.))
                .bg(rgb(if winner == provider { c.tint } else { c.side }))
                .child(chip(self.hint(binding), c.second, c.hover))
                .child(bold(provider.display_name(), 14., c.ink).w(px(115.)))
                .child(label(info, 13., c.second).flex_1())
                .when(winner == provider, |e| {
                    e.child(Glyph::Approved.draw(16., c.accent))
                });
            out =
                out.child(self.control(provider.id(), body, Pick(key.clone(), Some(provider)), cx));
        }
        out.child(row().child(self.link("Use configured agent", Pick(key.clone(), None), cx)))
    }

    pub fn choices(&self, cx: &App) -> Vec<(&'static str, String, Intent)> {
        use Binding as K;
        let query = self
            .draft
            .read(cx)
            .value()
            .trim()
            .to_lowercase()
            .replace('è', "e");
        let nav = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Alt+"
        };
        let mut commands = vec![
            ("Find a pull request", self.hint(K::Find), Search),
            ("Next PR that needs you", format!("{nav}J"), Next),
            ("Focus Inbox", format!("{nav}B"), Board),
        ];
        if self.week {
            for (name, k) in [
                ("Older week", K::PreviousWeek),
                ("Newer week", K::NextWeek),
                ("Write weekly report", K::WriteReport),
                ("Open weekly report", K::OpenReport),
            ] {
                if let Some(action) = self.week_action(k) {
                    commands.push((name, self.hint(k), action));
                }
            }
        } else if let (Some(d), Some(item)) = (self.current(), self.item()) {
            let key = &item.key;
            if can_direct_merge(&self.snapshot, d, item) {
                commands.push((
                    if d.pull_request.merge_queue_enabled {
                        "Add to merge queue…"
                    } else {
                        "Merge pull request…"
                    },
                    self.hint(K::Merge),
                    Show(open_merge_dialog(d)),
                ));
            }
            if d.session.as_ref().is_none_or(|s| s.session.stopped) {
                for &kind in &item.eligible_workflows {
                    let names = match kind {
                        WorkflowKind::Attack => ("Attack · Ask first", "Attack · Auto…"),
                        WorkflowKind::Defend => ("Defend · Ask first", "Defend · Auto…"),
                        WorkflowKind::Fleche => ("Flèche · Ask first", "Flèche · Auto…"),
                    };
                    let selected = self.overrides.get(key).copied();
                    commands.push((
                        names.0,
                        self.launch_hint(kind, false),
                        launch(key, kind, selected, FinishMode::Hold),
                    ));
                    commands.push((
                        names.1,
                        self.launch_hint(kind, true),
                        Show(Dialog::Launch(
                            key.clone(),
                            kind,
                            selected.unwrap_or(d.next_launch.provider),
                        )),
                    ));
                }
            }
            if d.open_question.is_some() {
                commands.push((
                    "Reply to question",
                    self.hint(K::Main),
                    self.pr_action(K::Main),
                ));
            }
            if let Some(plan) = active_hold(d, self.snapshot.captured_at) {
                commands.push((
                    hold_labels(plan.action_kind).review,
                    self.hint(K::GoAhead),
                    self.pr_action(K::GoAhead),
                ));
            }
            for (name, k) in [
                ("Not yet", K::NotYet),
                ("Pick agent", K::PickAgent),
                ("Open agent", K::Agent),
                ("Open pull request in browser", K::Browser),
                ("Stop session…", K::Stop),
            ] {
                let action = self.pr_action(k);
                if !matches!(action, Explain(_)) {
                    commands.push((name, self.hint(k), action));
                }
            }
            if self.current_pane().is_some() {
                commands.push(("Focus terminal", format!("{nav}L"), Focus));
                commands.push(("Toggle terminal", format!("{nav}T"), Collapse));
                commands.push(("Expand terminal", format!("{nav}E"), Expand));
            }
            commands.push((
                if self.all_history {
                    "Show recent history"
                } else {
                    "Show full history"
                },
                String::new(),
                History,
            ));
            commands.push((
                if self.show_done {
                    "Show five PRs merged today"
                } else {
                    "Show all PRs merged today"
                },
                self.hint(K::More),
                Done,
            ));
        }
        commands.extend([
            (
                if self.week {
                    "Back to Inbox"
                } else {
                    "Open Week"
                },
                self.hint(K::Week),
                Week,
            ),
            (
                "Refresh",
                self.hint(K::Refresh),
                Send(UserAction::Refresh { force_pr: None }),
            ),
            (
                "Notifications",
                self.hint(K::Notices),
                Show(Dialog::Notices),
            ),
            ("Check for updates", String::new(), CheckUpdates),
        ]);
        if let Some(latest) = self.available_update {
            commands.push((
                "What's new in Riposte",
                String::new(),
                Show(Dialog::ReleaseNotes(latest)),
            ));
        }
        commands.extend([
            (
                "Settings",
                if cfg!(target_os = "macos") {
                    "⌘,"
                } else {
                    "Ctrl+,"
                }
                .into(),
                Show(Dialog::Settings),
            ),
            ("Keyboard shortcuts", self.hint(K::Help), Show(Dialog::Help)),
            ("Light theme", String::new(), Theme(ThemeMode::Light)),
            ("Dark theme", String::new(), Theme(ThemeMode::Dark)),
            (
                "Follow system theme",
                String::new(),
                Theme(ThemeMode::System),
            ),
            ("Quit Riposte", self.hint(K::Quit), Quit),
        ]);
        commands.retain(|(name, _, _)| name.to_lowercase().replace('è', "e").contains(&query));
        commands
    }

    fn commands(&self, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let out = col()
            .gap(px(8.))
            .child(Input::new(&self.draft).id("command-search").cleanable(true));
        let commands = self.choices(cx);
        if commands.is_empty() {
            return out.child(label("No matching commands", 13., c.sub));
        }
        let mut list = gpui_cn::ScrollArea::new("command-list")
            .h(px(36. * commands.len().min(9) as f32))
            .track(&self.command_scroll);
        for (i, (name, key, action)) in commands.into_iter().enumerate() {
            list = list.child(
                self.control(
                    name,
                    row()
                        .h(px(36.))
                        .flex_shrink_0()
                        .px(px(12.))
                        .rounded(px(6.))
                        .when(i == self.highlight, |e| e.bg(rgb(c.tint)))
                        .child(label(name, 14., c.ink))
                        .child(space())
                        .when(!key.is_empty(), |e| e.child(chip(key, c.second, c.hover))),
                    action,
                    cx,
                ),
            );
        }
        out.child(list)
    }

    pub fn modal(&self, d: &Dialog, w: &Window, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let confirmation =
            |message: String, button: gpui_kit::base::ObservedElement<Stateful<Div>>| {
                col()
                    .gap(px(18.))
                    .child(label(message, 15., c.second))
                    .child(
                        row()
                            .gap(px(8.))
                            .justify_end()
                            .child(self.button("Cancel", Cancel, cx))
                            .child(button),
                    )
            };
        let hold_heading;
        let merge_heading;
        let (heading, form) = match d {
            Dialog::Hold {
                plan,
                agent,
                defer,
                stale,
            } => {
                let name = agent.display_name();
                let action = hold_action(plan);
                hold_heading = if *defer {
                    format!("{name} asks to {action}")
                } else {
                    format!("Let {name} {action}?")
                };
                (
                    hold_heading.as_str(),
                    self.hold_form(plan, *agent, *defer, *stale, cx),
                )
            }
            Dialog::Merge {
                pr_key,
                head_sha,
                base_branch,
                merge_queue,
                method,
                stale,
                error_fallback,
            } => {
                merge_heading = direct_merge_heading(base_branch, *merge_queue, *method);
                (
                    merge_heading.as_str(),
                    self.merge_form(
                        pr_key,
                        head_sha,
                        base_branch,
                        *merge_queue,
                        *method,
                        *stale,
                        error_fallback.as_deref(),
                        cx,
                    ),
                )
            }
            Dialog::Ask(q, a) => ("Reply to agent", self.question(q, *a, cx)),
            Dialog::Picker(key) => ("Pick agent", self.picker(key, cx)),
            Dialog::Settings => return self.settings_modal(w, cx),
            Dialog::Commands => ("Commands", self.commands(cx)),
            Dialog::Help => (
                "Keyboard shortcuts",
                self.help(w.viewport_size().width < px(780.)),
            ),
            Dialog::Notices => return self.notification_center_popover(w, cx),
            Dialog::ReleaseNotes(version) => return self.release_notes_modal(*version, w, cx),
            Dialog::Report(text) => (
                "Weekly report",
                div()
                    .text_size(px(14.))
                    .line_height(px(22.))
                    .child(riposte_core::clean::clean_multiline(text)),
            ),
            Dialog::Session(t) => {
                let message = format!(
                    "Stop the agent on {} and close its open decisions?",
                    t.pr_key.slug()
                );
                let action = Send(UserAction::StopSession { target: t.clone() });
                let button = self
                    .button("Stop session", action, cx)
                    .border_color(rgb(c.bad));
                ("Stop session?", confirmation(message, button))
            }
            Dialog::Launch(key, kind, p) => {
                let title = match kind {
                    WorkflowKind::Attack => "Start Attack with Auto?",
                    WorkflowKind::Defend => "Start Defend with Auto?",
                    WorkflowKind::Fleche => "Start Flèche with Auto?",
                };
                let permission_pending =
                    launcher::launch_permission_pending(&self.snapshot, key, *kind);
                if permission_pending {
                    let message = format!(
                        "Merge permissions for {} are not loaded yet. Refresh before confirming Auto so Riposte can verify whether {} may approve only or also merge.",
                        key.slug(),
                        p.display_name(),
                    );
                    let refresh = Send(UserAction::Refresh {
                        force_pr: Some(key.clone()),
                    });
                    (
                        title,
                        confirmation(message, self.primary("Refresh permissions", refresh, cx)),
                    )
                } else {
                    let viewer_can_land = self.snapshot.pr_details.get(key).map_or_else(
                        || {
                            self.snapshot
                                .board
                                .items
                                .iter()
                                .find(|i| &i.key == key)
                                .is_some_and(|i| i.viewer_can_land)
                        },
                        |d| launcher::can_land_for_workflow(&self.snapshot, &d.pull_request, *kind),
                    );
                    let permission = launcher::permission(*kind, viewer_can_land);
                    let message = format!(
                        "{} can {permission} {} without asking you first.",
                        p.display_name(),
                        key.slug()
                    );
                    let action = launch(key, *kind, Some(*p), FinishMode::Auto);
                    (
                        title,
                        confirmation(message, self.primary("Start with Auto", action, cx)),
                    )
                }
            }
            Dialog::Quit if self.busy() => (
                "Quit Riposte?",
                label("Waiting for the current action…", 13., c.sub),
            ),
            Dialog::Quit => {
                let message="Quitting closes embedded sessions. Agents running in other hosts will continue.".to_owned();
                (
                    "Quit Riposte?",
                    confirmation(message, self.button("Quit Riposte", ConfirmQuit, cx)),
                )
            }
        };
        let card_width = if matches!(d, Dialog::Help) {
            (w.viewport_size().width - px(48.)).min(px(740.))
        } else {
            px(570.)
        };
        let merge_pending = matches!(
            d,
            Dialog::Merge { pr_key, .. } if self.merge_pending_for(pr_key)
        );
        let header_close: AnyElement = if merge_pending {
            self.disabled_close_icon_button(
                "dialog-close",
                "Close",
                "Cannot close while merge is in progress",
            )
            .into_any_element()
        } else {
            self.close_icon_button("dialog-close", "Close", cx)
                .into_any_element()
        };
        let card = col()
            .id("dialog-card")
            .test_support()
            .w(card_width)
            .max_h(w.viewport_size().height - px(135.))
            .overflow_hidden()
            .shadow_xl()
            .bg(rgb(c.paper))
            .border_1()
            .border_color(rgb(c.cut))
            .rounded(px(14.))
            .p(px(22.))
            .gap(px(16.))
            .child(
                row()
                    .items_start()
                    .flex_shrink_0()
                    .gap(px(12.))
                    .child(
                        bold(heading, 21., c.ink)
                            .id("dialog-heading")
                            .role(Role::Heading)
                            .aria_label(clean(heading))
                            .test_support()
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(header_close),
            )
            .when_some(self.dialog_feedback.as_ref(), |e, msg| {
                e.child(
                    row()
                        .id("dialog-inline-feedback")
                        .test_support()
                        .flex_shrink_0()
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .bg(rgb(c.gold))
                        .border_1()
                        .border_color(rgb(c.need))
                        .child(bold(msg, 13., c.need).flex_1()),
                )
            })
            .child(
                div()
                    .id("dialog-content")
                    .flex_auto()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.dialog_scroll)
                    .child(form.flex_shrink_0()),
            );
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x0a0c1a70))
            .flex()
            .items_center()
            .justify_center()
            .child(maybe_enter(
                card,
                ("dialog-enter", self.dialog_generation),
                120,
                6.,
                cx,
            ))
    }

    fn release_notes_modal(&self, version: ReleaseVersion, w: &Window, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let current_version = env!("CARGO_PKG_VERSION");
        let notes = (self.available_update == Some(version))
            .then_some(self.available_update_notes.as_ref())
            .flatten();

        let mut body = col().px(px(22.)).py(px(16.)).gap(px(14.)).flex_shrink_0();
        if let Some(notes) = notes {
            if let Some(summary) = notes.summary.as_deref() {
                let summary_text = clean(summary);
                if !summary_text.is_empty() {
                    body = body.child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(21.))
                            .text_color(rgb(c.second))
                            .child(summary_text),
                    );
                }
            }
            if !notes.highlights.is_empty() {
                if notes.summary.is_some() {
                    body = body.child(bold("Highlights", 12., c.sub));
                }
                let mut list = col().gap(px(10.));
                for item in &notes.highlights {
                    let mut text_col = col().flex_1().min_w_0().gap(px(3.));
                    if let Some(title) = item.title.as_deref() {
                        text_col = text_col.child(bold(title, 13.5, c.ink));
                    }
                    text_col = text_col.child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(19.))
                            .text_color(rgb(c.second))
                            .child(clean(&item.detail)),
                    );
                    list = list.child(
                        row()
                            .items_start()
                            .gap(px(10.))
                            .p(px(12.))
                            .rounded(px(8.))
                            .bg(rgb(c.side))
                            .border_1()
                            .border_color(rgb(c.cut))
                            .child(
                                div()
                                    .mt(px(6.))
                                    .size(px(7.))
                                    .rounded_full()
                                    .flex_shrink_0()
                                    .bg(rgb(c.accent)),
                            )
                            .child(text_col),
                    );
                }
                body = body.child(list);
            }
            if notes.truncated {
                body = body.child(label(
                    "More changes are listed in the full release notes on GitHub.",
                    12.5,
                    c.sub,
                ));
            }
        } else {
            body = body.child(
                col()
                    .p(px(14.))
                    .rounded(px(8.))
                    .bg(rgb(c.side))
                    .border_1()
                    .border_color(rgb(c.cut))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .line_height(px(20.))
                            .text_color(rgb(c.second))
                            .child(
                                "Release highlights are not available for this version yet. Open GitHub to read the full changelog and download the update.",
                            ),
                    ),
            );
        }

        let scroll_chrome = if self.dialog_feedback.is_some() {
            320.
        } else {
            280.
        };
        let card = col()
            .id("release-notes-modal")
            .test_support()
            .w(px(580.))
            .max_h((w.viewport_size().height - px(120.)).max(px(280.)))
            .shadow_xl()
            .bg(rgb(c.paper))
            .border_1()
            .border_color(rgb(c.cut))
            .rounded(px(14.))
            .overflow_hidden()
            .child(
                row()
                    .flex_shrink_0()
                    .px(px(22.))
                    .py(px(18.))
                    .gap(px(12.))
                    .border_b_1()
                    .border_color(rgb(c.cut))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(bold(
                                format!("What's new in Riposte v{version}"),
                                19.,
                                c.ink,
                            ))
                            .child(label(
                                format!("You're currently on v{current_version}"),
                                12.5,
                                c.sub,
                            )),
                    )
                    .child(self.close_icon_button("release-notes-close", "Close", cx)),
            )
            .when_some(self.dialog_feedback.as_ref(), |e, msg| {
                e.child(
                    row()
                        .id("release-notes-inline-feedback")
                        .test_support()
                        .flex_shrink_0()
                        .mx(px(22.))
                        .mt(px(12.))
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .bg(rgb(c.gold))
                        .border_1()
                        .border_color(rgb(c.need))
                        .child(bold(msg, 13., c.need).flex_1()),
                )
            })
            .child(
                div()
                    .id("dialog-content")
                    .min_h_0()
                    .max_h((w.viewport_size().height - px(scroll_chrome)).max(px(120.)))
                    .overflow_y_scroll()
                    .track_scroll(&self.dialog_scroll)
                    .child(body),
            )
            .child(
                row()
                    .flex_shrink_0()
                    .px(px(22.))
                    .py(px(14.))
                    .gap(px(10.))
                    .border_t_1()
                    .border_color(rgb(c.cut))
                    .bg(rgb(c.side))
                    .child(label(
                        format!("github.com/{}", riposte_core::version::RELEASE_REPO),
                        12.,
                        c.sub,
                    ))
                    .child(space())
                    .child(self.button("Close", Cancel, cx))
                    .child(self.primary(
                        "Download on GitHub",
                        Send(UserAction::OpenRelease { version }),
                        cx,
                    )),
            );

        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x0a0c1a70))
            .flex()
            .items_center()
            .justify_center()
            .child(maybe_enter(
                card,
                ("release-notes-enter", self.dialog_generation),
                120,
                6.,
                cx,
            ))
    }
}

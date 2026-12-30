use super::*;
use decisions::workflow_name;
use gpui_cn::{Button, ButtonSize, DropdownMenu, MenuItem};

#[derive(Clone)]
pub struct Choice {
    pub key: PrKey,
    pub workflow: WorkflowKind,
    pub finish: FinishMode,
}

pub fn can_land_for_workflow(
    snapshot: &DashboardSnapshot,
    pr: &riposte_core::pull::PullRequest,
    kind: WorkflowKind,
) -> bool {
    let maintainer_repos = snapshot.config.maintainer_repos();
    riposte_core::pull::viewer_can_land(pr, kind.role(), &maintainer_repos)
}

/// Returns `true` when starting `Attack` with `Auto` cannot yet guarantee whether the agent will
/// only approve or also merge (for example, an overview-only external PR whose `viewerPermission`
/// has not been fetched yet, or a live cached PR missing `authorAssociation`).
pub fn auto_permission_pending(
    snapshot: &DashboardSnapshot,
    pr: &riposte_core::pull::PullRequest,
    kind: WorkflowKind,
) -> bool {
    if kind != WorkflowKind::Attack {
        return false;
    }
    if pr.viewer_permission.is_some_and(|perm| !perm.can_merge()) {
        return false;
    }
    let maintainer_repos = snapshot.config.maintainer_repos();
    let maintainer_landing = riposte_core::pull::landing_owner(pr, kind.role(), &maintainer_repos)
        == riposte_core::pull::LandingOwner::Maintainer;
    if maintainer_landing {
        return pr.viewer_permission.is_none();
    }
    !snapshot.is_demo && !pr.author_is_bot && pr.author_association.is_none()
}

/// Checks whether an `Auto` launch confirmation for `key` must wait for fresh PR permissions.
pub fn launch_permission_pending(
    snapshot: &DashboardSnapshot,
    key: &PrKey,
    kind: WorkflowKind,
) -> bool {
    snapshot
        .pr_details
        .get(key)
        .map_or(kind == WorkflowKind::Attack, |d| {
            auto_permission_pending(snapshot, &d.pull_request, kind)
        })
}

pub fn permission(kind: WorkflowKind, viewer_can_land: bool) -> &'static str {
    match (kind, viewer_can_land) {
        (WorkflowKind::Attack | WorkflowKind::Fleche, true) => "approve and merge",
        (WorkflowKind::Attack | WorkflowKind::Fleche, false) => "approve",
        (WorkflowKind::Defend, true) => "merge",
        (WorkflowKind::Defend, false) => "update",
    }
}

fn explanation(
    agent: AgentProvider,
    kind: WorkflowKind,
    finish: FinishMode,
    viewer_can_land: bool,
    permission_pending: bool,
) -> String {
    let name = agent.display_name();
    if kind == WorkflowKind::Defend && !viewer_can_land {
        return format!("{name} will address review feedback without merging.");
    }
    if finish == FinishMode::Auto {
        if permission_pending {
            return format!("Refresh permissions before letting {name} run Attack with Auto.");
        }
        return format!(
            "{name} can {} without asking.",
            permission(kind, viewer_can_land)
        );
    }
    let step = match (kind, viewer_can_land) {
        (WorkflowKind::Attack | WorkflowKind::Fleche, true) => "approving or merging",
        (WorkflowKind::Attack | WorkflowKind::Fleche, false) => "approving",
        (WorkflowKind::Defend, _) => "merging",
    };
    format!("{name} will ask before {step}.")
}

impl Inbox {
    pub(crate) fn idle_item(&self) -> Option<&BoardItem> {
        let d = self.current()?;
        if d.session.as_ref().is_some_and(|s| !s.session.stopped)
            || decisions::active_hold(d, self.snapshot.captured_at).is_some()
            || d.open_question.is_some()
        {
            return None;
        }
        self.item()
    }

    fn eligible(&self, key: &PrKey, workflow: WorkflowKind) -> bool {
        self.idle_item()
            .is_some_and(|item| item.key == *key && item.eligible_workflows.contains(&workflow))
    }

    pub fn can_launch(&self, key: &PrKey, workflow: WorkflowKind) -> bool {
        self.eligible(key, workflow)
            && !self
                .pending
                .iter()
                .any(|a| matches!(a, UserAction::StartWorkflow { pr_key, .. } if pr_key == key))
    }

    pub fn sync_launcher(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        // A refresh may reorder rows. Only keep an override for the same idle PR.
        if self
            .launch_choice
            .as_ref()
            .is_some_and(|choice| !self.eligible(&choice.key, choice.workflow))
        {
            self.launch_choice = None;
        }
        if self.workflow_menu.read(cx).is_open()
            && (self.week
                || self.dialog.is_some()
                || self
                    .idle_item()
                    .is_none_or(|item| item.eligible_workflows.len() < 2))
        {
            self.workflow_menu.update(cx, |menu, cx| menu.close(w, cx));
        }
    }

    pub fn launch_options(
        &self,
        d: &PrDetailSnapshot,
        primary: WorkflowKind,
    ) -> (WorkflowKind, FinishMode) {
        self.launch_choice
            .as_ref()
            .filter(|choice| choice.key == d.pr_key)
            .map_or((primary, d.next_launch.effective_finish), |choice| {
                (choice.workflow, choice.finish)
            })
    }

    fn workflow_picker(
        &self,
        item: &BoardItem,
        selected: WorkflowKind,
        cx: &Context<Self>,
    ) -> DropdownMenu {
        let entries: Vec<_> = item
            .eligible_workflows
            .iter()
            .map(|&workflow| {
                let view = cx.weak_entity();
                let key = item.key.clone();
                let name = workflow_name(workflow);
                MenuItem::new(name, name)
                    .radio(workflow == selected)
                    .on_select(move |w, cx| {
                        let _ = view.update(cx, |this, cx| {
                            if workflow != selected
                                && let Some(d) = this.current()
                            {
                                let choice = Choice {
                                    key: key.clone(),
                                    workflow,
                                    finish: d.next_launch.effective_finish,
                                };
                                this.act(Intent::ConfigureLaunch(choice), w, cx);
                            }
                        });
                    })
                    .into()
            })
            .collect();
        DropdownMenu::new("workflow", &self.workflow_menu)
            .align(gpui_kit::base::Align::Start)
            .menu_width(px(145.))
            .rounded(px(7.))
            .bg(rgb(self.colors.button))
            .trigger(
                Button::new("workflow-trigger")
                    .ghost()
                    .size(ButtonSize::Lg)
                    .h(ACTION_HEIGHT)
                    .w(px(104.))
                    .rounded(px(7.))
                    .text_color(rgb(self.colors.second))
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .label(workflow_name(selected))
                    .trailing_icon(Glyph::Down.draw(13., self.colors.sub)),
            )
            .items(move |_, _| entries.clone())
    }

    pub fn launch_displayed_workflow(&self, d: &PrDetailSnapshot, item: &BoardItem) -> Intent {
        let Some(&primary) = item.eligible_workflows.first() else {
            return Intent::Explain("This PR is already merged.");
        };
        let (workflow, finish) = self.launch_options(d, primary);
        let choice = self.overrides.get(&item.key).copied();
        if finish == FinishMode::Auto {
            Intent::Show(Dialog::Launch(
                item.key.clone(),
                workflow,
                choice.unwrap_or(d.next_launch.provider),
            ))
        } else {
            decisions::launch(&item.key, workflow, choice, FinishMode::Hold)
        }
    }

    pub fn launcher(
        &self,
        d: &PrDetailSnapshot,
        item: &BoardItem,
        agent: AgentProvider,
        secondary: bool,
        cx: &Context<Self>,
    ) -> Div {
        let Some(&primary) = item.eligible_workflows.first() else {
            return div();
        };
        let (workflow, finish) = self.launch_options(d, primary);
        let c = self.colors;
        let multiple = item.eligible_workflows.len() > 1;
        let mut controls = row().gap(px(10.)).w_full();
        controls = if multiple {
            controls.child(self.workflow_picker(item, workflow, cx))
        } else {
            controls.child(bold("Finish", 13., c.second).flex_shrink_0())
        };
        let mut modes = row()
            .flex_shrink_0()
            .h(ACTION_HEIGHT)
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(7.))
            .border_1()
            .border_color(rgb(c.cut))
            .bg(rgb(c.side));
        for (mode, title) in [(FinishMode::Hold, "Ask first"), (FinishMode::Auto, "Auto")] {
            let segment = row().w(px(73.)).h_full().rounded(px(5.)).justify_center();
            let segment = if mode == finish {
                segment
                    .bg(rgb(if Theme::global(cx).is_dark() {
                        c.rim
                    } else {
                        c.paper
                    }))
                    .child(bold(title, 13., c.ink))
            } else {
                segment
                    .hover(|e| e.bg(rgb(c.hover)))
                    .child(label(title, 13., c.sub))
            };
            modes = modes.child(self.control(
                title,
                segment,
                Intent::ConfigureLaunch(Choice {
                    key: item.key.clone(),
                    workflow,
                    finish: mode,
                }),
                cx,
            ));
        }
        let glyph = match workflow {
            WorkflowKind::Attack => Glyph::Review,
            WorkflowKind::Defend => Glyph::Shield,
            WorkflowKind::Fleche => Glyph::Package,
        };
        let title = if multiple {
            "Start".to_owned()
        } else {
            format!("Start {}", workflow_name(workflow))
        };
        let start = if secondary {
            action_body(c)
                .min_w(px(if multiple { 96. } else { 124. }))
                .child(glyph.draw(16., c.second))
                .child(bold(&title, 13., c.second).whitespace_nowrap())
        } else {
            primary_body(c)
                .min_w(px(if multiple { 96. } else { 124. }))
                .child(glyph.draw(16., c.on_fill))
                .child(bold(&title, 13., c.on_fill).whitespace_nowrap())
        };
        controls = controls
            .child(modes.id("finish-selector").test_support())
            .child(space())
            .child(self.control(title, start, self.launch_displayed_workflow(d, item), cx));
        col()
            .gap(px(9.))
            .py(px(14.))
            .border_y_1()
            .border_color(rgb(c.cut))
            .child(controls)
            .child(label(
                explanation(
                    agent,
                    workflow,
                    finish,
                    can_land_for_workflow(&self.snapshot, &d.pull_request, workflow),
                    auto_permission_pending(&self.snapshot, &d.pull_request, workflow),
                ),
                13.,
                if finish == FinishMode::Auto {
                    c.need
                } else {
                    c.sub
                },
            ))
    }
}

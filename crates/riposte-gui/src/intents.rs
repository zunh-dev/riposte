use super::*;

impl Inbox {
    pub fn remember_search(&mut self) {
        if self.saved_search.is_none() {
            self.saved_search = Some((self.query.clone(), self.selected.clone()));
        }
    }

    fn select_row(&mut self, key: PrKey) {
        self.scroll_to_row(&key);
        self.last_fold = None;
        self.selected = Some(key);
        self.all_history = false;
        self.expanded = false;
        self.detail_scroll.set_offset(Point::default());
    }

    pub fn act(&mut self, action: Intent, window: &mut Window, cx: &mut Context<Self>) {
        use Intent::*;
        if self.quitting {
            return;
        }
        // Never allow toolbar, shortcut, or navigation actions to tear down Settings while a
        // save is in flight.
        if self.settings.as_ref().is_some_and(|s| s.saving)
            && !matches!(
                action,
                Preferences(_)
                    | Dismiss
                    | DismissToast(_)
                    | RemoveNotification(_)
                    | ClearNotifications
                    | DismissUpdate
            )
        {
            return;
        }
        if self.dialog == Some(Dialog::Commands)
            && !matches!(
                action,
                Highlight(_) | Dismiss | Send(UserAction::AcknowledgeAutoExposure { .. })
            )
        {
            self.dialog = None;
            self.focus.focus(window, cx);
        }
        let before_selected = self.selected.clone();
        match action {
            Preferences(action) => self.settings_action(action, window, cx),
            Explain(message) => {
                if self.dialog.is_some() {
                    self.dialog_feedback = Some(message.into());
                } else {
                    self.push_feedback(message, notifications::NotificationTone::Info, cx);
                }
            }
            Edit => {
                self.draft.focus_handle(cx).focus(window, cx);
                self.dialog_scroll.scroll_to_bottom();
            }
            EndEdit => self.focus.focus(window, cx),
            Details => {
                self.expanded = false;
                self.details_focus = true;
                self.focus.focus(window, cx);
            }
            Scroll(down, page) => {
                if self.dialog.is_some() {
                    self.dialog_feedback = None;
                }
                let scroll = if self.dialog == Some(Dialog::Notices) {
                    let auto_has_overflow = self.snapshot.config.auto_exposure.is_some()
                        && self.auto_notice_scroll.max_offset().y > px(0.);
                    let auto_at_bottom = self.auto_notice_scroll.max_offset().y
                        + self.auto_notice_scroll.offset().y
                        <= px(1.);
                    let auto_scrolled = self.auto_notice_scroll.offset().y < px(-1.);
                    if auto_has_overflow && ((down && !auto_at_bottom) || (!down && auto_scrolled))
                    {
                        &self.auto_notice_scroll
                    } else {
                        &self.dialog_scroll
                    }
                } else if self.dialog.is_some() {
                    &self.dialog_scroll
                } else if self.week {
                    &self.week_scroll
                } else {
                    &self.detail_scroll
                };
                let step = if page {
                    scroll.bounds().size.height * 0.85
                } else {
                    px(40.)
                };
                let mut offset = scroll.offset();
                offset.y = (offset.y + if down { -step } else { step })
                    .clamp(-scroll.max_offset().y, px(0.));
                scroll.set_offset(offset);
            }
            Category(category) => {
                self.awaiting_initial_board = false;
                self.category = category;
                self.last_fold = None;
                if let Some(group) = category {
                    self.folded.remove(&group);
                }
                self.act(ClearSearch, window, cx);
            }
            Fold(group, fold) => {
                self.awaiting_initial_board = false;
                let changed = if fold {
                    self.folded.insert(group)
                } else {
                    self.folded.remove(&group)
                };
                if changed {
                    let generation = self.fold_generations.entry(group).or_insert(0);
                    *generation = generation.wrapping_add(1);
                }
                if fold {
                    self.last_fold = Some(group);
                } else {
                    self.last_fold = None;
                    self.selected = self
                        .visible()
                        .iter()
                        .find(|i| i.group == group)
                        .map(|i| i.key.clone())
                        .or_else(|| self.selected.clone());
                }
                self.focus.focus(window, cx);
            }
            ClearSearch => {
                self.saved_search = None;
                self.details_focus = false;
                if !self.query.is_empty() {
                    self.selected = self.before_search.take();
                    self.fold_generations.clear();
                }
                self.query.clear();
                self.search.update(cx, |s, cx| s.set_value("", window, cx));
                self.list_scroll.set_offset(Point::default());
                self.week = false;
                self.focus.focus(window, cx);
            }
            RestoreSearch => {
                let (query, selected) = self
                    .saved_search
                    .take()
                    .unwrap_or_else(|| (String::new(), self.selected.clone()));
                if self.query.is_empty() != query.is_empty() {
                    self.fold_generations.clear();
                }
                if query.is_empty() && !self.query.is_empty() {
                    self.selected = self.before_search.take().or(selected);
                } else {
                    self.selected = selected;
                }
                self.query = query.clone();
                self.search
                    .update(cx, |s, cx| s.set_value(query, window, cx));
                self.focus.focus(window, cx);
            }
            Preview(key) => {
                self.select_row(key);
            }
            Team(team) => {
                self.awaiting_initial_board = false;
                if self.dialog == Some(Dialog::Notices) {
                    self.dialog = None;
                    self.dialog_feedback = None;
                }
                self.saved_search = None;
                self.details_focus = false;
                self.team = team;
                self.last_fold = None;
                self.week = false;
                self.list_scroll.set_offset(Point::default());
                self.focus.focus(window, cx);
            }
            Select(key) => {
                if !self.visible().iter().any(|i| i.key == key) {
                    if let Some(item) = self.snapshot.board.items.iter().find(|i| i.key == key) {
                        let group = item.group;
                        if self
                            .team
                            .as_ref()
                            .is_some_and(|t| Some(t) != item.team.as_ref())
                        {
                            self.team = None;
                        }
                        self.reveal(group);
                        if group == AttentionGroup::DoneToday {
                            self.show_done = true;
                        }
                    }
                    self.query.clear();
                    self.before_search = None;
                    self.search.update(cx, |s, cx| s.set_value("", window, cx));
                }
                self.details_focus = false;
                self.saved_search = None;
                self.select_row(key);
                self.week = false;
                self.focus.focus(window, cx);
            }
            Next => {
                let keys: Vec<_> = self
                    .snapshot
                    .board
                    .items
                    .iter()
                    .filter(|i| i.group == AttentionGroup::NeedsYou)
                    .map(|i| &i.key)
                    .collect();
                if !keys.is_empty() {
                    let idx = keys
                        .iter()
                        .position(|k| Some(*k) == self.selected.as_ref())
                        .map_or(0, |i| (i + 1) % keys.len());
                    self.list_scroll.set_offset(Point::default());
                    self.act(Select(keys[idx].clone()), window, cx);
                }
            }
            Highlight(i) => {
                self.highlight = i;
                self.command_scroll.scroll_to_item(i);
            }
            History => {
                self.all_history = !self.all_history;
                if self.all_history {
                    self.history_expand_gen = self.history_expand_gen.wrapping_add(1);
                }
            }
            Done => self.show_done = !self.show_done,
            Board => {
                self.details_focus = false;
                self.saved_search = None;
                self.week = false;
                self.expanded = false;
                self.focus.focus(window, cx);
            }
            Search => {
                self.remember_search();
                self.week = false;
                self.search.focus_handle(cx).focus(window, cx);
            }
            ToolbarBack => {
                let context = if self.dialog.is_some() {
                    riposte_app::config::FocusContext::Dialog
                } else if self.week {
                    riposte_app::config::FocusContext::Week
                } else if self.search.focus_handle(cx).is_focused(window)
                    || self.saved_search.is_some()
                {
                    riposte_app::config::FocusContext::Search
                } else {
                    riposte_app::config::FocusContext::Board
                };
                let next = self.back_intent(context);
                self.act(next, window, cx);
                return;
            }
            Week => {
                let target = !self.week;
                self.act(SetWeek(target), window, cx);
                return;
            }
            SetWeek(target) => {
                if self.dialog == Some(Dialog::Notices) {
                    self.dialog = None;
                    self.dialog_feedback = None;
                }
                self.saved_search = None;
                self.focus.focus(window, cx);
                if self.week != target {
                    self.week = target;
                    self.fold_generations.clear();
                    if self.week {
                        self.dispatch(UserAction::LoadWeek { iso_week: None }, window, cx);
                    }
                }
            }
            Theme(mode) => {
                gpui_cn::Theme::change(mode, cx);
                self.sync_palette(cx);
            }
            Show(dialog) => {
                if matches!(
                    &self.dialog,
                    Some(Dialog::Merge { pr_key, .. }) if self.merge_pending_for(pr_key)
                ) {
                    return;
                }
                if dialog == Dialog::Settings
                    && self.dialog == Some(Dialog::Settings)
                    && self.settings.is_some()
                {
                    return;
                }
                self.dialog_feedback = None;
                if dialog == Dialog::Notices {
                    self.notifications.filter = notifications::NotificationFilter::All;
                    self.auto_notice_scroll = ScrollHandle::new();
                    self.notifications
                        .mark_all_read_and_hide_non_pinned_toasts();
                } else if matches!(dialog, Dialog::ReleaseNotes(_)) {
                    self.notifications
                        .mark_tag_read(notifications::UPDATE_NOTIFICATION_TAG);
                }
                self.highlight = 0;
                self.command_scroll = ScrollHandle::new();
                self.dialog_scroll = ScrollHandle::new();
                let placeholder = match dialog {
                    Dialog::Commands => "Find a command…",
                    Dialog::Hold { .. } => "Add a note…",
                    _ => "Type a reply…",
                };
                self.draft.update(cx, |s, cx| {
                    s.set_placeholder(placeholder, window, cx);
                    s.set_value("", window, cx);
                });
                if dialog == Dialog::Commands {
                    self.draft.focus_handle(cx).focus(window, cx);
                } else {
                    self.focus.focus(window, cx);
                }
                self.dialog_generation = self.dialog_generation.wrapping_add(1);
                let merge_refresh_key = match &dialog {
                    Dialog::Merge { pr_key, .. } if !self.snapshot.is_demo => Some(pr_key.clone()),
                    _ => None,
                };
                let settings = dialog == Dialog::Settings;
                self.dialog = Some(dialog);
                self.settings = None;
                if settings {
                    self.open_settings(window, cx);
                }
                if let Some(pr_key) = merge_refresh_key {
                    self.dispatch(
                        UserAction::Refresh {
                            force_pr: Some(pr_key),
                        },
                        window,
                        cx,
                    );
                }
            }
            OpenSettingsPage(page) => {
                if matches!(
                    &self.dialog,
                    Some(Dialog::Merge { pr_key, .. }) if self.merge_pending_for(pr_key)
                ) {
                    return;
                }
                if self.dialog == Some(Dialog::Settings) && self.settings.is_some() {
                    self.settings_action(settings::Action::Page(page), window, cx);
                    return;
                }
                self.dialog_feedback = None;
                self.highlight = 0;
                self.command_scroll = ScrollHandle::new();
                self.dialog_scroll = ScrollHandle::new();
                self.focus.focus(window, cx);
                self.dialog_generation = self.dialog_generation.wrapping_add(1);
                self.dialog = Some(Dialog::Settings);
                self.settings = None;
                self.open_settings_on_page(page, window, cx);
            }
            OpenUpdatesAndCheck => {
                if matches!(
                    &self.dialog,
                    Some(Dialog::Merge { pr_key, .. }) if self.merge_pending_for(pr_key)
                ) {
                    return;
                }
                if self.dialog == Some(Dialog::Settings) && self.settings.is_some() {
                    self.settings_action(
                        settings::Action::Page(settings::Page::Updates),
                        window,
                        cx,
                    );
                    self.check_updates(true, window, cx);
                    return;
                }
                self.dialog_feedback = None;
                self.highlight = 0;
                self.command_scroll = ScrollHandle::new();
                self.dialog_scroll = ScrollHandle::new();
                self.focus.focus(window, cx);
                self.dialog_generation = self.dialog_generation.wrapping_add(1);
                self.dialog = Some(Dialog::Settings);
                self.settings = None;
                self.open_settings_on_page(settings::Page::Updates, window, cx);
                self.check_updates(true, window, cx);
            }
            Cancel => {
                if self.settings.as_ref().is_some_and(|s| s.saving)
                    || matches!(
                        &self.dialog,
                        Some(Dialog::Merge { pr_key, .. }) if self.merge_pending_for(pr_key)
                    )
                {
                    return;
                }
                self.dialog_feedback = None;
                self.settings = None;
                self.dialog = None;
                self.focus.focus(window, cx);
            }
            Dismiss => {
                self.notifications.dismiss_non_pinned_toasts();
            }
            DismissToast(id) => self.dismiss_toast(id, cx),
            RemoveNotification(id) => self.remove_notification(id, cx),
            ClearNotifications => self.clear_all_notifications(cx),
            SetNotificationFilter(filter) => {
                self.notifications.filter = filter;
                self.notifications.mark_filter_read(filter);
                self.dialog_scroll = ScrollHandle::new();
            }
            OpenNotificationPr(id, pr_key) => {
                self.open_notification_pr(id, pr_key, window, cx);
                return;
            }
            DismissUpdate => self.dismiss_update_notification(),
            CheckUpdates => self.check_updates(true, window, cx),
            FindRepoFolder(repo_slug) => self.find_repo_folder(repo_slug, window, cx),
            ChooseRepoFolder(repo_slug) => self.choose_repo_folder(repo_slug, window, cx),
            LinkRepoFolder(repo_slug, folder) => {
                self.link_repo_folder(repo_slug, folder, window, cx)
            }
            ConfigureLaunch(choice) => {
                if self.can_launch(&choice.key, choice.workflow) {
                    self.launch_choice = Some(choice);
                    self.focus.focus(window, cx);
                }
            }
            SelectMergeMethod(chosen) => {
                let pending = matches!(
                    &self.dialog,
                    Some(Dialog::Merge { pr_key, .. }) if self.merge_pending_for(pr_key)
                );
                if !pending
                    && let Some(Dialog::Merge {
                        pr_key,
                        merge_queue: false,
                        method,
                        stale: false,
                        ..
                    }) = &mut self.dialog
                    && self
                        .snapshot
                        .pr_details
                        .get(pr_key)
                        .and_then(|d| d.pull_request.repo_merge_methods)
                        .is_some_and(|allowed| allowed.allows(chosen))
                {
                    *method = Some(chosen);
                }
            }
            FallbackDefendFromMerge(pr_key) => {
                self.dialog = None;
                self.dialog_feedback = None;
                self.focus.focus(window, cx);
                let workflow = self
                    .snapshot
                    .board
                    .items
                    .iter()
                    .find(|i| i.key == pr_key)
                    .and_then(|i| {
                        if i.eligible_workflows.contains(&WorkflowKind::Defend) {
                            Some(WorkflowKind::Defend)
                        } else if i.eligible_workflows.contains(&WorkflowKind::Attack) {
                            Some(WorkflowKind::Attack)
                        } else {
                            None
                        }
                    })
                    .unwrap_or(WorkflowKind::Defend);
                let choice = self.overrides.get(&pr_key).copied();
                let intent = decisions::launch(&pr_key, workflow, choice, FinishMode::Hold);
                self.act(intent, window, cx);
                return;
            }
            Pick(key, provider) => {
                if let Some(p) = provider {
                    self.overrides.insert(key, p);
                } else {
                    self.overrides.remove(&key);
                }
                self.dialog = None;
            }
            Send(a) => {
                if self.can_submit(&a) {
                    if let UserAction::StopSession { target } = &a {
                        self.close_owned_pane(target, window, cx);
                    }
                    self.dispatch(a, window, cx);
                } else {
                    self.push_feedback(
                        "The decision changed. Review the current request.",
                        notifications::NotificationTone::Attention,
                        cx,
                    );
                }
            }
            DismissTerminal => self.dismiss_terminal(window, cx),
            Collapse | Expand | Focus => {
                self.week = false;
                if self.current_pane().is_some() {
                    self.collapsed = matches!(action, Collapse) && !self.collapsed;
                    self.expanded = matches!(action, Expand) && !self.expanded;
                    if matches!(action, Focus) || self.expanded {
                        if let Some(p) = self.current_pane() {
                            p.state.read(cx).focus_handle().clone().focus(window, cx);
                        }
                    } else {
                        self.focus.focus(window, cx);
                    }
                }
            }
            Quit => {
                if self.needs_guard(cx) {
                    self.act(Show(Dialog::Quit), window, cx);
                } else {
                    self.act(ConfirmQuit, window, cx);
                }
            }
            ConfirmQuit => self.shutdown(cx),
        }
        self.reselect(window, cx);
        if self.selected != before_selected {
            self.all_history = false;
        }
        cx.notify();
    }

    pub fn dispatch(&mut self, action: UserAction, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending.contains(&action) {
            return;
        }
        // The hold may disappear from the next snapshot before the reply arrives.
        let permission = match (&action, &self.dialog) {
            (UserAction::DecideHold { request }, Some(Dialog::Hold { plan, agent, .. }))
                if matches!(request.decision, riposte_app::store::HoldDecision::Go) =>
            {
                let allowed = decisions::hold_labels(plan.action_kind).permission;
                Some((
                    format!("{} can now {allowed}", agent.display_name()),
                    request.pr_key.clone(),
                ))
            }
            _ => None,
        };
        self.pending.push(action.clone());
        if matches!(action, UserAction::Refresh { .. }) {
            self.sync_refresh_spin(cx);
            cx.notify();
        }
        let client = self.client.clone();
        let a = action.clone();
        let task = self.runtime.spawn(async move { client.dispatch(a).await });
        let generation = self.dialog_generation;
        cx.spawn_in(window, async move |this, cx| {
            let result = task
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r.map_err(|e| e.to_string()));
            let _ = this.update_in(cx, |this, w, cx| {
                let quiet = matches!(
                    action,
                    UserAction::SetFocused { .. }
                        | UserAction::LoadWeek { .. }
                        | UserAction::Refresh { .. }
                        | UserAction::RefreshProviderReadiness
                        | UserAction::AcknowledgeAutoExposure { .. }
                );
                // The watch wake and the reply can arrive in either order.
                let snapshot = this.client.subscribe().borrow().clone();
                this.receive(snapshot, w, cx);
                this.pending.retain(|a| a != &action);
                if matches!(action, UserAction::Refresh { .. }) {
                    this.sync_refresh_spin(cx);
                }
                match result {
                    Ok(ActionOutcome::InteractiveHandoff { session, spec }) => {
                        this.overrides.remove(&session.pr_key);
                        if !this
                            .snapshot
                            .pr_details
                            .get(&session.pr_key)
                            .and_then(|d| d.session.as_ref())
                            .is_some_and(|s| {
                                s.session.session_id == session.session_id && !s.session.stopped
                            })
                        {
                            this.push_app_notification(
                                "Session ended",
                                "Session ended before it could open.",
                                notifications::NotificationTone::Error,
                                Some(session.pr_key.clone()),
                                cx,
                            );
                            this.dispatch(
                                UserAction::EmbeddedClosed {
                                    unexpected: true,
                                    target: SessionTarget {
                                        pr_key: session.pr_key,
                                        session_id: session.session_id,
                                    },
                                },
                                w,
                                cx,
                            );
                            cx.notify();
                            return;
                        }
                        if matches!(this.dialog, Some(Dialog::Launch(..)))
                            && this.dialog_generation == generation
                        {
                            this.dialog = None;
                        }
                        this.mount(&session, Some(spec), w, cx);
                        if this.selected.as_ref() == Some(&session.pr_key)
                            && this.dialog.is_none()
                            && !this.week
                        {
                            this.act(Intent::Focus, w, cx);
                        }
                    }
                    Ok(
                        ActionOutcome::Accepted { message }
                        | ActionOutcome::FocusedExternal { message },
                    ) => {
                        if !quiet {
                            let merge_matches = match (&this.dialog, &action) {
                                (
                                    Some(Dialog::Merge {
                                        pr_key,
                                        head_sha,
                                        base_branch,
                                        ..
                                    }),
                                    UserAction::MergePullRequest { request },
                                ) => {
                                    *pr_key == request.pr_key
                                        && *head_sha == request.head_sha
                                        && *base_branch == request.base_branch
                                }
                                _ => false,
                            };
                            let close_dialog = this.dialog.is_some()
                                && (this.dialog_generation == generation || merge_matches)
                                && (!matches!(
                                    action,
                                    UserAction::EmbeddedClosed { .. }
                                        | UserAction::OpenBrowser { .. }
                                        | UserAction::OpenCommit { .. }
                                        | UserAction::OpenRelease { .. }
                                ) || (matches!(action, UserAction::OpenRelease { .. })
                                    && matches!(this.dialog, Some(Dialog::ReleaseNotes(_)))))
                                && !(matches!(action, UserAction::Refresh { .. })
                                    && matches!(this.dialog, Some(Dialog::Launch(..))));
                            if close_dialog {
                                this.dialog = None;
                                this.dialog_feedback = None;
                                this.focus.focus(w, cx);
                            }
                            if let Some((title, key)) = permission {
                                this.push_app_notification(
                                    title,
                                    "",
                                    notifications::NotificationTone::Success,
                                    Some(key),
                                    cx,
                                );
                            } else if let UserAction::MergePullRequest { request } = &action {
                                this.push_app_notification(
                                    clean(&message),
                                    "",
                                    notifications::NotificationTone::Success,
                                    Some(request.pr_key.clone()),
                                    cx,
                                );
                            } else {
                                this.push_feedback(
                                    clean(&message),
                                    notifications::NotificationTone::Info,
                                    cx,
                                );
                            }
                        }
                        if let UserAction::OpenReport { iso_week, .. } = &action
                            && this.dialog.is_none()
                            && this.week
                            && this.snapshot.week.iso_week == *iso_week
                            && let Some(text) = this.client.report_preview(iso_week)
                        {
                            this.act(Intent::Show(Dialog::Report(text.into())), w, cx);
                        }
                        if let UserAction::StartWorkflow { pr_key, .. } = &action {
                            this.overrides.remove(pr_key);
                        }
                    }
                    Ok(ActionOutcome::Stale { message }) => {
                        let clean_msg = clean(&message);
                        if let (
                            UserAction::MergePullRequest { request },
                            Some(Dialog::Merge {
                                pr_key,
                                head_sha,
                                base_branch,
                                stale,
                                error_fallback,
                                ..
                            }),
                        ) = (&action, &mut this.dialog)
                            && *pr_key == request.pr_key
                            && *head_sha == request.head_sha
                            && *base_branch == request.base_branch
                        {
                            *stale = true;
                            *error_fallback = Some(clean_msg.clone());
                        }
                        if this.dialog.is_some() {
                            this.dialog_feedback = Some(clean_msg.clone());
                        }
                        this.push_feedback(clean_msg, notifications::NotificationTone::Error, cx);
                    }
                    Ok(ActionOutcome::Refused { message }) | Err(message) => {
                        let clean_msg = clean(&message);
                        if let (
                            UserAction::MergePullRequest { request },
                            Some(Dialog::Merge {
                                pr_key,
                                head_sha,
                                base_branch,
                                error_fallback,
                                ..
                            }),
                        ) = (&action, &mut this.dialog)
                            && *pr_key == request.pr_key
                            && *head_sha == request.head_sha
                            && *base_branch == request.base_branch
                        {
                            *error_fallback = Some(clean_msg.clone());
                        }
                        if this.dialog.is_some() {
                            this.dialog_feedback = Some(clean_msg.clone());
                        }
                        this.push_feedback(clean_msg, notifications::NotificationTone::Error, cx);
                    }
                }
                this.sync_panes(w, cx);
                cx.notify();
            });
        })
        .detach();
    }
}

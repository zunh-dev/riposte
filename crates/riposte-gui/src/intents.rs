use super::*;

impl Inbox {
    pub fn remember_search(&mut self) {
        if self.saved_search.is_none() {
            self.saved_search = Some((self.query.clone(), self.selected.clone()));
        }
    }

    fn select_row(&mut self, key: PrKey) {
        // The scroll container includes a header for each group and
        // an empty-state row when the first group is clear.
        let items = self.visible();
        if let Some(i) = items.iter().position(|v| v.key == key) {
            let groups = items[..=i]
                .windows(2)
                .filter(|pair| pair[0].group != pair[1].group)
                .count()
                + 1;
            let empty = if items[0].group == AttentionGroup::NeedsYou {
                0
            } else {
                2
            };
            self.list_scroll.scroll_to_item(i + groups + empty);
        }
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
        if self.dialog == Some(Dialog::Commands)
            && !matches!(
                action,
                Highlight(_) | Dismiss | Send(UserAction::AcknowledgeAutoExposure { .. })
            )
        {
            self.dialog = None;
            self.focus.focus(window, cx);
        }
        match action {
            Explain(message) => self.notice = Some(message.into()),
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
                let scroll = if self.dialog.is_some() {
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
            RestoreSearch => {
                let (query, selected) = self
                    .saved_search
                    .take()
                    .unwrap_or_else(|| (String::new(), self.selected.clone()));
                self.query = query.clone();
                self.selected = selected;
                self.search
                    .update(cx, |s, cx| s.set_value(query, window, cx));
                self.focus.focus(window, cx);
            }
            Preview(key) => {
                self.select_row(key);
            }
            Team(team) => {
                self.saved_search = None;
                self.details_focus = false;
                self.team = team;
                self.week = false;
                self.list_scroll.set_offset(Point::default());
                self.focus.focus(window, cx);
            }
            Select(key) => {
                if !self.visible().iter().any(|i| i.key == key) {
                    self.team = None;
                    self.query.clear();
                    self.search.update(cx, |s, cx| s.set_value("", window, cx));
                    self.show_done = true;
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
            History => self.all_history = !self.all_history,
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
            Week => {
                self.week = !self.week;
                self.focus.focus(window, cx);
                if self.week {
                    self.dispatch(UserAction::LoadWeek { iso_week: None }, window, cx);
                }
            }
            Theme(mode) => {
                gpui_cn::Theme::change(mode, cx);
                self.sync_palette(cx);
            }
            Show(dialog) => {
                if dialog != Dialog::Notices {
                    self.notice = None;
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
                self.dialog = Some(dialog);
            }
            Cancel => {
                self.dialog = None;
                self.focus.focus(window, cx);
            }
            Dismiss => self.notice = None,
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
                    self.dispatch(a, window, cx);
                } else {
                    self.notice = Some("The decision changed. Review the current request.".into());
                }
            }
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
        cx.notify();
    }

    pub fn dispatch(&mut self, action: UserAction, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending.contains(&action) {
            return;
        }
        self.pending.push(action.clone());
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
                this.pending.retain(|a| a != &action);
                let quiet = matches!(
                    action,
                    UserAction::SetFocused { .. }
                        | UserAction::LoadWeek { .. }
                        | UserAction::Refresh { .. }
                        | UserAction::AcknowledgeAutoExposure { .. }
                );
                // The watch wake and the reply can arrive in either order.
                let snapshot = this.client.subscribe().borrow().clone();
                this.receive(snapshot, w, cx);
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
                            this.notice = Some("Session ended before it could open.".into());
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
                            if this.dialog.is_some()
                                && this.dialog_generation == generation
                                && !matches!(action, UserAction::EmbeddedClosed { .. })
                            {
                                this.dialog = None;
                                this.focus.focus(w, cx);
                            }
                            this.notice = Some(clean(&message));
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
                    Ok(ActionOutcome::Stale { message } | ActionOutcome::Refused { message })
                    | Err(message) => this.notice = Some(clean(&message)),
                }
                this.sync_panes(w, cx);
                cx.notify();
            });
        })
        .detach();
    }
}

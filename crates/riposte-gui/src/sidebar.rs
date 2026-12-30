use super::board::{LiveBadgeState, live_badge_state, ownership, title_parts};
use super::*;
use AttentionGroup::*;
use Intent::*;
use riposte_core::board::RowClauseTone;

const GROUPS: [AttentionGroup; 4] = [NeedsYou, WithAgent, Waiting, DoneToday];

pub(super) enum ListRow<'a> {
    Header(AttentionGroup, usize),
    Pr(&'a BoardItem),
}

impl Inbox {
    pub(super) fn shown(&self, group: AttentionGroup) -> bool {
        !self.query.is_empty()
            || (self.category.is_none_or(|g| g == group) && !self.folded.contains(&group))
    }

    pub(super) fn reveal(&mut self, group: AttentionGroup) {
        if self.category.is_some() {
            self.category = Some(group);
        }
        self.folded.remove(&group);
        if self.last_fold == Some(group) {
            self.last_fold = None;
        }
    }

    pub(super) fn scroll_to_row(&self, key: &PrKey) {
        if let Some(index) = self
            .rows()
            .iter()
            .position(|row| matches!(row, ListRow::Pr(item) if &item.key == key))
        {
            self.list_scroll.scroll_to_item(index);
        }
    }

    // A refresh moves the row, not keyboard focus or the user's place in Details.
    pub(super) fn follow_selection(&mut self, previous: AttentionGroup) {
        let Some(item) = self.item().filter(|item| self.matches(item)) else {
            return;
        };
        let group = item.group;
        let moved = group != previous;
        if moved && self.query.is_empty() {
            self.reveal(group);
        }
        let Some(key) = &self.selected else { return };
        // Later merges can also push the selected row past the initial Done today limit.
        let expand = group == DoneToday
            && !self.show_done
            && self.query.is_empty()
            && !self.visible().iter().any(|item| &item.key == key);
        if expand {
            self.show_done = true;
        }
        if moved || expand {
            self.scroll_to_row(key);
        }
    }

    pub(super) fn sidebar_key(&self, key: &str) -> Option<Intent> {
        match key {
            "up" | "down" => {
                let i = GROUPS
                    .iter()
                    .position(|g| Some(*g) == self.category)
                    .unwrap_or(GROUPS.len());
                let n = GROUPS.len() + 1;
                Some(Category(
                    GROUPS
                        .get((i + if key == "up" { n - 1 } else { 1 }) % n)
                        .copied(),
                ))
            }
            "left" | "right" if self.query.is_empty() => {
                let group = self.category.or_else(|| {
                    if key == "right" {
                        self.last_fold.or_else(|| self.folded.first().copied())
                    } else {
                        self.item().map(|i| i.group)
                    }
                })?;
                Some(Fold(group, key == "left"))
            }
            _ => None,
        }
    }

    fn count(&self, category: Option<AttentionGroup>) -> usize {
        self.snapshot
            .board
            .items
            .iter()
            .filter(|i| category.is_none_or(|g| i.group == g) && self.matches(i))
            .count()
    }

    // The scroll handle indexes direct children, including collapsed headings.
    pub(super) fn rows(&self) -> Vec<ListRow<'_>> {
        let visible = self.visible();
        let mut rows = vec![];
        for group in GROUPS {
            let count = self.count(Some(group));
            if (self.query.is_empty() && self.category.is_some_and(|g| g != group))
                || (!self.query.is_empty() && count == 0)
            {
                continue;
            }
            rows.push(ListRow::Header(group, count));
            rows.extend(
                visible
                    .iter()
                    .copied()
                    .filter(|i| i.group == group)
                    .map(ListRow::Pr),
            );
        }
        rows
    }

    pub(super) fn sidebar(&self, compact: bool, cx: &Context<Self>) -> impl IntoElement {
        let c = self.colors;
        let mut rail = col()
            .id("sidebar")
            .h_full()
            .overflow_y_scroll()
            .w(relative(0.165))
            .min_w(px(155.))
            .max_w(px(220.))
            .flex_shrink_0()
            .bg(rgb(c.chrome))
            .border_r_1()
            .border_color(rgb(c.cut))
            .px(px(if compact { 6. } else { 10. }))
            .py(px(17.))
            .gap(px(3.))
            .child(bold("Inbox", 12., c.sub).pl(px(10.)).mb(px(5.)));
        let entry = || {
            row()
                .h(px(36.))
                .flex_shrink_0()
                .rounded(px(7.))
                .px(px(if compact { 7. } else { 10. }))
                .gap(px(if compact { 6. } else { 9. }))
                .hover(|e| e.bg(rgb(c.hover)))
        };
        for (group, icon) in [
            (Some(NeedsYou), Glyph::Inbox),
            (Some(WithAgent), Glyph::Terminal),
            (Some(Waiting), Glyph::Clock),
            (Some(DoneToday), Glyph::Approved),
            (None, Glyph::All),
        ] {
            let title = group.map_or("All PRs", AttentionGroup::label);
            let active = group
                == if self.query.is_empty() {
                    self.category
                } else {
                    None
                };
            let count = self.count(group);
            let fg = if active { c.accent } else { c.second };
            let item = entry()
                .when(active, |e| e.bg(rgb(c.tint)))
                .child(icon.draw(16., fg))
                .child(bold(title, 13., fg).flex_1().whitespace_nowrap())
                .child(if group == Some(NeedsYou) && count > 0 {
                    chip(count.to_string(), c.need, c.gold)
                } else {
                    label(count.to_string(), 12., if active { fg } else { c.sub }).px(px(4.))
                });
            rail = rail.child(self.control(format!("category-{title}"), item, Category(group), cx));
        }
        rail = rail.child(bold("Teams", 12., c.sub).pl(px(10.)).mt(px(22.)).mb(px(5.)));
        let board = &self.snapshot.board;
        for (team, count) in std::iter::once((None, board.all_needs_you_count)).chain(
            board
                .team_counts
                .iter()
                .map(|t| (Some(t.key.clone()), t.needs_you_count)),
        ) {
            let active = self.team == team;
            let name = team.as_deref().unwrap_or("All teams");
            let mut initial = row()
                .size(px(19.))
                .justify_center()
                .rounded(px(5.))
                .bg(rgb(if active { c.paper } else { c.hover }))
                .flex_shrink_0();
            initial = if let Some(ch) = team.as_ref().and_then(|s| s.chars().next()) {
                initial.child(bold(ch.to_string(), 11., c.second))
            } else {
                initial.child(Glyph::All.draw(12., c.sub))
            };
            let item = entry()
                .when(active, |e| e.bg(rgb(c.hover)))
                .child(initial)
                .child(
                    bold(name, 13., if active { c.ink } else { c.second })
                        .flex_1()
                        .truncate(),
                )
                .when(count > 0, |e| {
                    e.child(label(count.to_string(), 12., c.need).px(px(4.)))
                });
            rail = rail.child(self.control(
                format!("team-{}", team.as_deref().unwrap_or("All")),
                item,
                Team(team),
                cx,
            ));
        }
        rail
    }

    fn heading(&self, group: AttentionGroup, n: usize, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let expanded = self.shown(group);
        let urgent = group == NeedsYou && n > 0;
        let grouped = self.category.is_none() || !self.query.is_empty();
        let fold_gen = self.fold_generations.get(&group).copied().unwrap_or(0);
        let chevron: AnyElement = if fold_gen == 0 || gpui_cn::Theme::holds_still(cx) {
            Glyph::Down
                .draw(14., c.sub)
                .rotate(radians(if expanded {
                    0.
                } else {
                    -std::f32::consts::FRAC_PI_2
                }))
                .into_any_element()
        } else {
            let (from, to) = if expanded {
                (-std::f32::consts::FRAC_PI_2, 0.)
            } else {
                (0., -std::f32::consts::FRAC_PI_2)
            };
            Glyph::Down
                .draw(14., c.sub)
                .with_animation(
                    SharedString::from(format!("chevron-{}-{fold_gen}", group.label())),
                    Animation::new(std::time::Duration::from_millis(120))
                        .with_easing(gpui_kit::base::animation::ease_out_cubic),
                    move |icon, delta| icon.rotate(radians(from + (to - from) * delta)),
                )
                .into_any_element()
        };
        let title = row()
            .h(ACTION_HEIGHT)
            .gap(px(7.))
            .px(px(9.))
            .flex_1()
            .when(self.query.is_empty(), |e| e.child(chevron))
            .child(bold(group.label(), 14.5, c.ink))
            .child(if urgent {
                chip(n.to_string(), c.need, c.gold)
            } else {
                chip(n.to_string(), c.second, c.hover)
            });
        let mut head = row()
            .flex_shrink_0()
            .py(px(3.))
            .pr(px(6.))
            .mb(px(5.))
            .when(grouped, |e| {
                e.mt(px(10.))
                    .bg(rgb(if urgent { c.gold } else { c.chrome }))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(rgb(c.cut))
            });
        head = if self.query.is_empty() {
            head.child(self.control(
                format!("fold-{}", group.label()),
                title,
                Fold(group, expanded),
                cx,
            ))
        } else {
            head.child(title)
        };
        head.when(urgent && expanded && self.query.is_empty(), |e| {
            e.child(self.link("Next ↓", Next, cx))
        })
        .when(
            group == DoneToday && n > 5 && self.query.is_empty() && expanded,
            |e| {
                e.child(self.link(
                    if self.show_done {
                        "Show five"
                    } else {
                        "Show all"
                    },
                    Done,
                    cx,
                ))
            },
        )
    }

    fn card(&self, item: &BoardItem, next: Option<&ListRow<'_>>, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let selected = Some(&item.key) == self.selected.as_ref();
        let divider = !selected
            && matches!(next, Some(ListRow::Pr(other)) if Some(&other.key) != self.selected.as_ref());
        let (_, title) = title_parts(item);
        let primary = &item.row_status.primary;
        let fg = match primary.tone {
            RowClauseTone::Bad => c.bad,
            RowClauseTone::Good => c.good,
            _ => c.second,
        };
        let mut status = if primary.text.is_empty() {
            item.status_sentence.clone()
        } else {
            primary.text.clone()
        };
        if let Some(a) = &item.row_status.activity {
            status.push_str(&format!("  ·  {}", a.dashboard_text()));
        }
        let session = self
            .snapshot
            .pr_details
            .get(&item.key)
            .and_then(|d| d.session.as_ref());
        let ended = self.panes.get(&item.key).is_some_and(|p| p.ended);
        let badge_state = live_badge_state(session, ended);
        let active = badge_state != LiveBadgeState::Idle;
        let display_workflow = if active && !item.eligible_workflows.is_empty() {
            session
                .map(|s| match s.session.role {
                    riposte_core::agent::Role::Author => WorkflowKind::Defend,
                    riposte_core::agent::Role::Reviewer => WorkflowKind::Attack,
                    riposte_core::agent::Role::Lander => WorkflowKind::Fleche,
                })
                .or_else(|| item.eligible_workflows.first().copied())
        } else {
            item.eligible_workflows.first().copied()
        };
        let (icon, workflow, base_color) = match display_workflow {
            Some(WorkflowKind::Defend) => (
                Glyph::Shield,
                if active { "Defending" } else { "Defend" },
                c.accent,
            ),
            Some(WorkflowKind::Attack) => (
                Glyph::Review,
                if active { "Attacking" } else { "Attack" },
                c.second,
            ),
            Some(WorkflowKind::Fleche) => (Glyph::Package, "Flèche", c.good),
            None => (Glyph::Approved, "Merged", c.good),
        };
        let color =
            if badge_state == LiveBadgeState::NeedsYou && !item.eligible_workflows.is_empty() {
                c.need
            } else {
                base_color
            };
        let show_dot = active && !item.eligible_workflows.is_empty();
        let dot_aria = match badge_state {
            LiveBadgeState::Working if show_dot => format!("{workflow} · active"),
            LiveBadgeState::Watching if show_dot => format!("{workflow} · watching"),
            LiveBadgeState::NeedsYou if show_dot => format!("{workflow} · needs you"),
            _ => workflow.to_owned(),
        };
        let author = match item.role {
            riposte_core::agent::Role::Author => "By you".into(),
            riposte_core::agent::Role::Lander => {
                format!("{} · Bot", item.author.trim_end_matches("[bot]"))
            }
            _ => ownership(item).to_owned(),
        };
        let age = if item.overdue {
            format!("Overdue · {}", item.display_age)
        } else {
            item.display_age.clone()
        };
        col()
            .flex_shrink_0()
            .mb(px(3.))
            .gap(px(3.))
            .border_1()
            .px(px(12.))
            .py(px(10.))
            .relative()
            .rounded(px(9.))
            // Paint changes must not move this row's text or any following row.
            .border_color(rgba(0))
            .when(selected, |e| e.bg(rgb(c.tint)).border_color(rgb(c.rim)))
            .when(!selected, |e| e.hover(|e| e.bg(rgb(c.chrome))))
            .when(divider, |e| {
                e.child(div()
                    .id("pr-divider")
                    .test_support()
                    .absolute()
                    .left(px(11.))
                    .right(px(11.))
                    .bottom(px(-3.))
                    .h(px(1.))
                    .bg(rgb(c.cut)))
            })
            .child(
                row()
                    .gap(px(6.))
                    .child(
                        mono(
                            format!("{} #{}", item.key.repo(), item.key.number()),
                            11.5,
                            if selected { c.accent } else { c.sub },
                        )
                        .truncate()
                        .flex_1(),
                    )
                    .child(
                        label(age, 11.5, if item.overdue { c.bad } else { c.sub }).flex_shrink_0(),
                    ),
            )
            .child(bold(title, 15., c.ink).truncate())
            .child(label(status, 13., fg).truncate())
            .child(
                row()
                    .mt(px(5.))
                    .gap(px(6.))
                    .child(
                        row()
                            .id(format!("workflow-badge-{}", item.key.slug()))
                            .aria_label(dot_aria)
                            .test_support()
                            .gap(px(6.))
                            .child(icon.draw(14., color))
                            .child(bold(workflow, 12., color))
                            .when(show_dot, |e| {
                                e.child(live_dot(
                                    SharedString::from(format!("live-dot-{}", item.key.slug())),
                                    color,
                                    badge_state == LiveBadgeState::Working,
                                    badge_state == LiveBadgeState::Watching,
                                    cx,
                                ))
                            }),
                    )
                    .child(space())
                    .child(label(author, 12., c.sub).truncate()),
            )
    }

    fn loading_skeletons(&self) -> impl IntoElement {
        let c = self.colors;
        let rows: [(f32, f32, f32); 4] = [
            (110., 0.88, 0.62),
            (126., 0.76, 0.54),
            (96., 0.92, 0.68),
            (118., 0.80, 0.50),
        ];
        let mut container = col()
            .id("inbox-loading-skeletons")
            .test_support()
            .flex_shrink_0()
            .pt(px(8.))
            .gap(px(8.))
            .child(
                row()
                    .px(px(12.))
                    .py(px(4.))
                    .gap(px(8.))
                    .child(
                        Skeleton::new("sk-group-title")
                            .w(px(96.))
                            .h(px(13.))
                            .rounded(px(4.))
                            .bg(rgb(c.button)),
                    )
                    .child(
                        Skeleton::new("sk-group-count")
                            .w(px(22.))
                            .h(px(13.))
                            .rounded(px(4.))
                            .bg(rgb(c.hover)),
                    ),
            );
        for (idx, (slug_w, title_pct, status_pct)) in rows.into_iter().enumerate() {
            container = container.child(
                col()
                    .flex_shrink_0()
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(rgb(c.paper))
                    .border_1()
                    .border_color(rgb(c.cut))
                    .gap(px(8.))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                Skeleton::new(SharedString::from(format!("sk-slug-{idx}")))
                                    .w(px(slug_w))
                                    .h(px(11.))
                                    .rounded(px(4.))
                                    .bg(rgb(c.hover)),
                            )
                            .child(space())
                            .child(
                                Skeleton::new(SharedString::from(format!("sk-age-{idx}")))
                                    .w(px(26.))
                                    .h(px(11.))
                                    .rounded(px(4.))
                                    .bg(rgb(c.hover)),
                            ),
                    )
                    .child(
                        Skeleton::new(SharedString::from(format!("sk-title-{idx}")))
                            .w(relative(title_pct))
                            .h(px(15.))
                            .rounded(px(4.))
                            .bg(rgb(c.button)),
                    )
                    .child(
                        Skeleton::new(SharedString::from(format!("sk-status-{idx}")))
                            .w(relative(status_pct))
                            .h(px(12.))
                            .rounded(px(4.))
                            .bg(rgb(c.hover)),
                    )
                    .child(
                        row()
                            .pt(px(2.))
                            .gap(px(8.))
                            .child(
                                Skeleton::new(SharedString::from(format!("sk-wf-{idx}")))
                                    .w(px(64.))
                                    .h(px(11.))
                                    .rounded(px(4.))
                                    .bg(rgb(c.hover)),
                            )
                            .child(space())
                            .child(
                                Skeleton::new(SharedString::from(format!("sk-author-{idx}")))
                                    .w(px(52.))
                                    .h(px(11.))
                                    .rounded(px(4.))
                                    .bg(rgb(c.hover)),
                            ),
                    ),
            );
        }
        container
    }

    pub(super) fn board(&self, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let mut list = col()
            .id("board")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.list_scroll)
            .px(px(9.))
            .pb(px(14.));
        if self.is_initial_loading() {
            list = list.child(self.loading_skeletons());
        } else {
            let rows = self.rows();
            if rows.is_empty() {
                let empty_text = if self.query.is_empty() {
                    "No pull requests to show."
                } else {
                    "No matches. Try a different search."
                };
                list = list.child(label(empty_text, 13., c.sub).p(px(12.)));
            }
            let mut rows = rows.into_iter().peekable();
            while let Some(row) = rows.next() {
                list = match row {
                    ListRow::Header(group, n) => list.child(self.heading(group, n, cx)),
                    ListRow::Pr(item) => list.child(self.control(
                        item.key.slug(),
                        self.card(item, rows.peek(), cx),
                        Select(item.key.clone()),
                        cx,
                    )),
                };
            }
        }
        let field = Input::new(&self.search)
            .id("search")
            .prefix(Glyph::Search.draw(16., c.sub))
            .cleanable(false);
        let field = if self.search.read(cx).value().is_empty() {
            field.suffix(mono(self.hint(Binding::Find), 13., c.sub))
        } else {
            field.suffix(
                self.control(
                    "clear-search",
                    row()
                        .size(px(22.))
                        .justify_center()
                        .child(Glyph::Clear.draw(17., c.second)),
                    ClearSearch,
                    cx,
                ),
            )
        };
        col()
            .h_full()
            .w(relative(0.306))
            .min_w(px(270.))
            .max_w(px(475.))
            .flex_shrink_0()
            .bg(rgb(c.side))
            .border_r_1()
            .border_color(rgb(c.cut))
            .child(div().px(px(14.)).pt(px(14.)).pb(px(6.)).child(field))
            .child(list)
    }
}

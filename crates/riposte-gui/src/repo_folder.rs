use super::*;
use riposte_app::{
    agent::{AgentEnvProbe, RepoFolderDiagnostic},
    config::RepoConfig,
    flows::{
        DiscoveredClone, LocalFolderInspection, find_local_clone_for_repo,
        inspect_local_repo_folder,
    },
    settings::upsert_repo_folder,
};
#[cfg(test)]
use std::path::Path;

#[cfg(test)]
pub(crate) type RepoFinderHook =
    Arc<dyn Fn(&str, &[RepoConfig]) -> Option<DiscoveredClone> + Send + Sync>;

#[cfg(test)]
pub(crate) type RepoInspectorHook = Arc<dyn Fn(&Path, &str) -> LocalFolderInspection + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepoFolderState {
    Searching(u64),
    Inspecting,
    Found(DiscoveredClone),
    NotFound,
    Rejected(String),
    UnverifiedOrigin {
        config_folder: String,
        detail: String,
    },
    Linking(String),
    SaveError {
        message: String,
        retry_folder: String,
    },
}

fn repo_key(repo_slug: &str) -> String {
    repo_slug.to_ascii_lowercase()
}

fn missing_repo_slug(diagnostic: &RepoFolderDiagnostic) -> Option<&str> {
    match diagnostic {
        RepoFolderDiagnostic::Mapped { .. } => None,
        RepoFolderDiagnostic::MissingRepoMapping { repo_slug }
        | RepoFolderDiagnostic::MissingFolder { repo_slug, .. } => Some(repo_slug.as_str()),
    }
}

impl Inbox {
    fn has_test_folder_hooks(&self) -> bool {
        #[cfg(test)]
        {
            self.repo_finder_override.is_some() || self.repo_inspector_override.is_some()
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    fn is_repo_missing(&self, key: &str) -> bool {
        self.snapshot.pr_details.values().any(|detail| {
            missing_repo_slug(&detail.repo_diagnostic)
                .is_some_and(|slug| slug.eq_ignore_ascii_case(key))
        })
    }

    pub fn ensure_repo_folder_discovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.idle_item() else {
            return;
        };
        if item.eligible_workflows.is_empty() {
            return;
        }
        let Some(d) = self.current() else {
            return;
        };
        let Some(repo_slug) = missing_repo_slug(&d.repo_diagnostic).map(str::to_owned) else {
            return;
        };
        let key = repo_key(&repo_slug);
        if self.repo_discovery.contains_key(&key) {
            return;
        }
        #[cfg(test)]
        let has_test_finder = self.repo_finder_override.is_some();
        #[cfg(not(test))]
        let has_test_finder = false;
        if self.snapshot.is_demo && !has_test_finder {
            return;
        }
        self.find_repo_folder(repo_slug, window, cx);
    }

    pub fn sync_repo_discovery(&mut self, prev_repos: &[RepoConfig]) {
        let missing_keys: std::collections::BTreeSet<String> = self
            .snapshot
            .pr_details
            .values()
            .filter_map(|detail| missing_repo_slug(&detail.repo_diagnostic).map(repo_key))
            .collect();
        let repos_changed = prev_repos != self.snapshot.config.repo_mappings.as_slice();
        let has_reload_error = self.snapshot.config.reload_error.is_some();

        self.repo_discovery.retain(|key, state| {
            if !missing_keys.contains(key) {
                return false;
            }
            if let RepoFolderState::Linking(target) = state {
                let mapping_updated = self
                    .snapshot
                    .config
                    .repo_mappings
                    .iter()
                    .any(|r| r.name.eq_ignore_ascii_case(key) && r.folder == *target);
                if repos_changed || mapping_updated || has_reload_error {
                    return false;
                }
            }
            !(repos_changed && matches!(state, RepoFolderState::NotFound))
        });
    }

    pub fn find_repo_folder(
        &mut self,
        repo_slug: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = repo_key(&repo_slug);
        #[cfg(test)]
        let test_finder = self.repo_finder_override.clone();
        #[cfg(not(test))]
        let test_finder: Option<()> = None;

        if self.snapshot.is_demo && test_finder.is_none() {
            return;
        }
        if matches!(
            self.repo_discovery.get(&key),
            Some(
                RepoFolderState::Searching(_)
                    | RepoFolderState::Inspecting
                    | RepoFolderState::Linking(_)
            )
        ) {
            return;
        }
        self.repo_scan_generation = self.repo_scan_generation.wrapping_add(1);
        let generation = self.repo_scan_generation;
        self.repo_discovery
            .insert(key.clone(), RepoFolderState::Searching(generation));
        let existing_repos = self.snapshot.config.repo_mappings.clone();
        let slug_for_task = repo_slug.clone();
        let task = self.runtime.spawn(async move {
            #[cfg(test)]
            if let Some(finder) = test_finder {
                return finder(&slug_for_task, &existing_repos);
            }
            let desktop_path = tokio::task::spawn_blocking(|| Arc::new(env::desktop_path()))
                .await
                .unwrap_or_else(|_| Arc::new(std::ffi::OsString::new()));
            let runner = env::DesktopProgramRunner::new(desktop_path.clone());
            let env_probe = env::DesktopAgentEnvProbe::new(desktop_path);
            let home = env_probe.home_dir();
            find_local_clone_for_repo(&slug_for_task, &existing_repos, home.as_deref(), &runner)
                .await
        });
        cx.spawn_in(window, async move |this, cx| {
            let found = task.await.ok().flatten();
            let _ = this.update_in(cx, |this, _, cx| {
                if !this.is_repo_missing(&key) {
                    this.repo_discovery.remove(&key);
                    cx.notify();
                    return;
                }
                if matches!(
                    this.repo_discovery.get(&key),
                    Some(RepoFolderState::Searching(g)) if *g == generation
                ) {
                    let next = found.map_or(RepoFolderState::NotFound, RepoFolderState::Found);
                    this.repo_discovery.insert(key, next);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn choose_repo_folder(
        &mut self,
        repo_slug: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = repo_key(&repo_slug);
        #[cfg(test)]
        let test_inspector = self.repo_inspector_override.clone();
        #[cfg(not(test))]
        let test_inspector: Option<()> = None;

        if self.snapshot.is_demo && test_inspector.is_none() {
            return;
        }
        if self.choosing_repo_folder
            || matches!(
                self.repo_discovery.get(&key),
                Some(RepoFolderState::Inspecting | RepoFolderState::Linking(_))
            )
        {
            return;
        }
        self.choosing_repo_folder = true;
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(format!("Choose local clone for {}", clean(&repo_slug)).into()),
        });
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |this, cx| {
            let picked = prompt.await;
            let selected_folder = match picked {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Ok(None)) | Err(_) => {
                    let _ = this.update_in(cx, |this, _, _| {
                        this.choosing_repo_folder = false;
                    });
                    return;
                }
                Ok(Err(err)) => {
                    let msg = clean(&err.to_string());
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.choosing_repo_folder = false;
                        if this.is_repo_missing(&key) {
                            this.repo_discovery
                                .insert(key, RepoFolderState::Rejected(msg));
                            cx.notify();
                        }
                    });
                    return;
                }
            };
            let Some(folder) = selected_folder else {
                let _ = this.update_in(cx, |this, _, _| {
                    this.choosing_repo_folder = false;
                });
                return;
            };

            let still_missing = this
                .update_in(cx, |this, _, cx| {
                    if !this.is_repo_missing(&key) {
                        this.choosing_repo_folder = false;
                        return false;
                    }
                    this.repo_discovery
                        .insert(key.clone(), RepoFolderState::Inspecting);
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !still_missing {
                return;
            }

            let slug_for_inspect = repo_slug.clone();
            let inspection = runtime
                .spawn(async move {
                    #[cfg(test)]
                    if let Some(inspector) = test_inspector {
                        return inspector(&folder, &slug_for_inspect);
                    }
                    let desktop_path =
                        tokio::task::spawn_blocking(|| Arc::new(env::desktop_path()))
                            .await
                            .unwrap_or_else(|_| Arc::new(std::ffi::OsString::new()));
                    let runner = env::DesktopProgramRunner::new(desktop_path.clone());
                    let env_probe = env::DesktopAgentEnvProbe::new(desktop_path);
                    let home = env_probe.home_dir();
                    inspect_local_repo_folder(
                        &folder,
                        &slug_for_inspect,
                        home.as_deref(),
                        &runner,
                    )
                    .await
                })
                .await
                .ok();

            let _ = this.update_in(cx, |this, w, cx| {
                this.choosing_repo_folder = false;
                if !this.is_repo_missing(&key) {
                    this.repo_discovery.remove(&key);
                    cx.notify();
                    return;
                }
                match inspection {
                    Some(LocalFolderInspection::Matched { config_folder, .. }) => {
                        this.link_repo_folder(repo_slug, config_folder, w, cx);
                    }
                    Some(LocalFolderInspection::WrongOrigin {
                        expected_repo_slug,
                        actual_repo_slug,
                        config_folder,
                    }) => {
                        this.repo_discovery.insert(
                            key,
                            RepoFolderState::Rejected(format!(
                                "{} belongs to {}, not {}.",
                                clean(&config_folder),
                                clean(&actual_repo_slug),
                                clean(&expected_repo_slug),
                            )),
                        );
                    }
                    Some(LocalFolderInspection::MissingGitHubOrigin {
                        expected_repo_slug,
                        config_folder,
                    }) => {
                        this.repo_discovery.insert(
                            key,
                            RepoFolderState::UnverifiedOrigin {
                                detail: format!(
                                    "{} is a Git repo, but its origin remote could not be matched to {}.",
                                    clean(&config_folder),
                                    clean(&expected_repo_slug),
                                ),
                                config_folder,
                            },
                        );
                    }
                    Some(LocalFolderInspection::NotGitRepo { config_folder }) => {
                        this.repo_discovery.insert(
                            key,
                            RepoFolderState::Rejected(format!(
                                "{} is not a Git repository root (.git not found).",
                                clean(&config_folder),
                            )),
                        );
                    }
                    Some(LocalFolderInspection::InvalidPath) => {
                        this.repo_discovery.insert(
                            key,
                            RepoFolderState::Rejected(
                                "Selected folder path is not valid UTF-8.".to_owned(),
                            ),
                        );
                    }
                    Some(LocalFolderInspection::NotDirectory) => {
                        this.repo_discovery.insert(
                            key,
                            RepoFolderState::Rejected("Selected path is not a folder.".to_owned()),
                        );
                    }
                    None => {
                        this.repo_discovery.insert(
                            key,
                            RepoFolderState::Rejected(
                                "Could not inspect the selected folder.".to_owned(),
                            ),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn link_repo_folder(
        &mut self,
        repo_slug: String,
        config_folder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = repo_key(&repo_slug);
        if matches!(
            self.repo_discovery.get(&key),
            Some(RepoFolderState::Linking(_))
        ) {
            return;
        }
        self.repo_discovery
            .insert(key.clone(), RepoFolderState::Linking(config_folder.clone()));
        let backend = self.client.clone();
        let slug_for_save = repo_slug.clone();
        let folder_for_save = config_folder.clone();
        let task = cx.background_spawn(async move {
            let doc = backend.open_settings()?;
            let updated = upsert_repo_folder(doc.text(), &slug_for_save, &folder_for_save)?;
            if updated == doc.text() {
                return Ok::<bool, String>(false);
            }
            backend.save_settings(&doc, &updated)?;
            Ok(true)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, w, cx| {
                match result {
                    Ok(changed) => {
                        this.push_app_notification(
                            "Folder linked",
                            format!("Linked {} to {}.", clean(&repo_slug), clean(&config_folder),),
                            notifications::NotificationTone::Success,
                            None,
                            true,
                            cx,
                        );
                        let fresh = this.client.subscribe().borrow().clone();
                        this.receive(fresh, w, cx);
                        if !changed {
                            // Config already pointed at this path (for example a restored missing
                            // folder): nudge the backend to rebuild diagnostics without sticking.
                            this.repo_discovery.remove(&key);
                            this.dispatch(UserAction::RefreshProviderReadiness, w, cx);
                        }
                    }
                    Err(err) => {
                        this.repo_discovery.insert(
                            key,
                            RepoFolderState::SaveError {
                                message: clean(&err),
                                retry_folder: config_folder,
                            },
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn repo_folder_card(&self, diagnostic: &RepoFolderDiagnostic, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let (repo_slug, heading, missing_path) = match diagnostic {
            RepoFolderDiagnostic::Mapped { .. } => return div(),
            RepoFolderDiagnostic::MissingRepoMapping { repo_slug } => (
                repo_slug.clone(),
                format!("No folder linked for {}", clean(repo_slug)),
                None,
            ),
            RepoFolderDiagnostic::MissingFolder { repo_slug, folder } => (
                repo_slug.clone(),
                format!("Folder missing for {}", clean(repo_slug)),
                Some(format!(
                    "Configured path {} does not exist.",
                    clean(&folder.to_string_lossy())
                )),
            ),
        };
        let key = repo_key(&repo_slug);
        let state = self.repo_discovery.get(&key);

        let mut card = col()
            .gap(px(8.))
            .p(px(12.))
            .bg(rgb(c.side))
            .border_1()
            .border_color(rgb(if matches!(state, Some(RepoFolderState::Found(_))) {
                c.rim
            } else {
                c.cut
            }))
            .rounded(px(8.))
            .child(bold(heading, 13.5, c.bad))
            .when_some(missing_path, |e, path| e.child(label(path, 12.5, c.sub)));

        if self.snapshot.is_demo && !self.has_test_folder_hooks() {
            return match state {
                Some(RepoFolderState::Linking(folder)) => card.child(label(
                    format!("Linking {}…", clean(folder)),
                    13.,
                    c.second,
                )),
                Some(RepoFolderState::SaveError {
                    message,
                    retry_folder,
                }) => card
                    .child(label(format!("Could not update demo settings: {message}"), 13., c.bad))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(self.button(
                                "Retry",
                                Intent::LinkRepoFolder(repo_slug, retry_folder.clone()),
                                cx,
                            ))
                            .child(self.button(
                                "Open Settings",
                                Intent::Show(Dialog::Settings),
                                cx,
                            )),
                    ),
                _ => card
                    .child(label(
                        "Demo mode does not scan folders on disk. Link a demo path in memory or edit Settings.",
                        13.,
                        c.sub,
                    ))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(self.primary(
                                "Link demo folder",
                                Intent::LinkRepoFolder(
                                    repo_slug.clone(),
                                    format!("/demo/{repo_slug}"),
                                ),
                                cx,
                            ))
                            .child(self.button(
                                "Open Settings",
                                Intent::Show(Dialog::Settings),
                                cx,
                            )),
                    ),
            };
        }

        match state {
            Some(RepoFolderState::Searching(_)) => {
                card = card
                    .child(label(
                        "Searching sibling and common dev folders for a local clone…",
                        13.,
                        c.second,
                    ))
                    .child(row().gap(px(8.)).child(self.button(
                        "Choose folder…",
                        Intent::ChooseRepoFolder(repo_slug),
                        cx,
                    )));
            }
            Some(RepoFolderState::Inspecting) => {
                card = card.child(label(
                    "Checking selected folder’s Git remote…",
                    13.,
                    c.second,
                ));
            }
            Some(RepoFolderState::Found(clone)) => {
                card = card
                    .child(
                        row()
                            .gap(px(8.))
                            .flex_wrap()
                            .child(label("Found local clone:", 13., c.second).flex_shrink_0())
                            .child(
                                mono(&clone.config_folder, 12.5, c.good)
                                    .min_w_0()
                                    .truncate()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .bg(rgb(c.paper))
                                    .rounded(px(5.)),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(8.))
                            .child(self.primary(
                                "Link folder",
                                Intent::LinkRepoFolder(
                                    repo_slug.clone(),
                                    clone.config_folder.clone(),
                                ),
                                cx,
                            ))
                            .child(self.button(
                                "Choose another…",
                                Intent::ChooseRepoFolder(repo_slug),
                                cx,
                            )),
                    );
            }
            Some(RepoFolderState::UnverifiedOrigin {
                config_folder,
                detail,
            }) => {
                card = card.child(label(detail, 13., c.need)).child(
                    row()
                        .gap(px(8.))
                        .child(self.primary(
                            "Link anyway",
                            Intent::LinkRepoFolder(repo_slug.clone(), config_folder.clone()),
                            cx,
                        ))
                        .child(self.button(
                            "Choose another…",
                            Intent::ChooseRepoFolder(repo_slug),
                            cx,
                        )),
                );
            }
            Some(RepoFolderState::Linking(folder)) => {
                card = card.child(label(format!("Linking {}…", clean(folder)), 13., c.second));
            }
            Some(RepoFolderState::Rejected(reason)) => {
                card = card.child(label(reason, 13., c.bad)).child(
                    row()
                        .gap(px(8.))
                        .child(self.button(
                            "Choose folder…",
                            Intent::ChooseRepoFolder(repo_slug.clone()),
                            cx,
                        ))
                        .child(self.button("Find folder", Intent::FindRepoFolder(repo_slug), cx)),
                );
            }
            Some(RepoFolderState::SaveError {
                message,
                retry_folder,
            }) => {
                card = card
                    .child(label(
                        format!("Could not save config.toml: {message}"),
                        13.,
                        c.bad,
                    ))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(self.button(
                                "Retry",
                                Intent::LinkRepoFolder(repo_slug.clone(), retry_folder.clone()),
                                cx,
                            ))
                            .child(self.button(
                                "Choose folder…",
                                Intent::ChooseRepoFolder(repo_slug),
                                cx,
                            ))
                            .child(self.button(
                                "Open Settings",
                                Intent::Show(Dialog::Settings),
                                cx,
                            )),
                    );
            }
            Some(RepoFolderState::NotFound) => {
                card = card
                    .child(label(
                        "No local clone found in common dev folders.",
                        13.,
                        c.sub,
                    ))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(self.button(
                                "Choose folder…",
                                Intent::ChooseRepoFolder(repo_slug.clone()),
                                cx,
                            ))
                            .child(self.button(
                                "Search again",
                                Intent::FindRepoFolder(repo_slug),
                                cx,
                            )),
                    );
            }
            None => {
                card = card
                    .child(label(
                        "Link a local Git clone to start an agent on this pull request.",
                        13.,
                        c.sub,
                    ))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(self.button(
                                "Find folder",
                                Intent::FindRepoFolder(repo_slug.clone()),
                                cx,
                            ))
                            .child(self.button(
                                "Choose folder…",
                                Intent::ChooseRepoFolder(repo_slug),
                                cx,
                            )),
                    );
            }
        }
        card
    }
}

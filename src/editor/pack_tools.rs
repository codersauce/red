//! Keep staged packages and tool choices local to the session. Only the current
//! dialog can confirm an operation, and closing a progress picker cancels it.

use super::*;
use crate::{
    action::ToolChoice,
    language_tools::{self, Change, Tool},
    plugin::package::{InstalledPlugin, PackageReview, PluginId, PluginPackageManager},
    ui::ConfirmationChoice,
};

mod profiles;
mod setup;

const PROGRESS: i32 = 9_105;

#[derive(Default, Clone, Copy)]
enum Scope {
    #[default]
    Active,
    Global,
    Project,
}

#[derive(Default)]
struct ToolMenu {
    items: Vec<PickerItem>,
    choices: Vec<ToolChoice>,
}

impl ToolMenu {
    fn add(&mut self, label: &str, annotation: &str, choice: ToolChoice) {
        self.items.push(plugin_manager_action_item(
            self.choices.len().to_string(),
            label,
            annotation,
            "Tool",
        ));
        self.choices.push(choice);
    }
}

enum Page {
    Review(Box<PackageReview>),
    Tools(Vec<Tool>, bool),
    Candidates(Vec<language_tools::Candidate>),
    Updates(Box<Tool>),
    Changed { return_to_file: bool },
}

#[derive(Default)]
pub(super) struct Dialogs {
    pending: Option<tokio::task::JoinHandle<anyhow::Result<Page>>>,
    daily: Option<(std::time::Instant, tokio::task::JoinHandle<()>)>,
    generation: u64,
    group: String,
    lsp: bool,
    file: Option<String>,
    review: Option<PackageReview>,
    tools: Vec<Tool>,
    selected: usize,
    change: Option<Change>,
    scope: Scope,
    profile: usize,
    optional: Vec<String>,
    candidates: Vec<language_tools::Candidate>,
    return_to_file: bool,
}

impl Drop for Dialogs {
    fn drop(&mut self) {
        if let Some((_, task)) = &self.daily {
            task.abort();
        }
        if let Some(task) = &self.pending {
            task.abort();
        }
    }
}

pub(super) fn installation_finished(
    result: anyhow::Result<InstalledPlugin>,
    trust: bool,
    update: bool,
) -> Action {
    match result {
        Ok(plugin) => {
            let verb = if update { "Updated" } else { "Installed" };
            let mut message = format!("{verb} {} {}.", plugin.name, plugin.version);
            if plugin.has_native_grammars && !trust {
                message.push_str(" No new native grammar approvals.");
            }
            Action::PluginManagerFinished {
                package: Some(plugin.id.to_string()),
                message,
                reload_languages: plugin.has_languages
                    && plugin.enabled
                    && (!plugin.has_native_grammars || trust),
                restart_plugins: plugin.restart_required(),
            }
        }
        Err(error) => Action::PluginManagerFinished {
            package: None,
            message: format!("Package operation failed: {error:#}"),
            reload_languages: false,
            restart_plugins: false,
        },
    }
}

fn tool_status(tool: &Tool) -> String {
    let mut state = if tool.status == "outside_path" {
        "Found outside PATH".to_string()
    } else {
        tool.status.replace('_', " ")
    };
    if tool.warnings {
        state.push_str(" · See Details for skipped tools");
    }
    if let Some(profile) = &tool.active_profile {
        state.push_str(&format!(" · {profile}"));
    }
    if let Some(v) = &tool.installed {
        state.push_str(&format!(" · {v}"));
    }
    if tool.installed != tool.recommended {
        if let Some(v) = &tool.recommended {
            state.push_str(&format!(" · pack {v}"));
        }
    }
    state
}

impl Editor {
    fn pack_work(&mut self, title: &str, task: tokio::task::JoinHandle<anyhow::Result<Page>>) {
        let state = &mut self.pack_tools;
        if let Some(old) = state.pending.replace(task) {
            old.abort();
        }
        state.generation += 1;
        state.review = None;
        state.change = None;
        self.current_dialog = Some(Box::new(
            Picker::builder()
                .title(title)
                .id(PROGRESS)
                .structured_items(vec![])
                .busy(true)
                .status("Esc to cancel")
                .content_sized(62, 5)
                .build(self),
        ));
    }

    pub(super) async fn poll_pack_work(&mut self) -> bool {
        self.check_tools_if_due();
        let Some(task) = &self.pack_tools.pending else {
            return false;
        };
        let visible = self.current_dialog.as_ref().and_then(|d| d.picker_id()) == Some(PROGRESS);
        if !visible {
            task.abort();
        }
        if !task.is_finished() {
            return false;
        }
        // The editor polls this every tick. Keep the language reload off its stack.
        Box::pin(self.finish_pack_work(visible)).await
    }

    async fn finish_pack_work(&mut self, visible: bool) -> bool {
        let Some(task) = self.pack_tools.pending.take() else {
            return false;
        };
        let result = task.await;
        if visible {
            self.current_dialog = None;
        }
        match result {
            // Cancellation can race the final atomic switch. Keep the live routes in
            // sync if the switch was already published, without reopening a dialog.
            Ok(Ok(Page::Changed { return_to_file })) => {
                if let Err(error) = self.reload_languages().await {
                    self.report_issue(
                        "languages".into(),
                        format!(
                            "Tool changed but reload failed: {error:#}. Retry :languages reload."
                        ),
                    );
                } else {
                    let message = if return_to_file {
                        format!(
                            "Selected {}.",
                            self.pack_tools.tools[self.pack_tools.selected].command
                        )
                    } else {
                        "Tool changed. Language definitions reloaded.".into()
                    };
                    self.set_legacy_message(Some(message));
                    if return_to_file {
                        self.dismiss_server_setup();
                    } else if visible {
                        self.inspect_scope(
                            &self.pack_tools.group.clone(),
                            self.pack_tools.lsp,
                            self.pack_tools.scope,
                        );
                    }
                }
            }
            _ if !visible => return false,
            Ok(Ok(Page::Review(review))) => self.show_package_review(*review),
            Ok(Ok(Page::Tools(tools, setup))) => {
                if self.pack_tools.file != self.current_buffer().file {
                    return true;
                }
                self.pack_tools.tools = tools;
                self.open_tool_results(setup);
            }
            Ok(Ok(Page::Candidates(items))) => {
                if self.pack_tools.file == self.current_buffer().file {
                    self.pack_tools.candidates = items;
                    self.show_setup();
                }
            }
            Ok(Ok(Page::Updates(tool))) => {
                self.pack_tools.tools[self.pack_tools.selected] = *tool;
                self.tool_choice(self.pack_tools.generation, &ToolChoice::Details);
            }
            Ok(Err(error)) => self.set_routine_error(Some(format!("Language pack: {error:#}"))),
            Err(error) => self.set_routine_error(Some(format!("Language pack: {error}"))),
        }
        true
    }

    pub(super) fn review_package(&mut self, source: &str, update: bool) {
        if source.is_empty() {
            self.set_routine_error(Some("Package source is empty".into()));
            return;
        }
        let source = source.to_owned();
        let task = tokio::spawn(async move {
            let manager = PluginPackageManager::new(Config::config_dir());
            let review = if update {
                manager.review_update(&PluginId::parse(&source)?).await?
            } else if Path::new(&source).exists() {
                manager.review_path(Path::new(&source)).await?
            } else {
                let (repository, version) = source
                    .rsplit_once('@')
                    .map_or((source.as_str(), None), |(repository, version)| {
                        (repository, Some(version))
                    });
                manager.review_github(repository, version).await?
            };
            Ok(Page::Review(Box::new(review)))
        });
        self.pack_work("Preparing package…", task);
    }

    fn show_package_review(&mut self, review: PackageReview) {
        let generation = self.pack_tools.generation;
        let verb = if review.is_update() {
            "Update"
        } else {
            "Install"
        };
        let mut choices = vec![ConfirmationChoice::new(
            verb,
            None,
            Action::PackageDecision(generation, Some(true)),
        )];
        let mut detail = review.source().escape_debug().to_string();
        if review.grammar_count != 0 {
            detail.push_str(&format!(
                "\n\n{verb} · {}\nSkip approval · Leave new grammars inactive.",
                review.approval_notice()
            ));
            choices.push(ConfirmationChoice::new(
                "Skip approval",
                None,
                Action::PackageDecision(generation, Some(false)),
            ));
        }
        let cancel = choices.len();
        let default = usize::from(review.grammar_count > 0 && review.preserve_unapproved);
        choices.push(ConfirmationChoice::new(
            "Cancel",
            None,
            Action::PackageDecision(generation, None),
        ));
        self.current_dialog = Some(Box::new(Confirmation::new_choices(
            self,
            format!("{verb} {}", review.title()),
            detail,
            choices,
            default,
            cancel,
        )));
        self.pack_tools.review = Some(review);
    }

    pub(super) fn apply_package_review(
        &mut self,
        generation: u64,
        trust: Option<bool>,
        runtime: &Runtime,
    ) {
        if self.pack_tools.generation != generation {
            return;
        }
        let (Some(review), Some(trust)) = (self.pack_tools.review.take(), trust) else {
            return;
        };
        let runtime = runtime.clone();
        tokio::task::spawn_blocking(move || {
            let manager = PluginPackageManager::new(Config::config_dir());
            let update = review.is_update();
            let result = manager.activate_review(review, trust);
            runtime.send_request(PluginRequest::Action(installation_finished(
                result, trust, update,
            )));
        });
    }

    fn pack_tool_config(&self) -> (PathBuf, Config) {
        let dir = self
            .config_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(Config::config_dir);
        let config = Config {
            lsp: self.config.lsp.clone(),
            languages: self.config.languages.clone(),
            disabled_plugins: self.config.disabled_plugins.clone(),
            formatting: self.config.formatting.clone(),
            package_language_ids: self.config.package_language_ids.clone(),
            package_tools: self.config.package_tools.clone(),
            ..Config::default()
        };
        (dir, config)
    }

    // Keep network and filesystem work off the editor loop. The supplier
    // cache outlives this editor session and is shared by related packs.
    fn check_tools_if_due(&mut self) {
        const DAY: u64 = 24 * 60 * 60;
        if !self.config.updates.language_tools {
            if let Some((_, task)) = self.pack_tools.daily.take() {
                task.abort();
            }
            return;
        }
        if self
            .pack_tools
            .daily
            .as_ref()
            .is_some_and(|(started, task)| started.elapsed().as_secs() < DAY || !task.is_finished())
        {
            return;
        }
        let (dir, config) = self.pack_tool_config();
        let task = tokio::spawn(async move {
            let Ok(Ok(tools)) =
                tokio::task::spawn_blocking(move || language_tools::inspect(&dir, &config, None))
                    .await
            else {
                return;
            };
            let now = chrono::Utc::now().timestamp().max(0) as u64;
            let mut checked = std::collections::HashSet::new();
            for mut tool in tools {
                if !tool.has_upstream
                    || matches!(tool.status.as_str(), "disabled" | "overridden")
                    || tool
                        .upstream_checked_at
                        .is_some_and(|t| now.saturating_sub(t) < DAY)
                    || !checked.insert(tool.check_source().map(|key| key.to_string()))
                {
                    continue;
                }
                if let Err(error) = language_tools::check_updates(&mut tool).await {
                    log!("Tool version check for {} failed: {error}", tool.command);
                }
            }
        });
        self.pack_tools.daily = Some((std::time::Instant::now(), task));
    }

    pub(super) fn inspect_pack_tools(&mut self, group: &str, lsp: bool) {
        self.inspect_scope(group, lsp, Scope::Active);
    }

    fn inspect_scope(&mut self, group: &str, lsp: bool, scope: Scope) {
        self.inspect_tools(group, lsp, scope, false);
    }

    fn inspect_tools(&mut self, group: &str, lsp: bool, scope: Scope, setup: bool) {
        self.pack_tools.candidates.clear();
        self.pack_tools.return_to_file = false;
        let group = group.to_string();
        self.pack_tools.scope = scope;
        self.pack_tools.group = group.clone();
        self.pack_tools.lsp = lsp;
        self.pack_tools.file = self.current_buffer().file.clone();
        let file = self.pack_tools.file.clone();
        let (dir, config) = self.pack_tool_config();
        let task = tokio::task::spawn_blocking(move || {
            let file = file.as_deref().map(Path::new);
            let file = if matches!(scope, Scope::Global) {
                None
            } else {
                file
            };
            let mut tools = language_tools::reports(
                &dir,
                &config,
                file,
                matches!(scope, Scope::Project),
                &group,
            )?;
            if lsp {
                tools.retain(|t| t.role == "lsp" && (group.is_empty() || t.language == group));
            }
            Ok(Page::Tools(tools, setup))
        });
        self.pack_work("Checking language tools…", task);
    }

    fn tool_list(&mut self) {
        let state = &self.pack_tools;
        let generation = state.generation;
        let mut items: Vec<_> = state
            .tools
            .iter()
            .enumerate()
            .map(|(i, t)| {
                plugin_manager_action_item(
                    i.to_string(),
                    format!("{} · {} · {}", t.language, t.role, t.command),
                    tool_status(t),
                    &t.role,
                )
            })
            .collect();
        let status = if items.is_empty() {
            "No optional tools"
        } else {
            "Enter for versions and actions"
        };
        items.push(plugin_manager_action_item(
            "back".into(),
            "Back to language packs",
            "",
            "Back",
        ));
        self.current_dialog = Some(Box::new(
            Picker::builder()
                .title("Language tools")
                .status(status)
                .structured_items(items)
                .content_sized(90, 14)
                .select_action(move |key| match key.parse::<usize>() {
                    Ok(i) => Action::LanguageTool(generation, ToolChoice::Select(i)),
                    Err(_) => Action::ListPlugins,
                })
                .build(self),
        ));
    }

    fn tool_menu(&mut self, index: usize) {
        let state = &mut self.pack_tools;
        let Some(tool) = state.tools.get(index) else {
            return;
        };
        state.selected = index;
        state.change = None;
        state.generation += 1;
        let generation = state.generation;
        let mut menu = ToolMenu::default();
        menu.add(
            "Details",
            "Paths, versions and setup instructions",
            ToolChoice::Details,
        );
        if !tool.profiles.is_empty() {
            menu.add(
                "Profiles and prerequisites",
                tool.active_profile.as_deref().unwrap_or("Custom"),
                ToolChoice::Profiles,
            );
        }
        if tool.can_locate {
            for path in &tool.candidates {
                menu.add(
                    "Use this installation",
                    &path.display().to_string(),
                    ToolChoice::Path(path.display().to_string()),
                );
            }
            menu.add("Locate executable", "Choose a file", ToolChoice::Locate);
        }
        let already_found = state
            .candidates
            .iter()
            .any(|c| c.version.is_some() && c.version == tool.recommended);
        if !already_found && tool.profiles.is_empty() && tool.offer(false).is_some() {
            menu.add(
                if tool.path.is_some() {
                    "Use recommended version"
                } else {
                    "Install recommended version"
                },
                tool.recommended.as_deref().unwrap_or(""),
                ToolChoice::Install(false),
            );
        }
        if tool.profiles.is_empty()
            && tool.compatible != tool.recommended
            && tool.offer(true).is_some()
        {
            menu.add(
                "Use latest compatible version",
                tool.compatible.as_deref().unwrap_or(""),
                ToolChoice::Install(true),
            );
        }
        if tool.has_upstream {
            menu.add("Check for updates", "Query the supplier", ToolChoice::Check);
        }
        if tool.can_rollback {
            menu.add(
                "Roll back",
                "Restore the previous selection",
                ToolChoice::Rollback,
            );
        }
        if tool.can_forget {
            menu.add(
                "Forget selection",
                "Keep the executable",
                ToolChoice::Forget,
            );
        }
        if state.file.is_some() {
            if tool.project.is_some() {
                menu.add(
                    "Configure global defaults",
                    "Preserve project settings",
                    ToolChoice::ProjectScope(false),
                );
            } else {
                menu.add(
                    "Configure this project",
                    "Use the current document to select the project",
                    ToolChoice::ProjectScope(true),
                );
            }
        }
        menu.add("Back", "Language tools", ToolChoice::Back);
        let title = format!("{} · {}", tool.language, tool.command);
        let status = format!(
            "{} · {}",
            if tool.project.is_some() {
                "Project"
            } else {
                "Global"
            },
            tool_status(tool)
        );
        self.show_tool_choices(&title, status, menu, generation);
    }

    fn show_tool_choices(&mut self, title: &str, status: String, menu: ToolMenu, generation: u64) {
        let ToolMenu { items, choices } = menu;
        self.current_dialog = Some(Box::new(
            Picker::builder()
                .title(title)
                .status(status)
                .structured_items(items)
                .content_sized(90, 14)
                .select_action(move |key| {
                    let choice = key
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| choices.get(i))
                        .cloned()
                        .unwrap_or(ToolChoice::Back);
                    Action::LanguageTool(generation, choice)
                })
                .build(self),
        ));
    }

    pub(super) fn tool_choice(&mut self, generation: u64, choice: &ToolChoice) {
        if generation != self.pack_tools.generation
            || self.pack_tools.file != self.current_buffer().file
        {
            self.set_routine_error(Some("The selection changed. Reopen Language tools.".into()));
            return;
        }
        if let ToolChoice::Select(index) = choice {
            self.open_tool(*index);
            return;
        }
        let index = self.pack_tools.selected;
        let Some(tool) = self.pack_tools.tools.get(index) else {
            return;
        };
        let back = Action::LanguageTool(generation, ToolChoice::Advanced);
        let change = match choice {
            ToolChoice::Select(_) => unreachable!(),
            ToolChoice::Advanced => {
                self.pack_tools.return_to_file = false;
                self.tool_menu(index);
                return;
            }
            ToolChoice::DismissSetup
            | ToolChoice::ChooseCandidate
            | ToolChoice::UseCandidate(_)
            | ToolChoice::ReviewMissing => {
                self.setup_choice(choice);
                return;
            }
            ToolChoice::ProjectScope(project) => {
                let lang = tool.language.clone();
                self.inspect_scope(
                    &lang,
                    self.pack_tools.lsp,
                    if *project {
                        Scope::Project
                    } else {
                        Scope::Global
                    },
                );
                return;
            }
            ToolChoice::Profiles
            | ToolChoice::Profile(_)
            | ToolChoice::ProfileMenu
            | ToolChoice::Optional(_)
            | ToolChoice::ReviewProfile { .. } => {
                self.profile_choice(choice);
                return;
            }
            ToolChoice::Back => {
                self.tool_list();
                return;
            }
            ToolChoice::Details => {
                let mut summary = tool.summary();
                if let Some(instructions) = &tool.instructions {
                    summary.push_str("\n\n");
                    summary.push_str(instructions);
                }
                self.current_dialog = Some(Box::new(Confirmation::new_actions(
                    self,
                    "Language tool",
                    summary,
                    "Close",
                    "Back",
                    Action::CloseDialog,
                    back,
                )));
                return;
            }
            ToolChoice::Check => {
                let mut tool = Box::new(tool.clone());
                let task = tokio::spawn(async move {
                    language_tools::check_updates(&mut tool).await?;
                    Ok(Page::Updates(tool))
                });
                self.pack_work("Checking supplier versions…", task);
                return;
            }
            ToolChoice::Locate => {
                self.current_dialog = Some(Box::new(InputPrompt::new(
                    self,
                    "Executable path",
                    "",
                    move |path| Action::LanguageTool(generation, ToolChoice::Path(path)),
                )));
                return;
            }
            ToolChoice::Path(path) => Change::Locate(PathBuf::from(path)),
            ToolChoice::Install(latest) => Change::Install { latest: *latest },
            ToolChoice::Rollback => Change::Rollback,
            ToolChoice::Forget => Change::Forget,
            ToolChoice::Apply => {
                let Some(change) = self.pack_tools.change.take() else {
                    return;
                };
                let tool = tool.clone();
                let return_to_file = self.pack_tools.return_to_file;
                let task = tokio::spawn(async move {
                    language_tools::change(&tool, change).await?;
                    Ok(Page::Changed { return_to_file })
                });
                self.pack_work("Changing language tool…", task);
                return;
            }
        };
        let Some(summary) = tool.change_summary(&change) else {
            self.set_routine_error(Some("Tool action unavailable".into()));
            return;
        };
        self.confirm_tool_change("Change language tool", change, summary, back);
    }

    fn confirm_tool_change(&mut self, title: &str, change: Change, summary: String, back: Action) {
        self.pack_tools.change = Some(change);
        let generation = self.pack_tools.generation;
        self.current_dialog = Some(Box::new(Confirmation::new_actions(
            self,
            title,
            summary,
            "Apply",
            "Back",
            Action::LanguageTool(generation, ToolChoice::Apply),
            back,
        )));
    }
}

//! One next step for a missing language server. Management remains available
//! explicitly, including for servers that already work.
use super::*;

fn needs_setup(tool: &Tool) -> bool {
    tool.role == "lsp"
        && (tool.can_locate
            || tool
                .profiles
                .iter()
                .any(|p| p.selectable && Some(&p.name) == tool.active_profile.as_ref()))
        && matches!(
            tool.status.as_str(),
            "missing" | "outside_path" | "component_missing" | "toolchain_missing"
        )
}

fn repair(tool: &Tool) -> Option<Change> {
    if let Some(active) = &tool.active_profile {
        let p = tool
            .profiles
            .iter()
            .find(|p| p.selectable && &p.name == active)?;
        let change = Change::Profile {
            name: active.clone(),
            optional: p.enabled.clone(),
            update: false,
            latest: false,
        };
        return tool.profile_review(&change).ok().map(|_| change);
    }
    tool.offer(false).map(|_| Change::Install { latest: false })
}

struct Prompt {
    message: String,
    button: &'static str,
    choice: ToolChoice,
}

impl Prompt {
    fn new(tool: &Tool, candidates: &[language_tools::Candidate]) -> Self {
        let command = tool.command.escape_debug();
        match candidates {
            [candidate] if tool.can_enable_directly(&candidate.path) => {
                let found = match &candidate.version {
                    Some(v) if Some(v) == tool.recommended.as_ref() => {
                        format!("Red found {command} {v}, the version this pack recommends.")
                    }
                    Some(v) => format!("Red found {command} {v}.\n{}", candidate.path.display()),
                    None => format!(
                        "Red found {command}. Version unconfirmed.\n{}",
                        candidate.path.display()
                    ),
                };
                Self {
                    button: "Use this server",
                    choice: ToolChoice::UseCandidate(0),
                    message: format!("{found}\nNothing to download."),
                }
            }
            [_] => Self {
                button: "Review tools",
                choice: ToolChoice::UseCandidate(0),
                message: format!("Red found {command}. Review this profile’s prerequisites."),
            },
            [] if repair(tool).is_some() => Self {
                button: "Install missing tools",
                choice: ToolChoice::ReviewMissing,
                message: format!("{command} needs setup.\nReview what Red will install."),
            },
            [] => {
                let reason = tool
                    .instructions
                    .as_deref()
                    .unwrap_or("Choose an installed executable or review setup options.");
                let (button, choice) = if tool.can_locate {
                    ("Locate server", ToolChoice::Locate)
                } else {
                    ("Review setup", ToolChoice::Advanced)
                };
                Self {
                    button,
                    choice,
                    message: format!("Red could not start {command}.\n{reason}"),
                }
            }
            _ => Self {
                button: "Choose a server",
                choice: ToolChoice::ChooseCandidate,
                message: format!("Red found {} installations of {command}.", candidates.len()),
            },
        }
    }
}

impl Editor {
    pub(in crate::editor) fn setup_language_server(&mut self, id: &str) {
        self.inspect_tools(id, true, Scope::Active, true);
    }

    pub(in crate::editor) fn offer_package_setup(&mut self, id: &str) {
        self.inspect_tools(id, false, Scope::Active, true);
    }

    pub(super) fn open_tool_results(&mut self, setup: bool) {
        if !setup {
            self.tool_list();
            return;
        }
        let matches: Vec<_> = self
            .pack_tools
            .tools
            .iter()
            .enumerate()
            .filter(|(_, tool)| needs_setup(tool))
            .map(|(i, _)| i)
            .collect();
        match matches.as_slice() {
            [index] => self.open_tool(*index),
            [] if self.pack_tools.lsp => self.set_legacy_message(Some(
                "No server needs setup. Open :LspStatus to manage servers.".into(),
            )),
            [] => {} // An installation with no missing server is complete.
            _ => self.tool_list(),
        }
    }

    pub(super) fn open_tool(&mut self, index: usize) {
        let Some(tool) = self.pack_tools.tools.get(index) else {
            return;
        };
        self.pack_tools.selected = index;
        self.pack_tools.candidates.clear();
        self.pack_tools.return_to_file = needs_setup(tool);
        if !self.pack_tools.return_to_file {
            self.tool_menu(index);
        } else if tool.candidates.is_empty() {
            self.show_setup();
        } else {
            let tool = tool.clone();
            let task =
                tokio::task::spawn_blocking(move || Ok(Page::Candidates(tool.setup_candidates())));
            self.pack_work("Checking installed servers…", task);
        }
    }

    pub(super) fn show_setup(&mut self) {
        let state = &mut self.pack_tools;
        let Some(tool) = state.tools.get(state.selected) else {
            return;
        };
        state.generation += 1;
        state.change = None;
        let prompt = Prompt::new(tool, &state.candidates);
        let mut name = tool.language.clone();
        if let Some(first) = name.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        let title = format!("Enable {name} language support?");
        let action = |c| Action::LanguageTool(state.generation, c);
        let choices = vec![
            ConfirmationChoice::new(
                format!("Enter {}", prompt.button),
                None,
                action(prompt.choice),
            ),
            ConfirmationChoice::new("Esc Not now", None, action(ToolChoice::DismissSetup)),
            ConfirmationChoice::new("Tab More options", None, action(ToolChoice::Advanced)),
        ];
        let message = format!(" {}\n ", prompt.message.replace('\n', "\n "));
        self.current_dialog = Some(Box::new(
            Confirmation::new_choices(self, title, message, choices, 0, 1).with_tab_choice(2),
        ));
    }

    pub(super) fn setup_choice(&mut self, choice: &ToolChoice) {
        let state = &mut self.pack_tools;
        let Some(tool) = state.tools.get(state.selected) else {
            return;
        };
        state.generation += 1;
        let generation = state.generation;
        match choice {
            ToolChoice::DismissSetup => {
                state.candidates.clear();
                self.dismiss_server_setup();
            }
            ToolChoice::ChooseCandidate => {
                let mut menu = ToolMenu::default();
                for (i, candidate) in state.candidates.iter().enumerate() {
                    menu.add(
                        &candidate.path.display().to_string(),
                        candidate
                            .version
                            .as_deref()
                            .unwrap_or("Version unconfirmed"),
                        ToolChoice::UseCandidate(i),
                    );
                }
                self.show_tool_choices(
                    "Choose a server",
                    "Enter to use this server".into(),
                    menu,
                    generation,
                );
            }
            ToolChoice::UseCandidate(i) => {
                let Some(candidate) = state.candidates.get(*i).cloned() else {
                    return;
                };
                if !tool.can_enable_directly(&candidate.path) {
                    // A profile may also install prerequisites. Never approve
                    // those implicitly when the user picks an executable.
                    self.tool_choice(
                        generation,
                        &ToolChoice::Path(candidate.path.display().to_string()),
                    );
                    return;
                }
                let tool = tool.clone();
                let task = tokio::spawn(async move {
                    tool.use_candidate(&candidate).await?;
                    Ok(Page::Changed {
                        return_to_file: true,
                    })
                });
                self.pack_work("Enabling language server…", task);
            }
            ToolChoice::ReviewMissing => {
                if let Some(change) = repair(tool) {
                    if let Some(summary) = tool.change_summary(&change) {
                        let back = Action::LanguageTool(generation, ToolChoice::DismissSetup);
                        self.confirm_tool_change("Install missing tools", change, summary, back);
                    }
                }
            }
            _ => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_setup_does_not_interrupt_working_servers_or_explicit_choices() {
        let mut tool = Tool::default();
        tool.role = "lsp".into();
        tool.can_locate = true;
        for status in [
            "disabled",
            "overridden",
            "upgrade_available",
            "unverified",
            "up_to_date",
            "found",
        ] {
            tool.status = status.into();
            assert!(!needs_setup(&tool));
        }
        tool.status = "missing".into();
        assert!(needs_setup(&tool));
        assert_eq!(Prompt::new(&tool, &[]).choice, ToolChoice::Locate);
        tool.can_locate = false;
        assert!(!needs_setup(&tool));
    }

    #[test]
    fn one_candidate_gets_one_action_and_multiple_require_a_choice() {
        let tmp = tempfile::tempdir().unwrap();
        let mut tool = Tool::default();
        tool.command = "demo".into();
        tool.recommended = Some("1.0.0".into());
        for name in ["first", "second"] {
            let file = tmp.path().join(name);
            std::fs::write(&file, b"unused").unwrap();
            tool.candidates.push(file);
        }
        let mut candidates = tool.setup_candidates();
        assert_eq!(
            Prompt::new(&tool, &candidates).choice,
            ToolChoice::ChooseCandidate
        );
        candidates.truncate(1);
        let unverified = Prompt::new(&tool, &candidates);
        assert!(unverified.message.contains("unconfirmed"));
        assert!(!unverified.message.contains("recommends"));
        candidates[0].version = tool.recommended.clone();
        let prompt = Prompt::new(&tool, &candidates);
        assert_eq!(prompt.choice, ToolChoice::UseCandidate(0));
        assert!(prompt.message.contains("recommends"));
    }
}

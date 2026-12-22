//! A profile selection is a draft until the user reviews the complete group.

use super::*;

impl Editor {
    pub(super) fn profile_choice(&mut self, choice: &ToolChoice) {
        let state = &mut self.pack_tools;
        let Some(tool) = state.tools.get(state.selected) else {
            return;
        };
        // Returning from a review or toggling an extra invalidates older offers.
        state.generation += 1;
        state.change = None;
        let generation = state.generation;
        let mut menu = ToolMenu::default();
        if matches!(choice, ToolChoice::Profiles) {
            for (i, profile) in tool.profiles.iter().enumerate() {
                let active = tool.active_profile.as_ref() == Some(&profile.name);
                let label = if profile.name == "off" {
                    "Disable language server"
                } else {
                    &profile.name
                };
                menu.add(
                    label,
                    &format!(
                        "{}{}",
                        if active { "Active · " } else { "" },
                        profile.primary
                    ),
                    ToolChoice::Profile(i),
                );
            }
            menu.add("Back", "Language tool", ToolChoice::Select(state.selected));
            let title = format!("{} · Profiles", tool.language);
            self.show_tool_choices(
                &title,
                "Choose a profile to review".into(),
                menu,
                generation,
            );
            return;
        }
        if let ToolChoice::Profile(i) = choice {
            let Some(profile) = tool.profiles.get(*i) else {
                return;
            };
            state.profile = *i;
            state.optional = profile.enabled.clone();
        }
        let Some(profile) = tool.profiles.get(state.profile) else {
            return;
        };
        let title = format!("{} · {}", tool.language, profile.name);
        if !profile.selectable {
            let detail = format!(
                "{}\n\nReview your explicit language-server settings before switching.",
                profile.summary()
            );
            self.current_dialog = Some(Box::new(Confirmation::new_actions(
                self,
                &title,
                detail,
                "Close",
                "Back",
                Action::CloseDialog,
                Action::LanguageTool(generation, ToolChoice::Profiles),
            )));
            return;
        }
        if let ToolChoice::Optional(i) = choice {
            let Some(extra) = profile.optional.get(*i) else {
                return;
            };
            if state.optional.contains(extra) {
                state.optional.retain(|id| id != extra);
            } else {
                state.optional.push(extra.clone());
            }
        }
        if let ToolChoice::ReviewProfile { update, latest } = choice {
            let change = Change::Profile {
                name: profile.name.clone(),
                optional: state.optional.clone(),
                update: *update,
                latest: *latest,
            };
            let back = Action::LanguageTool(generation, ToolChoice::ProfileMenu);
            match tool.profile_review(&change) {
                Ok(summary) => {
                    self.confirm_tool_change("Review language profile", change, summary, back)
                }
                Err(error) => {
                    let detail = format!("{}\n\n{error:#}", profile.summary());
                    self.current_dialog = Some(Box::new(Confirmation::new_actions(
                        self,
                        "Profile unavailable",
                        detail,
                        "Close",
                        "Back",
                        Action::CloseDialog,
                        back,
                    )));
                }
            }
            return;
        }
        if profile.name == "off" {
            menu.add(
                "Review disabling LSP",
                "Keep the formatter",
                ToolChoice::ReviewProfile {
                    update: false,
                    latest: false,
                },
            );
        } else {
            menu.add(
                "Review selection",
                "Use installed tools and resolve missing prerequisites",
                ToolChoice::ReviewProfile {
                    update: false,
                    latest: false,
                },
            );
            menu.add(
                "Review update",
                "Versions recommended by the pack",
                ToolChoice::ReviewProfile {
                    update: true,
                    latest: false,
                },
            );
            menu.add(
                "Review latest compatible",
                "Newest compatible versions in the pack",
                ToolChoice::ReviewProfile {
                    update: true,
                    latest: true,
                },
            );
            for (index, name) in profile.optional.iter().enumerate() {
                let checked = if state.optional.contains(name) {
                    "x"
                } else {
                    " "
                };
                menu.add(
                    &format!("[{checked}] {name}"),
                    "Optional · Enter to toggle",
                    ToolChoice::Optional(index),
                );
            }
        }
        menu.add("Back", "Profiles", ToolChoice::Profiles);
        let status = if tool.project.is_some() {
            "This project"
        } else {
            "Global default"
        };
        self.show_tool_choices(&title, status.into(), menu, generation);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returning_from_profile_review_invalidates_the_pending_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        let server = config.lsp.servers.get_mut("rust").unwrap();
        server
            .env
            .insert("RUSTUP_HOME".into(), dir.path().display().to_string());
        server
            .env
            .insert("PATH".into(), dir.path().display().to_string());
        let tools = language_tools::inspect(dir.path(), &config, None).unwrap();
        let lsp = Box::new(crate::lsp::LspManager::new(config.lsp.clone()));
        let mut editor = Editor::with_size(
            lsp,
            100,
            24,
            config,
            Theme::default(),
            vec![Buffer::new(None, "hello".to_string())],
        )
        .unwrap();
        editor.test_disable_terminal_output();
        let rust = tools
            .iter()
            .position(|t| t.package == "builtin-rust")
            .unwrap();
        let off = tools[rust]
            .profiles
            .iter()
            .position(|p| p.name == "off")
            .unwrap();
        editor.pack_tools.tools = tools;
        editor.tool_menu(rust);
        editor.profile_choice(&ToolChoice::Profile(off));
        editor.profile_choice(&ToolChoice::ReviewProfile {
            update: false,
            latest: false,
        });
        let shown = editor.pack_tools.generation;
        assert!(editor.pack_tools.change.is_some());
        editor.tool_choice(shown, &ToolChoice::ProfileMenu);
        editor.tool_choice(shown, &ToolChoice::Apply);
        assert!(editor.pack_tools.change.is_none());
        assert!(editor.pack_tools.pending.is_none());
        assert_ne!(shown, editor.pack_tools.generation);
    }
}

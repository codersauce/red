//! Review and publish a complete group of tools and prerequisites.
use super::*;

impl Requirement {
    fn tool(&self, parent: &Tool) -> Tool {
        Tool {
            command: self.launch.command.clone(),
            role: self.role.clone(),
            installed: self.version.clone(),
            status: self.status.clone(),
            package: parent.package.clone(),
            project: parent.project.clone(),
            origin: parent.origin.clone(),
            language: parent.language.clone(),
            can_locate: true,
            context: Box::new(ToolContext {
                dir: parent.context.dir.clone(),
                recipe: self.recipe.clone(),
                args: self.launch.args.clone(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }
}

enum Step<'a> {
    Keep(&'a Path),
    Locate(PathBuf),
    Component(&'a Component),
    Download(Box<Tool>, bool),
    Skip(String),
}

impl Tool {
    /// An enable prompt only authorizes using the existing executable.
    /// A profile that also needs downloads gets a full group review.
    pub(crate) fn can_enable_directly(&self, path: &Path) -> bool {
        self.profiles.is_empty()
            || self
                .plan(&Change::Locate(path.to_owned()))
                .is_ok_and(|(_, steps)| {
                    steps
                        .iter()
                        .all(|(_, s)| matches!(s, Step::Locate(_) | Step::Keep(_)))
                })
    }

    fn plan<'a>(
        &'a self,
        action: &Change,
    ) -> Result<(&'a Profile, Vec<(&'a Requirement, Step<'a>)>)> {
        let (name, extras, update, latest) = match action {
            Change::Profile {
                name,
                optional,
                update,
                latest,
            } => (name, Some(optional), *update, *latest),
            Change::Locate(_) => (
                self.active_profile.as_ref().context("No active profile")?,
                None,
                false,
                false,
            ),
            _ => anyhow::bail!("Choose a profile"),
        };
        let profile = self
            .profiles
            .iter()
            .find(|p| p.name == *name)
            .context("Unknown profile")?;
        let extras = extras.unwrap_or(&profile.enabled);
        ensure!(
            self.source != "user" || extras.is_empty(),
            "Optional tools cannot extend an explicitly configured language server"
        );
        let mut steps = vec![];
        let mut unavailable = BTreeSet::new();
        let mut items = profile.selected(extras)?;
        // Required edges are transitive. This stable sort preserves dependency
        // order and avoids touching optional tools if a required step fails.
        items.sort_by_key(|item| !item.required);
        for item in items {
            let step = if let Some(dep) = item
                .launch
                .requires
                .iter()
                .find(|d| unavailable.contains(*d))
            {
                Err(anyhow::anyhow!("Missing dependency {dep}"))
            } else {
                self.step(item, profile, action, update, latest)
            };
            let step = match step {
                Err(error) if !item.required => {
                    unavailable.insert(item.id.clone());
                    Step::Skip(clean(&error.to_string()))
                }
                required => required?,
            };
            steps.push((item, step));
        }
        if !unavailable.is_empty() {
            // Omit prerequisites reachable only through a skipped extra.
            let enabled = extras
                .iter()
                .filter(|id| !unavailable.contains(*id))
                .cloned()
                .collect::<Vec<_>>();
            let needed = profile
                .selected(&enabled)?
                .into_iter()
                .map(|r| &r.id)
                .collect::<BTreeSet<_>>();
            steps.retain(|(r, step)| needed.contains(&r.id) || matches!(step, Step::Skip(_)));
        }
        Ok((profile, steps))
    }

    fn step<'a>(
        &self,
        item: &'a Requirement,
        profile: &Profile,
        action: &Change,
        update: bool,
        latest: bool,
    ) -> Result<Step<'a>> {
        let protected = item.id == profile.primary && self.source == "user";
        let tool = item.tool(self);
        let step = if let (Change::Locate(path), true) = (action, item.id == profile.primary) {
            ensure!(self.can_locate, "Explicit server takes precedence");
            Step::Locate(std::path::absolute(path)?)
        } else if protected && item.path.is_none() && item.component.is_none() {
            anyhow::bail!(
                "Explicit command {} is missing. Correct it in your configuration.",
                self.command
            );
        } else if let Some(comp) = item.component.as_ref().filter(|_| item.path.is_none()) {
            comp.review()?;
            Step::Component(comp)
        } else if !protected
            && (item.path.is_none() || item.status == "altered" || update)
            && tool.offer(latest).is_some()
        {
            Step::Download(Box::new(tool), latest)
        } else {
            ensure!(
                item.status != "altered",
                "{} has changed; review its executable again",
                item.id
            );
            let reason = item
                .recipe
                .as_ref()
                .and_then(|r| r.instructions.as_deref())
                .unwrap_or("Install it or locate its toolchain first.");
            Step::Keep(
                item.path
                    .as_deref()
                    .with_context(|| clean(&format!("Missing {}. {}", item.id, reason)))?,
            )
        };
        Ok(step)
    }

    pub fn profile_review(&self, action: &Change) -> Result<String> {
        match action {
            Change::Forget if self.can_forget => {
                return Ok(format!(
                    "Forget the {} profile selection for {}",
                    clean(&self.language),
                    self.scope()
                ))
            }
            Change::Rollback if self.can_rollback => {
                let previous = self
                    .context
                    .group
                    .as_ref()
                    .and_then(|s| s.previous.as_ref())
                    .context("No previous profile")?;
                return Ok(format!(
                    "Restore {} for {} ({})",
                    clean(&previous.name),
                    clean(&self.language),
                    self.scope()
                ));
            }
            _ => {}
        }
        let (profile, steps) = self.plan(action)?;
        let mut lines = vec![format!(
            "Use {} for {} ({}, {})",
            profile.name,
            clean(&self.language),
            clean(&self.origin),
            self.scope()
        )];
        for (req, step) in steps {
            let detail = match step {
                Step::Keep(path) => format!("Keep {}", clean(&path.display().to_string())),
                Step::Locate(path) => format!("Use {}", clean(&path.display().to_string())),
                Step::Component(c) => clean(&c.review()?),
                Step::Download(tool, latest) => tool.offer(latest).context("Unavailable")?,
                Step::Skip(reason) => format!("Skip optional tool. {reason}"),
            };
            lines.push(format!("{} · {}", req.id, detail));
            if !req.launch.args.is_empty() {
                lines.push(clean(&format!("Arguments: {:?}", req.launch.args)));
            }
        }
        if self.source == "user" {
            lines.push("Your explicit launch and settings stay unchanged.".into());
        }
        Ok(lines.join("\n"))
    }
}

pub(in crate::language_tools) async fn change(
    tool: &Tool,
    action: Change,
    reviewed: Option<&Installation>,
) -> Result<()> {
    let mut prepared = BTreeMap::new();
    let old = tool.context.group.as_ref();
    let mut external = Vec::new();
    let result: Result<()> = async {
        let mut notices = Vec::new();
        let next = match &action {
            Change::Rollback => Some(
                old.and_then(|c| c.previous.clone())
                    .context("No previous profile")?,
            ),
            Change::Forget => None,
            _ => {
                let (profile, steps) = tool.plan(&action)?;
                let (mut optional, latest) = if let Change::Profile {
                    optional, latest, ..
                } = &action
                {
                    (optional.clone(), *latest)
                } else {
                    (profile.enabled.clone(), false)
                };
                let mut files = BTreeMap::new();
                let mut unavailable = BTreeSet::new();
                for (item, step) in steps {
                    tool.unchanged()?;
                    let updating = matches!(step, Step::Download(..)) && item.status != "altered";
                    let missing = item
                        .launch
                        .requires
                        .iter()
                        .find(|d| unavailable.contains(*d));
                    let outcome: Result<()> = async {
                        if let Some(dep) = missing {
                            anyhow::bail!("Missing dependency {dep}");
                        }
                        match step {
                            Step::Skip(reason) => anyhow::bail!("{reason}"),
                            Step::Keep(path) => {
                                ensure!(path.is_file(), "{} disappeared, review again", item.id);
                                if let Some(s) = &item.selected {
                                    ensure!(s.valid(), "{} changed during installation", item.id);
                                    files.insert(item.id.clone(), s.clone());
                                }
                            }
                            Step::Component(c) => {
                                c.install().await?;
                                external.push(format!("{} for {}", c.name, c.toolchain));
                            }
                            Step::Locate(p) => {
                                files.insert(
                                    item.id.clone(),
                                    match reviewed {
                                        Some(snapshot) => snapshot.clone(),
                                        None => Installation::external(p, &item.launch.command)?,
                                    },
                                );
                            }
                            Step::Download(child, latest) => {
                                let staged = child.prepare(latest).await?;
                                files.insert(item.id.clone(), staged.installation.clone());
                                prepared.insert(item.id.clone(), staged);
                            }
                        }
                        Ok(())
                    }
                    .await;
                    if let Err(error) = outcome {
                        if item.required {
                            return Err(error);
                        }
                        let reason: String =
                            clean(&format!("{error:#}")).chars().take(512).collect();
                        if updating
                            && missing.is_none()
                            && item.path.as_ref().is_some_and(|path| path.is_file())
                            && item.selected.as_ref().is_none_or(Installation::valid)
                        {
                            if let Some(old) = &item.selected {
                                files.insert(item.id.clone(), old.clone());
                            }
                            notices.push(format!(
                                "Kept optional {} after failed update. {reason}",
                                item.id
                            ));
                            continue;
                        }
                        unavailable.insert(item.id.clone());
                        notices.push(format!("Skipped optional {}. {reason}", item.id));
                    }
                }
                if !unavailable.is_empty() {
                    optional.retain(|id| !unavailable.contains(id));
                    let needed = profile
                        .selected(&optional)?
                        .into_iter()
                        .map(|r| &r.id)
                        .collect::<BTreeSet<_>>();
                    files.retain(|id, _| needed.contains(id));
                    // Drop any newly prepared dependencies that became unused.
                    prepared.retain(|id, _| needed.contains(id));
                }
                if !external.is_empty() {
                    notices.push(format!("Rustup installed {}.", external.join(", ")));
                }
                Some(Group {
                    name: profile.name.clone(),
                    binding: profile.binding.clone(),
                    optional,
                    files,
                    latest,
                })
            }
        };
        Store::modify(&tool.context.dir, |store| {
            tool.unchanged()?;
            let previous = store.groups.remove(&tool.context.key);
            ensure!(previous.as_ref() == old, "Profile changed. Review again.");
            if let Some(active) = next {
                ensure!(
                    tool.profiles
                        .iter()
                        .any(|p| p.name == active.name && p.binding == active.binding),
                    "Profile definition changed"
                );
                ensure!(
                    active.files.values().all(Installation::valid),
                    "An executable changed during installation"
                );
                store.groups.insert(
                    tool.context.key.clone(),
                    Saved {
                        active,
                        previous: previous.map(|s| s.active),
                        notices,
                    },
                );
            }
            Ok(())
        })
    }
    .await;
    if !external.is_empty() {
        result.with_context(|| format!("Rustup already installed {}", external.join(", ")))?;
    } else {
        result?;
    }
    for install in prepared.into_values() {
        install.keep();
    }
    Ok(())
}

//! Resource ownership is part of the staged host policy. A replacement sees
//! its own resources while teardown still sees the previous generation's set.
use super::*;
use crate::plugin::host::PluginRequest;

type Key = (&'static str, String);
#[derive(Clone, Debug, Default)]
pub(in crate::plugin::runtime) struct Owners(BTreeMap<Key, Owned>);

#[derive(Clone, Debug)]
struct Owned {
    owner: String,
    handle: HostValue,
}

impl Owners {
    pub(in crate::plugin::runtime) fn release(&mut self, owner: &str) {
        self.0.retain(|_, r| r.owner != owner);
    }
}

struct Resource {
    key: Key,
    id: HostValue,
    creates: bool,
}

impl Resource {
    fn for_action(owner: &str, action: &str, args: &[HostValue]) -> Option<Self> {
        let (close, creates) = match action {
            "WatchDirectory" => ("UnwatchDirectory", true),
            "UnwatchDirectory" => ("UnwatchDirectory", false),
            "OpenWorkspace" => ("CloseWorkspace", true),
            "UpdateWorkspace" | "CloseWorkspace" => ("CloseWorkspace", false),
            "CreateWindowBar" => ("CloseWindowBar", true),
            "UpdateWindowBar" | "CloseWindowBar" => ("CloseWindowBar", false),
            "CreateOverlay" => ("RemoveOverlay", true),
            "UpdateOverlay" | "UpdateOverlayBusy" | "RemoveOverlay" => ("RemoveOverlay", false),
            "CreatePanel" | "CreateTextPanel" => ("ClosePanel", true),
            "SetGutterSigns" => ("ClearGutterSigns", true),
            "ClearGutterSigns" => ("ClearGutterSigns", false),
            "SetDecorations" => ("ClearDecorations", true),
            "ClearDecorations" => ("ClearDecorations", false),
            "PublishIssue" => ("ResolveIssue", true),
            "ResolveIssue" => ("ResolveIssue", false),
            "SetTimeout" => ("CancelTimeout", true),
            "CancelTimeout" => ("CancelTimeout", false),
            n if n.contains("Panel") || n == "update_directory" => ("ClosePanel", false),
            _ => return None,
        };
        let index = usize::from(action == "WatchDirectory");
        let id = args.get(index)?;
        let key = super::super::value_to_string(id);
        let key = if close == "ResolveIssue" {
            format!("{owner}/{key}")
        } else {
            key
        };
        Some(Self {
            key: (close, key),
            id: id.clone(),
            creates,
        })
    }
    fn validate(&self, owner: &str, host: &RedHost) -> Result<()> {
        let owned = &host.policy().lua_owners.0;
        if let Some(old) = owned.get(&self.key) {
            ensure!(
                old.owner == owner,
                "resource {} belongs to {}",
                self.key.1,
                old.owner
            );
        } else if self.creates {
            ensure!(owned.len() < MAX_REGISTRATIONS, "too many live resources");
        }
        Ok(())
    }
}

impl Plugin {
    pub(super) fn execute(
        &self,
        name: &str,
        args: &[HostValue],
        handlers: Option<DialogHandlers>,
        host: &mut RedHost,
    ) -> Result<HostValue> {
        let resource = Resource::for_action(&self.name, name, args);
        if let Some(r) = &resource {
            r.validate(&self.name, host)?;
        }
        let release = resource.as_ref().is_some_and(|r| r.key.0 == name)
            || matches!(
                name,
                "ClosePicker" | "CancelGitStatus" | "CancelWorkspaceSearch"
            );
        let simulated = host
            .fixture
            .as_mut()
            .map(|f| f.execute(name, args))
            .transpose()?
            .flatten();
        let lifetime = host.generation.clone();
        // A release queued before retirement still needs to reach the editor.
        if release {
            host.generation = None;
        }
        let result = if let Some(v) = simulated {
            Ok(v)
        } else if name == "update_directory" {
            host.call_neotree_core("update_panel", args)
        } else {
            host.execute_with_handlers(&self.name, name, args, handlers)
        };
        host.generation = lifetime;
        let result = result?;
        let resource = if name == "SetTimeout" {
            Resource::for_action(&self.name, name, std::slice::from_ref(&result))
        } else {
            resource
        };
        if let Some(r) = resource {
            let owners = &mut host.policy_mut().lua_owners.0;
            if release {
                // A partial close only removes one window from the bar.
                if name != "CloseWindowBar" || args.len() == 1 {
                    owners.remove(&r.key);
                }
            } else if r.creates {
                owners.insert(
                    r.key,
                    Owned {
                        owner: self.name.clone(),
                        handle: r.id,
                    },
                );
            }
        }
        if name == "UnwatchDirectory" {
            if let Some(id) = args.first() {
                forget_topic(
                    host,
                    &format!("filesystem:changed:{}", super::super::value_to_string(id)),
                    Some(&self.name),
                );
            }
        }
        Ok(result)
    }

    pub(in crate::plugin::runtime) fn dispose(&mut self, host: &mut RedHost) -> Result<()> {
        let result = self.lifecycle("deactivate", None, host);
        let policy = host.policy_mut();
        let resources = policy
            .lua_owners
            .0
            .iter()
            .filter(|(_, r)| r.owner == self.name)
            .map(|((close, _), r)| (*close, r.handle.clone()))
            .collect::<Vec<_>>();
        policy.lua_owners.release(&self.name);
        let pickers = policy
            .picker_handlers
            .iter()
            .filter_map(|(h, reg)| (reg.plugin == self.name).then_some(*h))
            .collect::<Vec<_>>();
        let composers = policy
            .composer_handlers
            .iter()
            .filter_map(|(h, reg)| (reg.plugin == self.name).then_some(*h))
            .collect::<Vec<_>>();
        for (action, id) in resources {
            let _ = self.execute(action, &[id], None, host);
        }
        for h in pickers {
            host.send_request(PluginRequest::ClosePicker { id: h.get() });
        }
        for handle in composers {
            host.send_request(PluginRequest::CloseComposer(handle));
        }
        result.map(drop)
    }

    pub(super) fn supersede(&mut self, key: &str, host: &mut RedHost) -> Result<u64> {
        ensure!(
            self.latest.len() < MAX_REGISTRATIONS,
            "too many latest tasks"
        );
        self.next_task += 1;
        if let Some(id) = self.latest.insert(key.to_owned(), self.next_task) {
            let pending = host
                .policy()
                .pending_requests
                .iter()
                .filter_map(|(request, p)| {
                    let HostHandler::Lua(h) = &p.callback else {
                        return None;
                    };
                    let Target::Task {
                        key: Some((old, seq)),
                        ..
                    } = &h.target
                    else {
                        return None;
                    };
                    (h.generation == self.generation && old == key && *seq == id)
                        .then(|| (*request, p.request.clone()))
                })
                .collect::<Vec<_>>();
            for (rid, name) in pending {
                let cancel = match name.as_str() {
                    "SearchWorkspaceContent" => Some("CancelWorkspaceSearch"),
                    "GetGitStatus" => Some("CancelGitStatus"),
                    _ => None,
                };
                if let Some(action) = cancel {
                    host.execute(&self.name, action, &[HostValue::Int(rid.get())])?;
                }
                host.policy_mut().pending_requests.remove(&rid);
            }
        }
        Ok(self.next_task)
    }
}

fn forget_topic(host: &mut RedHost, topic: &str, owner: Option<&str>) {
    let listeners = &mut host.policy_mut().event_listeners;
    if let Some(set) = listeners.get_mut(topic) {
        Arc::make_mut(set).retain(
            |h| !matches!(h,HostHandler::Lua(l) if l.dynamic && owner.is_none_or(|s|s==l.owner())),
        );
        if set.is_empty() {
            listeners.remove(topic);
        }
    }
}

pub(in crate::plugin::runtime) fn event_handlers(
    host: &mut RedHost,
    event: &str,
    args: &serde_json::Value,
) -> Option<Arc<Vec<HostHandler>>> {
    let mut handlers = host.policy().event_listeners.get(event).cloned();
    if event.starts_with("process:") {
        if let (Some(v), Some(owner)) = (&mut handlers, args["plugin_name"].as_str()) {
            if v.iter().any(|h| h.plugin() != owner) {
                Arc::make_mut(v)
                    .retain(|h| matches!(h, HostHandler::Husk(_)) || h.plugin() == owner);
            }
        }
        if args["type"] == "exit" {
            forget_topic(host, event, None);
        }
    }
    if event == "timeout:callback" {
        if let Some(id) = args["timer_id"].as_str() {
            host.policy_mut()
                .lua_owners
                .0
                .remove(&("CancelTimeout", id.to_owned()));
        }
    }
    handlers
}

//! User-confirmed recovery for a missing rustup component.
use super::*;

#[derive(Default)]
pub(super) struct Recovery {
    // An LSP key can be reused for a different failure after a retry.
    offers: HashMap<NotificationId, Offer>,
    install: Option<tokio::task::JoinHandle<anyhow::Result<()>>>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Offer {
    id: NotificationId,
    version: u64,
    toolchain: String,
}

impl Offer {
    fn args(&self) -> [&str; 5] {
        [
            "component",
            "add",
            "rust-analyzer",
            "--toolchain",
            &self.toolchain,
        ]
    }

    pub(super) fn command(&self) -> String {
        format!("rustup {}", self.args().join(" "))
    }

    async fn install(self, mut rustup: tokio::process::Command) -> anyhow::Result<()> {
        let output = rustup
            .args(self.args())
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output()
            .await?;
        anyhow::ensure!(
            output.status.success(),
            "{} {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(())
    }
}

impl Recovery {
    pub(super) fn offer(&self, record: &crate::notification::Notification) -> Option<&Offer> {
        self.offers
            .get(&record.id)
            .filter(|offer| !record.is_dismissed() && offer.version == record.content_version)
    }

    pub(super) fn busy(&self) -> bool {
        self.install.is_some()
    }
}

impl Editor {
    pub(super) fn report_missing_rust_analyzer(&mut self, key: &str, toolchain: &str) {
        let summary = format!(
            "rust-analyzer is missing for {toolchain}. Open :messages to install and retry."
        );
        let notice = Notice::new(NotificationSource::Editor, Severity::Error, &summary)
            .with_key(format!("lsp:{key}"))
            .with_details(format!(
                "Workspace {key}\nRustup could not find rust-analyzer for {toolchain}."
            ));
        let recovery = &mut self.rust_analyzer_recovery;
        recovery.offers.retain(|id, _| {
            self.notifications
                .get(*id)
                .is_some_and(|r| !r.is_dismissed())
        });
        match self.publish_notification(notice) {
            Ok(id) => {
                let version = self.notifications.get(id).unwrap().content_version;
                self.rust_analyzer_recovery.offers.insert(id, Offer { id, version, toolchain: toolchain.to_owned() });
                self.set_routine_error(Some(summary));
            }
            Err(_) => self.set_routine_error(Some(format!("Run rustup component add rust-analyzer --toolchain {toolchain} then :languages reload"))),
        }
    }

    pub(super) fn install_rust_analyzer(&mut self, offer: Offer) {
        if self.rust_analyzer_recovery.busy() {
            return;
        }
        self.rust_analyzer_recovery.install = Some(tokio::spawn(
            offer.install(tokio::process::Command::new("rustup")),
        ));
        self.close_messages();
        self.set_quiet_message(Some("Installing rust-analyzer…".into()));
    }

    pub(super) async fn poll_rust_analyzer_install(&mut self) -> bool {
        let install = &mut self.rust_analyzer_recovery.install;
        if !install
            .as_ref()
            .is_some_and(tokio::task::JoinHandle::is_finished)
        {
            return false;
        }
        let result = install
            .take()
            .unwrap()
            .await
            .map_err(anyhow::Error::from)
            .and_then(|result| result);
        if let Err(error) = result {
            self.report_issue(
                "rustup:install".into(),
                format!("Could not install rust-analyzer. {error}"),
            );
        } else {
            self.resolve_issue(&NotificationSource::Editor, "rustup:install");
            match self.reload_languages().await {
                Ok(_) => self.set_quiet_message(Some("Installed rust-analyzer. Retrying language servers…".into())),
                Err(error) => self.report_issue("languages".into(), format!("Installed rust-analyzer but reload failed. {error:#}. Retry :languages reload.")),
            }
        }
        true
    }
}

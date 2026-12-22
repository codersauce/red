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
    rustup_home: Option<String>,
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
        let command = format!("rustup {}", self.args().join(" "));
        match &self.rustup_home {
            None => command,
            #[cfg(not(windows))]
            Some(home) => format!("env RUSTUP_HOME='{}' {command}", home.replace("'", "'\\''")),
            #[cfg(windows)]
            Some(home) => format!(
                "$env:RUSTUP_HOME = '{}'; {command}",
                home.replace("'", "''")
            ),
        }
    }

    pub(super) async fn install(self, mut rustup: tokio::process::Command) -> anyhow::Result<()> {
        if let Some(home) = &self.rustup_home {
            rustup.env("RUSTUP_HOME", home);
        }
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
    pub(super) fn report_missing_rust_analyzer(
        &mut self,
        key: &str,
        toolchain: &str,
        rustup_home: Option<&str>,
    ) {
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
                let offer = Offer {
                    id,
                    version,
                    toolchain: toolchain.to_owned(),
                    rustup_home: rustup_home.map(str::to_owned),
                };
                self.rust_analyzer_recovery.offers.insert(id, offer);
                self.set_routine_error(Some(summary));
            }
            Err(_) => self.set_routine_error(Some(format!(
                "Install rust-analyzer for {toolchain} in the server's rustup home, then run :languages reload"
            ))),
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
            match Box::pin(self.reload_languages()).await {
                Ok(_) => self.set_quiet_message(Some("Installed rust-analyzer. Retrying language servers…".into())),
                Err(error) => self.report_issue("languages".into(), format!("Installed rust-analyzer but reload failed. {error:#}. Retry :languages reload.")),
            }
        }
        true
    }
}

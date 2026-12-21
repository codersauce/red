//! Native-grammar trust and immutable grammar staging.
//!
//! Native grammars execute arbitrary process code when loaded. Approval is therefore
//! bound to both the canonical source path and its SHA-256 digest. A trusted grammar is
//! copied into an immutable digest-addressed cache before the dynamic loader sees it.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

const TRUST_STORE_FILENAME: &str = "trusted-grammars.json";
pub(crate) const MAX_NATIVE_GRAMMAR_BYTES: u64 = 64 * 1024 * 1024;

/// Returns the Rust target triple understood by portable language packages.
#[must_use]
pub fn host_target() -> &'static str {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "aarch64-apple-darwin"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "x86_64-apple-darwin"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "aarch64-unknown-linux-gnu"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "x86_64-unknown-linux-gnu"
    } else if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
        "aarch64-pc-windows-msvc"
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "x86_64-pc-windows-msvc"
    } else {
        "unsupported"
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GrammarTrustData {
    #[serde(default)]
    grammars: BTreeMap<String, String>,
}

/// Durable, digest-bound approval authority for dynamically loaded grammars.
#[derive(Debug, Clone)]
pub struct GrammarTrustStore {
    config_dir: PathBuf,
}

impl GrammarTrustStore {
    /// Opens the approval store associated with one Red configuration directory.
    #[must_use]
    pub fn new(config_dir: impl Into<PathBuf>) -> Self {
        Self {
            config_dir: config_dir.into(),
        }
    }

    /// Explicitly approves the current bytes of one canonical native grammar.
    pub fn trust_path(&self, path: &Path) -> Result<String> {
        let grammar = NativeGrammar::inspect(path)?;
        self.approve(vec![grammar.approval()])?;
        Ok(grammar.digest)
    }

    /// Approves a complete package grammar set in one durable trust-store update.
    pub(crate) fn trust_paths(&self, paths: &[PathBuf]) -> Result<()> {
        let approvals = paths
            .iter()
            .map(|path| Ok(NativeGrammar::inspect(path)?.approval()))
            .collect::<Result<_>>()?;
        self.approve(approvals)
    }

    pub(crate) fn path_digest(path: &Path) -> Result<String> {
        Ok(NativeGrammar::inspect(path)?.digest)
    }

    /// Approves paths only when every current digest matches the reviewed bytes.
    pub(crate) fn trust_paths_exact(&self, paths: &[(PathBuf, String)]) -> Result<()> {
        let mut approvals = Vec::with_capacity(paths.len());
        for (path, expected_digest) in paths {
            let grammar = NativeGrammar::inspect(path)?;
            anyhow::ensure!(
                grammar.digest.eq_ignore_ascii_case(expected_digest),
                "native grammar {} changed since confirmation: expected {expected_digest}, got {}",
                grammar.path.display(),
                grammar.digest
            );
            approvals.push(grammar.approval());
        }
        self.approve(approvals)
    }

    fn approve(&self, approvals: Vec<(String, String)>) -> Result<()> {
        if approvals.is_empty() {
            return Ok(());
        }
        self.change(|data| {
            data.grammars.extend(approvals);
            Ok(())
        })
    }

    /// Revoke the approval associated with one canonical grammar path.
    pub fn revoke_path(&self, path: &Path) -> Result<()> {
        let canonical = path
            .canonicalize()
            .with_context(|| format!("failed to resolve native grammar {}", path.display()))?;
        self.change(|data| {
            data.grammars.remove(canonical.to_string_lossy().as_ref());
            Ok(())
        })
    }

    /// A mutable local checkout can already contain the next build. For the
    /// update summary, compare it to the bytes the user last approved.
    pub(crate) fn last_approval(&self, path: &Path) -> Result<Option<String>> {
        let path = path.canonicalize()?;
        Ok(self
            .load()?
            .grammars
            .get(path.to_string_lossy().as_ref())
            .cloned())
    }

    /// Check an existing approval without staging, approving or loading native code.
    pub(crate) fn is_approved(&self, path: &Path) -> Result<bool> {
        NativeGrammar::inspect(path)?.is_approved(&self.load()?)
    }

    /// Load a digest-bound approval. Configuration consent can establish the
    /// first approval. Every later content change needs explicit confirmation.
    pub(crate) fn approved_grammar_path(
        &self,
        path: &Path,
        explicitly_trusted: bool,
    ) -> Result<PathBuf> {
        let grammar = NativeGrammar::inspect(path)?;
        if !grammar.is_approved(&self.load()?)? {
            anyhow::ensure!(explicitly_trusted,
                "native grammar {} is not approved; run `red language trust {}` or set grammar.trusted = true explicitly",
                grammar.path.display(),grammar.path.display());
            self.change(|data| {
                if !grammar.is_approved(data)? {
                    let (path, digest) = grammar.approval();
                    data.grammars.insert(path, digest);
                }
                Ok(())
            })?;
        }
        grammar.stage(&self.config_dir.join("grammar-cache"))
    }

    fn change(&self, apply: impl FnOnce(&mut GrammarTrustData) -> Result<()>) -> Result<()> {
        fs::create_dir_all(&self.config_dir)?;
        let lock = self.config_dir.join(".trusted-grammars.lock");
        let _claim = crate::private_storage::WorkspaceLock::acquire(&lock)
            .with_context(|| format!("lock native grammar approvals {}", lock.display()))?;
        let mut data = self.load()?;
        apply(&mut data)?;
        let path = self.config_dir.join(TRUST_STORE_FILENAME);
        crate::private_storage::replace_contents(&path, &serde_json::to_vec_pretty(&data)?)
            .with_context(|| {
                format!(
                    "failed to update native-grammar trust store {}",
                    path.display()
                )
            })
    }

    fn load(&self) -> Result<GrammarTrustData> {
        let path = self.config_dir.join(TRUST_STORE_FILENAME);
        match fs::read(&path) {
            Ok(contents) => serde_json::from_slice(&contents)
                .with_context(|| format!("invalid native-grammar trust store {}", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(GrammarTrustData::default())
            }
            Err(error) => Err(error).with_context(|| {
                format!(
                    "failed to read native-grammar trust store {}",
                    path.display()
                )
            }),
        }
    }
}

struct NativeGrammar {
    path: PathBuf,
    digest: String,
    bytes: Vec<u8>,
}

impl NativeGrammar {
    fn inspect(path: &Path) -> Result<Self> {
        let path = path
            .canonicalize()
            .with_context(|| format!("failed to resolve native grammar {}", path.display()))?;
        Self::read(path)
    }

    fn read(path: PathBuf) -> Result<Self> {
        let file = crate::private_storage::open_regular(&path, "native grammar")?;
        let size = file.metadata()?.len();
        let bytes = crate::file_io::read_bounded_bytes(file, size, MAX_NATIVE_GRAMMAR_BYTES)?
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "native grammar exceeds the {MAX_NATIVE_GRAMMAR_BYTES}-byte safety limit"
                )
            })?;
        let digest = format!("{:x}", Sha256::digest(&bytes));
        Ok(Self {
            path,
            bytes,
            digest,
        })
    }

    fn approval(&self) -> (String, String) {
        (
            self.path.to_string_lossy().into_owned(),
            self.digest.clone(),
        )
    }

    fn is_approved(&self, data: &GrammarTrustData) -> Result<bool> {
        let Some(approved) = data.grammars.get(self.path.to_string_lossy().as_ref()) else {
            return Ok(false);
        };
        anyhow::ensure!(*approved==self.digest,
            "native grammar {} changed since its approval; run `red language trust {}` to approve its current contents",
            self.path.display(),self.path.display());
        Ok(true)
    }

    fn stage(self, directory: &Path) -> Result<PathBuf> {
        let extension = self
            .path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("grammar");
        crate::private_storage::ensure_private_directory(directory, "grammar cache")?;
        let staged = directory.join(format!("{}.{extension}", self.digest));
        if !staged.try_exists()? {
            let mut file = tempfile::NamedTempFile::new_in(directory)?;
            file.write_all(&self.bytes)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.as_file()
                    .set_permissions(fs::Permissions::from_mode(0o500))?;
            }
            file.as_file().sync_all()?;
            if let Err(error) = file.persist_noclobber(&staged) {
                if error.error.kind() != io::ErrorKind::AlreadyExists {
                    return Err(error.error).with_context(|| {
                        format!(
                            "failed to publish staged native grammar {}",
                            staged.display()
                        )
                    });
                }
            }
        }
        drop(self.bytes);
        let cached = Self::read(staged.clone()).with_context(|| {
            format!(
                "failed to verify cached native grammar {}",
                staged.display()
            )
        })?;
        anyhow::ensure!(
            cached.digest == self.digest,
            "cached native grammar {} does not match its approved digest",
            staged.display()
        );
        Ok(staged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_approvals_preserve_every_grammar() {
        let dir = tempfile::tempdir().unwrap();
        let store = GrammarTrustStore::new(dir.path());
        let paths = (0..8)
            .map(|i| {
                let file = dir.path().join(format!("{i}.grammar"));
                fs::write(&file, b"grammar").unwrap();
                file
            })
            .collect::<Vec<_>>();
        let barrier = std::sync::Barrier::new(paths.len());
        std::thread::scope(|scope| {
            for path in &paths {
                let barrier = &barrier;
                let store = &store;
                scope.spawn(move || {
                    barrier.wait();
                    store.trust_path(path).unwrap();
                    store.approved_grammar_path(path, false).unwrap()
                });
            }
        });
        assert_eq!(store.load().unwrap().grammars.len(), paths.len());
    }

    #[test]
    fn trust_is_bound_to_path_and_current_digest() {
        let directory = tempfile::tempdir().unwrap();
        let grammar = directory.path().join("example.so");
        fs::write(&grammar, b"original grammar").unwrap();
        let trust = GrammarTrustStore::new(directory.path().join("config"));

        assert!(trust.approved_grammar_path(&grammar, false).is_err());
        trust.trust_path(&grammar).unwrap();
        let staged = trust.approved_grammar_path(&grammar, false).unwrap();
        assert_eq!(fs::read(staged).unwrap(), b"original grammar");

        fs::write(&grammar, b"replaced grammar").unwrap();
        assert!(trust.approved_grammar_path(&grammar, false).is_err());
    }

    #[test]
    fn explicit_configuration_consent_persists_and_can_be_revoked() {
        let directory = tempfile::tempdir().unwrap();
        let grammar = directory.path().join("example.so");
        fs::write(&grammar, b"grammar").unwrap();
        let trust = GrammarTrustStore::new(directory.path().join("config"));

        trust.approved_grammar_path(&grammar, true).unwrap();
        trust.approved_grammar_path(&grammar, false).unwrap();
        trust.revoke_path(&grammar).unwrap();
        assert!(trust.approved_grammar_path(&grammar, false).is_err());
    }

    #[test]
    fn persistent_configuration_trust_does_not_approve_replaced_grammar() {
        let directory = tempfile::tempdir().unwrap();
        let grammar = directory.path().join("example.so");
        fs::write(&grammar, b"original grammar").unwrap();
        let trust = GrammarTrustStore::new(directory.path().join("config"));

        trust.approved_grammar_path(&grammar, true).unwrap();
        fs::write(&grammar, b"replaced grammar").unwrap();

        assert!(trust.approved_grammar_path(&grammar, true).is_err());
        assert!(trust.approved_grammar_path(&grammar, false).is_err());

        trust.trust_path(&grammar).unwrap();
        assert!(trust.approved_grammar_path(&grammar, true).is_ok());
    }

    #[test]
    fn cached_grammar_bytes_must_match_the_approved_digest() {
        let directory = tempfile::tempdir().unwrap();
        let grammar = directory.path().join("example.so");
        fs::write(&grammar, b"approved grammar").unwrap();
        let config_dir = directory.path().join("config");
        let trust = GrammarTrustStore::new(&config_dir);
        let digest = trust.trust_path(&grammar).unwrap();
        let cache_dir = config_dir.join("grammar-cache");
        fs::create_dir_all(&cache_dir).unwrap();
        let staged = cache_dir.join(format!("{digest}.so"));
        fs::write(&staged, b"unapproved grammar").unwrap();

        let error = trust.approved_grammar_path(&grammar, false).unwrap_err();

        assert!(error.to_string().contains("approved digest"));
        assert_eq!(fs::read(&staged).unwrap(), b"unapproved grammar");
    }

    #[test]
    fn trust_store_replaces_existing_approvals_and_revocations() {
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first.so");
        let second = directory.path().join("second.so");
        fs::write(&first, b"first grammar").unwrap();
        fs::write(&second, b"second grammar").unwrap();
        let trust = GrammarTrustStore::new(directory.path().join("config"));

        trust.trust_path(&first).unwrap();
        trust.trust_path(&second).unwrap();
        assert!(trust.approved_grammar_path(&first, false).is_ok());
        assert!(trust.approved_grammar_path(&second, false).is_ok());

        trust.revoke_path(&first).unwrap();
        assert!(trust.approved_grammar_path(&first, false).is_err());
        assert!(trust.approved_grammar_path(&second, false).is_ok());

        fs::write(&second, b"renewed second grammar").unwrap();
        trust.trust_path(&second).unwrap();
        assert!(trust.approved_grammar_path(&second, false).is_ok());
    }

    #[test]
    fn package_grammar_approval_is_atomic_when_one_grammar_is_invalid() {
        let directory = tempfile::tempdir().unwrap();
        let valid = directory.path().join("valid.so");
        let oversized = directory.path().join("oversized.so");
        fs::write(&valid, b"valid grammar").unwrap();
        fs::File::create(&oversized)
            .unwrap()
            .set_len(MAX_NATIVE_GRAMMAR_BYTES + 1)
            .unwrap();
        let trust = GrammarTrustStore::new(directory.path().join("config"));

        let error = trust.trust_paths(&[valid.clone(), oversized]).unwrap_err();

        assert!(error.to_string().contains("safety limit"));
        assert!(trust.approved_grammar_path(&valid, false).is_err());
    }
}

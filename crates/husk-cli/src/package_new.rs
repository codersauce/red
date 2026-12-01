use std::path::{Path, PathBuf};

use crate::publication::{self, read_optional_regular_file};
use anyhow::Context;
use husk::{PackageLock, PackageManifest};
use semver::Version;

const IGNORE_ENTRY: &str = "/.husk/";

pub(crate) struct NewOptions<'a> {
    pub(crate) path: &'a Path,
    pub(crate) name: Option<&'a str>,
}

#[derive(Debug)]
pub(crate) struct NewOutput {
    pub(crate) root: PathBuf,
    pub(crate) name: String,
}

pub(crate) fn create(options: &NewOptions<'_>) -> anyhow::Result<NewOutput> {
    let parent = options
        .path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    anyhow::ensure!(
        parent.is_dir(),
        "project parent `{}` is not a directory",
        parent.display()
    );
    publication::initialize(options.path, |tx| {
        create_in_root(tx, options.path, options.name)
    })
}

fn create_in_root(
    tx: &mut publication::Publication,
    root: &Path,
    explicit_name: Option<&str>,
) -> anyhow::Result<NewOutput> {
    let root = root
        .canonicalize()
        .with_context(|| format!("resolve project directory `{}`", root.display()))?;
    let name = explicit_name
        .map(str::to_string)
        .or_else(|| {
            root.file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string)
        })
        .context("could not infer a UTF-8 package name; pass `--name <NAME>`")?;
    let version = Version::new(0, 1, 0);
    let manifest_source = format!(
        "schema_version = 1\n\n[package]\nname = {}\nversion = \"0.1.0\"\nentry = \"src/main.hk\"\n",
        crate::toml_string(&name)
    );
    PackageManifest::parse(&manifest_source).context("validate new Husk package")?;
    let lock_source = PackageLock::empty(name.clone(), version)
        .to_toml()
        .context("serialize initial Husk.lock")?;

    let manifest_path = root.join("Husk.toml");
    let lock_path = root.join("Husk.lock");
    let source_directory = root.join("src");
    let source_path = source_directory.join("main.hk");
    let ignore_path = root.join(".gitignore");
    for path in [&manifest_path, &lock_path, &source_path] {
        anyhow::ensure!(
            !path.exists(),
            "refusing to overwrite existing project file `{}`",
            path.display()
        );
    }
    let original_ignore = read_optional_regular_file(&ignore_path)?;
    let updated_ignore = updated_gitignore(original_ignore.as_deref())?;
    tx.directory(&source_directory)?;
    tx.write(&lock_path, None, lock_source.as_bytes())?;
    tx.write(
        &source_path,
        None,
        b"fn main() {\n    std::println(\"Hello from Husk!\");\n}\n",
    )?;
    tx.write(&ignore_path, original_ignore, updated_ignore.as_bytes())?;
    tx.write(&manifest_path, None, manifest_source.as_bytes())?;
    Ok(NewOutput { root, name })
}

fn updated_gitignore(existing: Option<&[u8]>) -> anyhow::Result<String> {
    let existing = match existing {
        Some(bytes) => std::str::from_utf8(bytes).context(".gitignore is not UTF-8")?,
        None => "",
    };
    if existing.lines().any(|line| line.trim() == IGNORE_ENTRY) {
        return Ok(existing.to_string());
    }
    let mut updated = existing.to_string();
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str(IGNORE_ENTRY);
    updated.push('\n');
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn creates_project_and_preserves_existing_gitignore() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("hello");
        fs::create_dir(&project).unwrap();
        fs::write(project.join(".gitignore"), "notes.txt\n").unwrap();

        let output = create(&NewOptions {
            path: &project,
            name: None,
        })
        .unwrap();

        assert_eq!(output.name, "hello");
        assert!(project.join("Husk.toml").is_file());
        assert!(project.join("Husk.lock").is_file());
        assert!(project.join("src/main.hk").is_file());
        assert_eq!(
            fs::read_to_string(project.join(".gitignore")).unwrap(),
            "notes.txt\n/.husk/\n"
        );
    }

    #[test]
    fn refuses_to_overwrite_existing_project_files() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("Husk.toml"), "keep me").unwrap();

        let error = create(&NewOptions {
            path: directory.path(),
            name: Some("example"),
        })
        .unwrap_err();

        assert!(error.to_string().contains("refusing to overwrite"));
        assert_eq!(
            fs::read_to_string(directory.path().join("Husk.toml")).unwrap(),
            "keep me"
        );
        assert!(!directory.path().join("src").exists());
    }
}

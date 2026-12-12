//! Ask Launch Services about each text type separately. More specific types
//! can have their own defaults even when Revide handles public.text.
use super::{Kind, Status};
use anyhow::{anyhow, ensure, Result};
use block2::RcBlock;
use objc2::{available, rc::Retained};
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSBundle, NSError, NSURL};
use objc2_uniform_type_identifiers::{UTType, UTTypePlainText, UTTypeText};

fn content_type(kind: Kind) -> Result<&'static UTType> {
    ensure!(
        available!(macos = 12.0),
        "Default editor settings require macOS 12 or later."
    );
    // SAFETY: Both immutable constants exist on macOS 11 and later.
    Ok(unsafe {
        match kind {
            Kind::Plain => UTTypePlainText,
            Kind::OtherText => UTTypeText,
        }
    })
}

// A lookup by bundle identifier can pick a different build. A bare Cargo
// executable has no app bundle we can safely pass to Launch Services.
fn revide_app(bundle: &NSBundle) -> Option<Retained<NSURL>> {
    let url = bundle.bundleURL();
    (bundle.bundleIdentifier()?.to_string() == "dev.getred.revide"
        && url.pathExtension()?.to_string().eq_ignore_ascii_case("app"))
    .then_some(url)
}

fn describe(current: Option<&NSURL>, running: Option<&NSURL>) -> Status {
    let path = |url: &NSURL| url.to_file_path()?.canonicalize().ok();
    let ours = current
        .and_then(path)
        .zip(running.and_then(path))
        .is_some_and(|(a, b)| a == b);
    let current = current.and_then(|url| {
        let name = url
            .URLByDeletingPathExtension()?
            .lastPathComponent()?
            .to_string();
        Some(if name == "Revide" && !ours {
            "Revide (another copy)".to_owned()
        } else {
            name
        })
    });
    Status { current, ours }
}

pub(super) fn status(kind: Kind) -> Result<Status> {
    let current =
        NSWorkspace::sharedWorkspace().URLForApplicationToOpenContentType(content_type(kind)?);
    let running = revide_app(&NSBundle::mainBundle());
    Ok(describe(current.as_deref(), running.as_deref()))
}

pub(super) fn set_default(kind: Kind, complete: impl Fn(Result<()>) + Send + Sync + 'static) {
    let content_type = match content_type(kind) {
        Ok(ty) => ty,
        Err(err) => return complete(Err(err)),
    };
    let Some(app) = revide_app(&NSBundle::mainBundle()) else {
        return complete(Err(anyhow!(
            "Open Revide.app to change the default editor."
        )));
    };
    let handler = RcBlock::new(move |error: *mut NSError| {
        // SAFETY: AppKit supplies nil or a live NSError for this callback.
        complete(match unsafe { error.as_ref() } {
            Some(error) => Err(anyhow!("{error}")),
            None => Ok(()),
        });
    });
    NSWorkspace::sharedWorkspace().setDefaultApplicationAtURL_toOpenContentType_completionHandler(
        &app,
        content_type,
        Some(&handler),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn plain_text_and_the_broader_type_are_separate_requests() {
        if !available!(macos = 12.0) {
            assert!(content_type(Kind::Plain).is_err());
            return;
        }
        for (kind, id) in [
            (Kind::Plain, "public.plain-text"),
            (Kind::OtherText, "public.text"),
        ] {
            assert_eq!(content_type(kind).unwrap().identifier().to_string(), id);
        }
    }

    #[test]
    fn only_the_running_copy_counts_as_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = |name: &str| {
            let path = dir.path().join(name);
            fs::create_dir_all(path.join("Contents")).unwrap();
            fs::write(
                path.join("Contents/Info.plist"),
                include_bytes!("../../../../packaging/revide/Info.plist"),
            )
            .unwrap();
            NSBundle::bundleWithURL(&NSURL::from_directory_path(path).unwrap()).unwrap()
        };
        let running = revide_app(&bundle("My Editors/Revide.app")).unwrap();
        let other = revide_app(&bundle("build/Revide.app")).unwrap();
        let alias = dir.path().join("Revide.app");
        symlink(running.to_file_path().unwrap(), &alias).unwrap();
        let alias = NSURL::from_directory_path(alias).unwrap();
        assert!(describe(Some(&alias), Some(&running)).ours);
        let status = describe(Some(&other), Some(&running));
        assert!(!status.ours);
        assert_eq!(status.current.as_deref(), Some("Revide (another copy)"));
        assert!(revide_app(&bundle("debug")).is_none());
    }
}

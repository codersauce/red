//! Read the effective .txt handler. Windows requires the user to change it in system UI.

use super::Status;
use anyhow::{ensure, Context, Result};
use std::{env, fs, io, ptr};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{ERROR_NO_ASSOCIATION, ERROR_SUCCESS, S_FALSE, S_OK};
use windows_sys::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
use windows_sys::Win32::UI::Shell::{
    AssocQueryStringW, ShellExecuteExW, ASSOCF_INIT_IGNOREUNKNOWN, ASSOCF_NOFIXUPS,
    ASSOCF_NOTRUNCATE, ASSOCSTR, ASSOCSTR_EXECUTABLE, ASSOCSTR_FRIENDLYAPPNAME, ASSOCSTR_PROGID,
    SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const PROG_ID: &str = "Revide.Text";

fn with_shell<T>(run: impl FnOnce() -> Result<T>) -> Result<T> {
    // SAFETY: Initialize COM on this worker thread and balance success on the same thread.
    let hr = unsafe {
        CoInitializeEx(
            ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    ensure!(hr >= 0, "Could not start the Windows shell ({hr:#010x}).");
    let result = run();
    unsafe { CoUninitialize() };
    result
}

fn association(field: ASSOCSTR) -> Result<Option<String>> {
    let mut len = 0;
    let query = |out, len: &mut u32| {
        // SAFETY: The first call measures the string. The second passes that many writable
        // UTF-16 units. ASSOCF_NOTRUNCATE makes a concurrent size increase an error.
        unsafe {
            AssocQueryStringW(
                ASSOCF_INIT_IGNOREUNKNOWN | ASSOCF_NOFIXUPS | ASSOCF_NOTRUNCATE,
                field,
                w!(".txt"),
                ptr::null(),
                out,
                len,
            )
        }
    };
    let hr = query(ptr::null_mut(), &mut len);
    if hr as u32 == (0x8007_0000 | ERROR_NO_ASSOCIATION) {
        return Ok(None);
    }
    ensure!(hr == S_FALSE, "Could not read the .txt app ({hr:#010x}).");
    let mut buf = vec![0; len as usize];
    let hr = query(buf.as_mut_ptr(), &mut len);
    ensure!(hr == S_OK, "Could not read the .txt app ({hr:#010x}).");
    let text = &buf[..len as usize];
    let text = text.strip_suffix(&[0]).unwrap_or(text);
    Ok((!text.is_empty()).then(|| String::from_utf16_lossy(text)))
}

fn describe(prog_id: String, exe: Option<&str>, friendly: Option<String>) -> Status {
    // Open With can assign a different ProgID to a portable executable.
    let path = exe.and_then(|exe| fs::canonicalize(exe).ok());
    let ours = path.is_some() && path == env::current_exe().and_then(fs::canonicalize).ok();
    let name = if ours {
        "Revide".into()
    } else if prog_id.eq_ignore_ascii_case(PROG_ID)
        || prog_id.eq_ignore_ascii_case(r"Applications\revide.exe")
    {
        if path.is_some() {
            "Revide (another copy)".into()
        } else {
            "Revide (location unavailable)".into()
        }
    } else {
        friendly.unwrap_or(prog_id)
    };
    Status {
        current: Some(name),
        ours,
    }
}

pub(super) fn status() -> Result<Status> {
    with_shell(|| {
        let Some(prog_id) = association(ASSOCSTR_PROGID)? else {
            return Ok(Status {
                current: None,
                ours: false,
            });
        };
        // Packaged apps can delegate activation without an executable path.
        let exe = association(ASSOCSTR_EXECUTABLE).ok().flatten();
        let friendly = association(ASSOCSTR_FRIENDLYAPPNAME).ok().flatten();
        Ok(describe(prog_id, exe.as_deref(), friendly))
    })
}

fn open_default_apps() -> Result<()> {
    let mut bytes = 0;
    // SAFETY: With a null data pointer, this only reads the registration's size.
    let registered = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\RegisteredApplications"),
            w!("Revide"),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut bytes,
        )
    } == ERROR_SUCCESS
        && bytes > 2;
    let mut launch = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI,
        nShow: SW_SHOWNORMAL,
        lpFile: if registered {
            w!("ms-settings:defaultapps?registeredAppUser=Revide")
        } else {
            // Portable builds have no app-specific page. Users can search by extension.
            w!("ms-settings:defaultapps")
        },
        ..Default::default()
    };
    // SAFETY: COM is initialized. The URI is static and NUL-terminated.
    if unsafe { ShellExecuteExW(&mut launch) } == 0 {
        return Err(io::Error::last_os_error()).context("Could not open Windows Default Apps");
    }
    Ok(())
}

pub(super) fn set_default(complete: impl FnOnce(Result<()>) + Send + 'static) {
    std::thread::spawn(move || complete(with_shell(open_default_apps)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_running_copy_counts_even_when_chosen_manually() {
        let path = env::current_exe().unwrap();
        assert!(describe(PROG_ID.into(), path.to_str(), None).ours);
        assert!(describe(r"Applications\revide.exe".into(), path.to_str(), None).ours);
        let copy = tempfile::NamedTempFile::new().unwrap();
        let other = describe("revide.TEXT".into(), copy.path().to_str(), None);
        assert!(!other.ours);
        assert_eq!(other.current.as_deref(), Some("Revide (another copy)"));
        assert!(!describe(PROG_ID.into(), None, None).ours);
        let packaged = describe("AppXSomeOtherApp".into(), None, Some("Notepad".into()));
        assert!(!packaged.ours);
        assert_eq!(packaged.current.as_deref(), Some("Notepad"));
    }
}

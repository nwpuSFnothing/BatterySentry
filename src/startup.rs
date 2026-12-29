//! Current-user Task Scheduler startup. Only migrate our own enabled legacy link.
mod task;
use std::{
    io,
    path::{Path, PathBuf},
    ptr,
};
use task::{Scheduler, TaskStatus};
use windows::{
    Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ,
        },
        UI::Shell::{
            FOLDERID_Startup, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink,
        },
    },
    core::{Interface, PCWSTR},
};
use windows_sys::Win32::System::Registry::*;

const ARGUMENT: &str = "--background";
const LINK: &str = "BatterySentry.lnk";

struct Com;
impl Com {
    fn init() -> io::Result<Self> {
        // SAFETY: an apartment is acquired on this thread and balanced by Drop.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        Ok(Self)
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: all local COM objects have already been released on this thread.
        unsafe { CoUninitialize() };
    }
}

fn legacy_path() -> io::Result<PathBuf> {
    // SAFETY: the returned allocation is copied and freed even on conversion failure.
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Startup, KF_FLAG_DEFAULT, None)?;
        let value = p.to_string();
        CoTaskMemFree(Some(p.0.cast()));
        Ok(PathBuf::from(value.map_err(io::Error::other)?).join(LINK))
    }
}

fn approved() -> bool {
    // SAFETY: fixed, read-only registry value and a bounded output buffer.
    unsafe {
        let mut data = [0u8; 12];
        let mut len = data.len() as u32;
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            crate::win::wide(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\StartupFolder",
            )
            .as_ptr(),
            crate::win::wide(LINK).as_ptr(),
            RRF_RT_REG_BINARY,
            ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut len,
        );
        legacy_enabled(status, &data[..(len as usize).min(data.len())])
    }
}

fn legacy_enabled(status: u32, data: &[u8]) -> bool {
    use windows_sys::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
    };
    // No Explorer override means enabled. Never auto-enable an unknown state.
    matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND)
        || (status == ERROR_SUCCESS && matches!(data.first(), Some(2 | 6)))
}

fn owns_link(path: &Path, exe: &Path) -> io::Result<bool> {
    if !path.try_exists()? {
        return Ok(false);
    }
    // SAFETY: the caller holds an initialized apartment. The link is read only,
    // never resolved or executed, and both output buffers have explicit bounds.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let persist: IPersistFile = link.cast()?;
        persist.Load(
            PCWSTR(crate::win::wide(&path.to_string_lossy()).as_ptr()),
            STGM_READ,
        )?;
        let mut args = [0u16; 256];
        link.GetArguments(&mut args)?;
        let mut target = vec![0u16; 32768];
        link.GetPath(&mut target, ptr::null_mut(), 0)?;
        let text =
            |v: &[u16]| String::from_utf16_lossy(v.split(|c| *c == 0).next().unwrap_or_default());
        Ok(text(&args) == ARGUMENT && Path::new(&text(&target)) == exe)
    }
}

/// Run once in the GUI instance, never from a CLI query or a settings read.
pub fn migrate() -> io::Result<()> {
    let link = legacy_path()?;
    if !link.try_exists()? || !approved() {
        return Ok(());
    }
    let _com = Com::init()?;
    let exe = std::env::current_exe()?;
    if owns_link(&link, &exe)? {
        let scheduler = Scheduler::connect()?;
        let previous = scheduler.status(&exe)?;
        // Only an explicit switch-on in settings may take over another path.
        if matches!(
            previous,
            TaskStatus::Missing | TaskStatus::Current { enabled: true }
        ) {
            enable(&scheduler, &exe, &link, previous)?;
        }
    }
    Ok(())
}

fn enable(scheduler: &Scheduler, exe: &Path, link: &Path, previous: TaskStatus) -> io::Result<()> {
    let active = TaskStatus::Current { enabled: true };
    if previous != active {
        scheduler.register(exe, previous)?;
    }
    if scheduler.status(exe)? != active {
        return Err(io::Error::other("Windows did not enable the sign-in task"));
    }
    if owns_link(link, exe)? {
        std::fs::remove_file(link)?;
    }
    Ok(())
}

pub fn enabled() -> io::Result<bool> {
    let _com = Com::init()?;
    let exe = std::env::current_exe()?;
    match Scheduler::connect()?.status(&exe)? {
        TaskStatus::Current { enabled: true } => Ok(true),
        TaskStatus::OtherInstall => Ok(false),
        _ => Ok(approved() && owns_link(&legacy_path()?, &exe)?),
    }
}

pub fn set_enabled(enabled: bool) -> io::Result<()> {
    let _com = Com::init()?;
    let exe = std::env::current_exe()?;
    let link = legacy_path()?;
    let scheduler = Scheduler::connect()?;
    let previous = scheduler.status(&exe)?;
    let legacy = owns_link(&link, &exe)?;
    if enabled {
        enable(&scheduler, &exe, &link, previous)?;
    } else if previous == (TaskStatus::Current { enabled: true }) || (legacy && approved()) {
        scheduler.remove(&exe)?;
        if legacy {
            std::fs::remove_file(link)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_respects_disabled_and_unreadable_entries() {
        assert!(legacy_enabled(2, &[]));
        assert!(legacy_enabled(0, &[2]));
        assert!(legacy_enabled(0, &[6]));
        for state in [0, 3, 7, 255] {
            assert!(!legacy_enabled(0, &[state]));
        }
        assert!(!legacy_enabled(5, &[2]));
        assert!(!legacy_enabled(0, &[]));
    }

    #[test]
    fn migration_matches_only_the_background_shortcut_for_this_exe() -> io::Result<()> {
        let _com = Com::init()?;
        let path =
            std::env::temp_dir().join(format!("BatterySentry-legacy-{}.lnk", std::process::id()));
        let exe = std::env::current_exe()?;
        // SAFETY: create a temporary shortcut outside Startup in this apartment.
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(PCWSTR(crate::win::wide(&exe.to_string_lossy()).as_ptr()))?;
            let persist: IPersistFile = link.cast()?;
            for arg in ["--once", ARGUMENT] {
                link.SetArguments(PCWSTR(crate::win::wide(arg).as_ptr()))?;
                persist.Save(
                    PCWSTR(crate::win::wide(&path.to_string_lossy()).as_ptr()),
                    true,
                )?;
                assert_eq!(owns_link(&path, &exe)?, arg == ARGUMENT);
                assert!(!owns_link(&path, Path::new(r"C:\other.exe"))?);
            }
        }
        std::fs::remove_file(path)
    }
}

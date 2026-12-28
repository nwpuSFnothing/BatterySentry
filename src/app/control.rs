mod quit;

use super::*;
pub(crate) use quit::request_quit;

/// Ask only the instance running this executable to load its own adjacent directory.
pub fn request_pack_reload() -> io::Result<()> {
    use std::os::windows::ffi::OsStringExt;
    let name = desktop_instance_name()?;
    let mut path = vec![0u16; 32768];
    let mut len = path.len() as u32;
    // SAFETY: UTF-16 inputs and output buffers live through each synchronous call.
    // The remote window receives no pointer, only a fixed command identifier.
    unsafe {
        let host = FindWindowW(wide(CLASS).as_ptr(), wide(&name).as_ptr());
        if host.is_null() {
            return Err(io::Error::other(
                "Start BatterySentry before reloading device packs",
            ));
        }
        let mut pid = 0;
        GetWindowThreadProcessId(host, &mut pid);
        let process = Handle::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))?;
        if QueryFullProcessImageNameW(process.raw(), 0, path.as_mut_ptr(), &mut len) == 0 {
            return Err(error("Identify running BatterySentry"));
        }
        let running = std::ffi::OsString::from_wide(&path[..len as usize]);
        if std::fs::canonicalize(running)? != std::fs::canonicalize(std::env::current_exe()?)? {
            return Err(io::Error::other(
                "A different copy of BatterySentry is running; use that copy to reload",
            ));
        }
        let mut accepted = 0;
        if SendMessageTimeoutW(
            host,
            WM_RELOAD_PACKS,
            0,
            0,
            SMTO_ABORTIFHUNG,
            2000,
            &mut accepted,
        ) == 0
            || accepted != 1
        {
            return Err(io::Error::other(
                "Reload not accepted: instance busy or incompatible",
            ));
        }
    }
    Ok(())
}

pub fn console() {
    // SAFETY: attaching to the parent console has no borrowed pointers.
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
pub fn show_error(message: &str) {
    // SAFETY: both strings are terminated and live for this modal call.
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            wide(message).as_ptr(),
            wide("BatterySentry").as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

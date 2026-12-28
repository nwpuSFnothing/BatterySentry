//! Waits for the verified same-desktop host, not just for its window or mutex to disappear.

use std::{
    ffi::OsString,
    io,
    os::windows::{
        ffi::OsStringExt,
        io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_TIMEOUT, HWND, SetLastError, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    System::Threading::{
        GetExitCodeProcess, OpenMutexW, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, SYNCHRONIZATION_SYNCHRONIZE,
        WaitForSingleObject,
    },
    UI::WindowsAndMessaging::{
        FindWindowW, GetWindowThreadProcessId, SMTO_ABORTIFHUNG, SMTO_BLOCK, SMTO_ERRORONEXIT,
        SendMessageTimeoutW,
    },
};

use crate::{
    app::{CLASS, QUIT_ACCEPTED, WM_QUIT_REQUEST},
    win::{desktop_instance_name, error, wide},
};

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(2);
const ACK_TIMEOUT_MS: u32 = 2_000;
// Must cover frontend reaping plus the worker and taskbar tracker joining.
const EXIT_TIMEOUT_MS: u32 = 10_000;

pub(crate) fn request_quit() -> io::Result<()> {
    let endpoint = DesktopEndpoint::new()?;
    let Some(window) = endpoint.discover()? else {
        return Ok(());
    };
    let process = verify_host(window, &endpoint)?;
    request_exit(window)?;
    wait_for_exit(process.as_handle(), EXIT_TIMEOUT_MS)
}

pub(super) struct DesktopEndpoint {
    class: Vec<u16>,
    instance: Vec<u16>,
}

impl DesktopEndpoint {
    pub(super) fn new() -> io::Result<Self> {
        Ok(Self {
            class: wide(CLASS),
            instance: wide(&desktop_instance_name()?),
        })
    }

    pub(super) fn window(&self) -> HWND {
        // SAFETY: class and instance are NUL-terminated strings owned by self.
        unsafe { FindWindowW(self.class.as_ptr(), self.instance.as_ptr()) }
    }

    pub(super) fn discover(&self) -> io::Result<Option<HWND>> {
        let deadline = Instant::now() + DISCOVERY_TIMEOUT;
        loop {
            let window = self.window();
            if !window.is_null() {
                return Ok(Some(window));
            }
            if !self.instance_present()? {
                return Ok(None);
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "The BatterySentry instance is starting or stopping, but its control window is not available",
                ));
            }
            thread::sleep(Duration::from_millis(25));
        }
    }

    fn instance_present(&self) -> io::Result<bool> {
        // SAFETY: instance is a NUL-terminated name. OpenMutexW returns a newly
        // owned handle, or null with a specific error if the marker is absent.
        let raw = unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, self.instance.as_ptr()) };
        if raw.is_null() {
            let source = io::Error::last_os_error();
            if source.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
                return Ok(false);
            }
            return Err(io::Error::new(
                source.kind(),
                format!("Check BatterySentry instance: {source}"),
            ));
        }
        // SAFETY: OpenMutexW returned an owned handle. Release it immediately so
        // this client cannot keep the host's existence marker alive during discovery.
        drop(unsafe { OwnedHandle::from_raw_handle(raw) });
        Ok(true)
    }
}

pub(super) fn window_pid(window: HWND) -> io::Result<u32> {
    let mut pid = 0;
    // SAFETY: `pid` is a writable out-parameter; no window-owned memory is borrowed.
    if unsafe { GetWindowThreadProcessId(window, &mut pid) } == 0 || pid == 0 {
        return Err(error("Identify the BatterySentry control window"));
    }
    Ok(pid)
}

pub(super) fn verify_host(window: HWND, endpoint: &DesktopEndpoint) -> io::Result<OwnedHandle> {
    let pid = window_pid(window)?;
    // SAFETY: OpenProcess looks up the process by ID and returns a separate owned handle.
    let raw = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    };
    if raw.is_null() {
        return Err(error("Open the BatterySentry control process"));
    }
    // SAFETY: ownership of the non-null process handle is transferred exactly once.
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut path = vec![0u16; 32768];
    let mut len = path.len() as u32;
    // SAFETY: the handle is valid and the UTF-16 buffer has the advertised capacity.
    if unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, path.as_mut_ptr(), &mut len)
    } == 0
    {
        return Err(error("Identify the running BatterySentry executable"));
    }
    let running = OsString::from_wide(&path[..len as usize]);
    if std::fs::canonicalize(running)? != std::fs::canonicalize(std::env::current_exe()?)? {
        return Err(io::Error::other(
            "A different copy of BatterySentry is running; use that copy for this command",
        ));
    }
    // Recheck the named window after opening and inspecting its process. Do not
    // redirect the command to a newly discovered window or process on mismatch.
    if endpoint.window() != window || window_pid(window)? != pid {
        return Err(io::Error::other(
            "The BatterySentry control window changed before the command could be sent",
        ));
    }
    Ok(process)
}

fn request_exit(window: HWND) -> io::Result<()> {
    let mut response = 0;
    // SAFETY: the message has no pointers. Only the caller-local result buffer
    // is borrowed and the synchronous call is bounded by ACK_TIMEOUT_MS.
    let delivered = unsafe {
        SetLastError(0);
        SendMessageTimeoutW(
            window,
            WM_QUIT_REQUEST,
            0,
            0,
            SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            ACK_TIMEOUT_MS,
            &mut response,
        )
    };
    if delivered == 0 {
        let source = io::Error::last_os_error();
        return match source.raw_os_error() {
            Some(0) => Err(io::Error::other(
                "BatterySentry did not acknowledge the exit request",
            )),
            Some(code) if code == ERROR_TIMEOUT as i32 => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "BatterySentry did not acknowledge the exit request in time",
            )),
            _ => Err(io::Error::new(
                source.kind(),
                format!("Request BatterySentry exit: {source}"),
            )),
        };
    }
    if response != QUIT_ACCEPTED as usize {
        return Err(io::Error::other(
            "The running BatterySentry did not accept confirmed exit; it may be busy or an older version",
        ));
    }
    Ok(())
}

fn wait_for_exit(process: BorrowedHandle<'_>, timeout_ms: u32) -> io::Result<()> {
    // SAFETY: the borrowed kernel handle remains valid through the finite wait.
    match unsafe { WaitForSingleObject(process.as_raw_handle(), timeout_ms) } {
        WAIT_OBJECT_0 => {}
        WAIT_TIMEOUT => {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "BatterySentry accepted the exit request but did not exit in time",
            ));
        }
        _ => return Err(error("Wait for BatterySentry to exit")),
    }
    let mut code = 0;
    // SAFETY: the handle remains borrowed and the exit-code storage is writable.
    if unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } == 0 {
        return Err(error("Read BatterySentry's exit code"));
    }
    if code != 0 {
        return Err(io::Error::other(format!(
            "BatterySentry exited abnormally (code {code:#x})"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CreateEventW};

    #[test]
    fn wait_requires_a_signal() -> io::Result<()> {
        // SAFETY: this creates a private, initially unsignaled event with no borrowed arguments.
        let raw = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if raw.is_null() {
            return Err(error("Create wait-test event"));
        }
        // SAFETY: ownership of the newly created event is transferred once.
        let signal = unsafe { OwnedHandle::from_raw_handle(raw) };
        let error =
            wait_for_exit(signal.as_handle(), 2).expect_err("unsignaled handle reported success");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        Ok(())
    }

    const TEST_EXIT_CODE: &str = "BATTERYSENTRY_TEST_QUIT_EXIT_CODE";

    #[test]
    #[ignore = "used only as a helper by the exit-code wait test"]
    fn exit_code_helper() {
        if let Ok(code) = std::env::var(TEST_EXIT_CODE) {
            std::process::exit(
                code.parse()
                    .expect("parent supplies a numeric test exit code"),
            );
        }
    }

    #[test]
    fn only_normal_exit_counts_as_success() -> io::Result<()> {
        for code in ["0", "37"] {
            let mut child = Command::new(std::env::current_exe()?)
                .args([
                    "--ignored",
                    "--exact",
                    "app::control::quit::tests::exit_code_helper",
                ])
                .env(TEST_EXIT_CODE, code)
                .creation_flags(CREATE_NO_WINDOW)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            let result = wait_for_exit(child.as_handle(), 5_000);
            if child.try_wait()?.is_none() {
                child.kill()?;
                child.wait()?;
            }
            if code == "0" {
                result?;
            } else {
                let error = result.expect_err("nonzero process status reported success");
                assert!(
                    error.to_string().contains("0x25"),
                    "unexpected error: {error}"
                );
            }
        }
        Ok(())
    }
}

//! Starts a panel with only its two IPC endpoints and a NUL stderr handle.

use std::{
    fs::OpenOptions,
    io::{self, PipeReader, PipeWriter},
    mem::{MaybeUninit, size_of, size_of_val},
    os::windows::{
        ffi::OsStrExt,
        io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr,
};
use windows_sys::Win32::{
    Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{
        CREATE_NO_WINDOW, CreateProcessW, DeleteProcThreadAttributeList,
        EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, InitializeProcThreadAttributeList,
        LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION,
        STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
        WaitForSingleObject,
    },
};

pub(super) struct PanelProcess(OwnedHandle);

impl PanelProcess {
    pub(super) fn start(exe: &Path) -> io::Result<(Self, PipeWriter, PipeReader)> {
        Self::spawn(exe, "--live")
    }

    // The caller supplies internal argument literals, never user input.
    pub(super) fn spawn(exe: &Path, args: &str) -> io::Result<(Self, PipeWriter, PipeReader)> {
        let path: Vec<u16> = exe.as_os_str().encode_wide().collect();
        if !exe.is_absolute() || path.contains(&0) || path.contains(&u16::from(b'"')) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid panel executable path",
            ));
        }
        let mut command_line = vec![u16::from(b'"')];
        command_line.extend(&path);
        command_line.extend("\" ".encode_utf16());
        command_line.extend(args.encode_utf16());
        command_line.push(0);
        let mut application = path;
        application.push(0);

        // io::pipe creates non-inheritable handles. Duplicate only the client ends.
        let (input, to_panel) = io::pipe()?;
        let (from_panel, output) = io::pipe()?;
        let null = OpenOptions::new().write(true).open(r"\\.\NUL")?;
        let input = inheritable(input.as_handle())?;
        let output = inheritable(output.as_handle())?;
        let stderr = inheritable(null.as_handle())?;
        let handles = [
            input.as_raw_handle(),
            output.as_raw_handle(),
            stderr.as_raw_handle(),
        ];
        let attributes = HandleList::new(&handles)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = handles[0];
        startup.StartupInfo.hStdOutput = handles[1];
        startup.StartupInfo.hStdError = handles[2];
        startup.lpAttributeList = attributes.raw;
        let mut info = PROCESS_INFORMATION::default();
        // SAFETY: both UTF-16 strings are terminated; argv storage is mutable. The
        // extended startup info and all whitelisted handles are live through the call.
        // The process and thread handles in `info` are owned by the caller on success.
        unsafe {
            if CreateProcessW(
                application.as_ptr(),
                command_line.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                1,
                CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
                ptr::null(),
                ptr::null(),
                &startup.StartupInfo,
                &mut info,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let _initial_thread = OwnedHandle::from_raw_handle(info.hThread);
            let child = Self(OwnedHandle::from_raw_handle(info.hProcess));
            Ok((child, to_panel, from_panel))
        }
    }

    pub(super) fn exited(&self) -> io::Result<bool> {
        // SAFETY: the owned process handle stays valid, and a zero timeout does not block.
        match unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub(super) fn terminate(&self) -> io::Result<()> {
        // SAFETY: the handle identifies exactly the child returned by CreateProcessW.
        if unsafe { TerminateProcess(self.0.as_raw_handle(), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

fn inheritable(source: BorrowedHandle<'_>) -> io::Result<OwnedHandle> {
    let mut duplicate = ptr::null_mut();
    // SAFETY: the source is borrowed from this process and the out pointer is writable.
    unsafe {
        let current = GetCurrentProcess();
        if DuplicateHandle(
            current,
            source.as_raw_handle(),
            current,
            &mut duplicate,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedHandle::from_raw_handle(duplicate))
    }
}

struct HandleList<'handles> {
    raw: LPPROC_THREAD_ATTRIBUTE_LIST,
    _storage: Vec<MaybeUninit<usize>>,
    _handles: &'handles [HANDLE],
}

impl<'handles> HandleList<'handles> {
    fn new(handles: &'handles [HANDLE]) -> io::Result<Self> {
        let mut bytes = 0;
        // SAFETY: a null list performs a size query, with `bytes` as its output.
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut bytes) };
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![MaybeUninit::<usize>::uninit(); bytes.div_ceil(size_of::<usize>())];
        let raw = storage.as_mut_ptr().cast();
        // SAFETY: storage is pointer-aligned, at least `bytes` long, and lives in the guard.
        if unsafe { InitializeProcThreadAttributeList(raw, 1, 0, &mut bytes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let list = Self {
            raw,
            _storage: storage,
            _handles: handles,
        };
        // SAFETY: the list is initialized and the handle array outlives the list.
        if unsafe {
            UpdateProcThreadAttribute(
                raw,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                size_of_val(handles),
                ptr::null_mut(),
                ptr::null(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(list)
    }
}

impl Drop for HandleList<'_> {
    fn drop(&mut self) {
        // SAFETY: this guard owns one successful initialization and its live storage.
        unsafe { DeleteProcThreadAttributeList(self.raw) };
    }
}

#[cfg(test)]
pub(super) const HELPER_ARGS: &str = "--ignored --exact app::frontend::process::tests::pipe_helper";

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    #[test]
    #[ignore = "used only as a helper by process launch tests"]
    fn pipe_helper() -> io::Result<()> {
        let mut request = Vec::new();
        io::stdin().read_to_end(&mut request)?;
        if request == b"ping" {
            io::stdout().write_all(b"pipe helper pong")?;
        }
        Ok(())
    }

    #[test]
    fn only_standard_handles_are_inherited_and_pipes_round_trip() -> io::Result<()> {
        let (mut probe_reader, probe_writer) = io::pipe()?;
        let stray = inheritable(probe_writer.as_handle())?;
        let (child, mut input, mut output) =
            PanelProcess::spawn(&std::env::current_exe()?, HELPER_ARGS)?;
        drop((stray, probe_writer));
        let (tx, rx) = mpsc::channel();
        let probe = thread::spawn(move || {
            let _ = tx.send(probe_reader.read(&mut [0]));
        });
        let probe_result = rx.recv_timeout(Duration::from_secs(3));
        let was_alive = !child.exited()?;
        input.write_all(b"ping")?;
        drop(input);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !child.exited()? {
            if Instant::now() >= deadline {
                child.terminate()?;
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "pipe helper did not exit after EOF",
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
        let mut response = String::new();
        output.read_to_string(&mut response)?;
        probe.join().expect("pipe probe thread did not panic");
        assert_eq!(
            probe_result.expect("unrelated inherited writer held the probe pipe open")?,
            0
        );
        assert!(
            was_alive,
            "probe must complete while the child is still alive"
        );
        assert!(
            response.contains("pipe helper pong"),
            "missing child reply: {response}"
        );
        Ok(())
    }
}

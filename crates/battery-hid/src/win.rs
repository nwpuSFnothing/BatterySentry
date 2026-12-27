//! Small Win32 utilities shared by the device layer and native host.
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn error(context: &str) -> io::Error {
    let source = io::Error::last_os_error();
    io::Error::new(source.kind(), format!("{context}: {source}"))
}

#[derive(Debug)]
pub struct Handle(OwnedHandle);

impl Handle {
    /// Takes ownership of a Win32 handle or reports the last OS error.
    ///
    /// # Safety
    /// Unless null or `INVALID_HANDLE_VALUE`, `raw` must be uniquely owned and
    /// suitable for `CloseHandle`.
    pub unsafe fn new(raw: HANDLE) -> io::Result<Self> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            return Err(error("Open Windows handle"));
        }
        // SAFETY: the caller transfers ownership of a valid kernel handle.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(raw) }))
    }

    pub fn raw(&self) -> HANDLE {
        self.0.as_raw_handle()
    }
}

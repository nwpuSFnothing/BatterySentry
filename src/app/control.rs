mod quit;
mod reload;

use super::*;
pub(crate) use quit::request_quit;
pub(crate) use reload::request_pack_reload;
pub(super) use reload::{CliReload, RELOAD_BUSY, RELOAD_UNAVAILABLE};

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

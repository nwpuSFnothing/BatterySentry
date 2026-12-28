//! Same-desktop CLI admission and terminal lookup; no pointers cross window messages.

use super::quit::{DesktopEndpoint, verify_host, window_pid};
use crate::app::{WM_RELOAD_REQUEST, WM_RELOAD_RESULT};
use battery_ipc::{OPERATION_TIMEOUT, Outcome};
use std::{
    io,
    os::windows::io::AsRawHandle,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, LRESULT, WAIT_TIMEOUT},
    System::Threading::{GetProcessId, WaitForSingleObject},
    UI::WindowsAndMessaging::{
        SMTO_ABORTIFHUNG, SMTO_BLOCK, SMTO_ERRORONEXIT, SendMessageTimeoutW,
    },
};

pub(in crate::app) const RELOAD_BUSY: LRESULT = 1;
pub(in crate::app) const RELOAD_UNAVAILABLE: LRESULT = 2;
const FIRST_TICKET: LRESULT = 16;
const PENDING: LRESULT = 1;
const SUCCEEDED: LRESULT = 2;
const INVALID_PACK: LRESULT = 3;
const READ_FAILED: LRESULT = 4;
const UNAVAILABLE: LRESULT = 5;
const CANCELLED: LRESULT = 6;
const KEEP_REPLY: Duration = Duration::from_secs(45);
const QUERY_TIMEOUT: Duration = Duration::from_secs(2);

/// One CLI ticket stays reserved until its result is read or its lease expires.
/// UI requests do not occupy the slot and cannot overwrite a stored result.
#[derive(Default)]
pub(in crate::app) struct CliReload {
    last: LRESULT,
    entry: Option<Entry>,
}

struct Entry {
    ticket: LRESULT,
    expires: Instant,
    outcome: Option<Outcome>,
}

impl CliReload {
    pub(in crate::app) fn has_room(&mut self, now: Instant) -> bool {
        self.expire(now);
        self.entry.is_none()
    }

    pub(in crate::app) fn begin(&mut self, now: Instant) -> LRESULT {
        debug_assert!(
            self.entry.is_none(),
            "CLI ticket must be reserved only in an empty slot"
        );
        let ticket = self.last.saturating_add(1).max(FIRST_TICKET);
        // Never reuse a ticket within this host lifetime, even after reading it.
        assert_ne!(ticket, self.last, "CLI reload ticket sequence exhausted");
        self.last = ticket;
        self.entry = Some(Entry {
            ticket,
            expires: now + KEEP_REPLY,
            outcome: None,
        });
        ticket
    }

    pub(in crate::app) fn complete(&mut self, outcome: Outcome) {
        if let Some(entry) = &mut self.entry {
            entry.outcome.get_or_insert(outcome);
        }
    }

    pub(in crate::app) fn poll(&mut self, ticket: usize, now: Instant) -> LRESULT {
        self.expire(now);
        let Some(entry) = self
            .entry
            .as_ref()
            .filter(|entry| entry.ticket as usize == ticket)
        else {
            return 0;
        };
        let Some(outcome) = entry.outcome else {
            return PENDING;
        };
        self.entry = None;
        match outcome {
            Outcome::Succeeded => SUCCEEDED,
            Outcome::InvalidPack => INVALID_PACK,
            Outcome::ReadFailed => READ_FAILED,
            Outcome::Cancelled => CANCELLED,
            Outcome::Unavailable | Outcome::ScanFailed | Outcome::Superseded => UNAVAILABLE,
        }
    }

    fn expire(&mut self, now: Instant) {
        if self
            .entry
            .as_ref()
            .is_some_and(|entry| now >= entry.expires)
        {
            self.entry = None;
        }
    }
}

pub(crate) fn request_pack_reload() -> io::Result<()> {
    let endpoint = DesktopEndpoint::new()?;
    let Some(window) = endpoint.discover()? else {
        return Err(io::Error::other(
            "Start BatterySentry before reloading device packs",
        ));
    };
    let process = verify_host(window, &endpoint)?;
    // SAFETY: the owned process handle remains valid through every lookup.
    let pid = unsafe { GetProcessId(process.as_raw_handle()) };
    let ticket = match call(window, WM_RELOAD_REQUEST, 0, QUERY_TIMEOUT) {
        Some(response) if response >= FIRST_TICKET as usize => response,
        Some(response) if response == RELOAD_BUSY as usize => {
            return Err(io::Error::other(
                "Reload not accepted: another reload or CLI result is pending",
            ));
        }
        Some(response) if response == RELOAD_UNAVAILABLE as usize => {
            return Err(io::Error::other(
                "Reload not accepted: device worker unavailable",
            ));
        }
        Some(_) => return Err(io::Error::other("Reload not accepted: incompatible host")),
        None => {
            return Err(io::Error::other(
                "Reload outcome unknown: host did not reply to the request",
            ));
        }
    };
    let deadline = Instant::now() + OPERATION_TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Reload outcome unknown: timed out waiting for completion",
            ));
        }
        // SAFETY: wait is nonblocking and the handle pins the originally verified process.
        let alive = unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } == WAIT_TIMEOUT;
        if !alive
            || !matches!(window_pid(window), Ok(owner) if owner == pid)
            || endpoint.window() != window
        {
            return Err(io::Error::other(
                "Reload outcome unknown: original host disconnected",
            ));
        }
        match call(window, WM_RELOAD_RESULT, ticket, left.min(QUERY_TIMEOUT)) {
            Some(response) if response == SUCCEEDED as usize => return Ok(()),
            Some(response) if response == PENDING as usize => {
                thread::sleep(left.min(Duration::from_millis(50)))
            }
            Some(response) if response == INVALID_PACK as usize => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Device packs failed validation; the previous catalog is still active",
                ));
            }
            Some(response) if response == READ_FAILED as usize => {
                return Err(io::Error::other(
                    "Device packs could not be read; the previous catalog is still active",
                ));
            }
            Some(response) if response == UNAVAILABLE as usize => {
                return Err(io::Error::other("Reload failed: device worker unavailable"));
            }
            Some(response) if response == CANCELLED as usize => {
                return Err(io::Error::other(
                    "Reload interrupted by shutdown; check the active catalog before retrying",
                ));
            }
            _ => {
                return Err(io::Error::other(
                    "Reload outcome unknown: host did not provide the matching result",
                ));
            }
        }
    }
}

fn call(window: HWND, message: u32, value: usize, timeout: Duration) -> Option<usize> {
    let mut result = 0;
    // SAFETY: sends only a scalar; the local result storage is valid for the bounded call.
    let delivered = unsafe {
        SendMessageTimeoutW(
            window,
            message,
            value,
            0,
            SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT,
            timeout.as_millis().max(1) as u32,
            &mut result,
        )
    };
    (delivered != 0).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_ticket_reports_pending_and_one_terminal_result() {
        let now = Instant::now();
        let mut slot = CliReload::default();
        assert!(slot.has_room(now));
        let ticket = slot.begin(now) as usize;
        assert!(!slot.has_room(now));
        assert_eq!(slot.poll(ticket + 1, now), 0);
        assert_eq!(slot.poll(ticket, now), PENDING);
        slot.complete(Outcome::InvalidPack);
        slot.complete(Outcome::Succeeded); // a later UI result cannot overwrite this ticket
        assert_eq!(slot.poll(ticket, now), INVALID_PACK);
        assert_eq!(slot.poll(ticket, now), 0);
        assert_ne!(slot.begin(now) as usize, ticket);
    }

    #[test]
    fn unread_reply_is_retained_for_the_client_deadline_then_expires() {
        let now = Instant::now();
        let mut slot = CliReload::default();
        let ticket = slot.begin(now) as usize;
        slot.complete(Outcome::Succeeded);
        assert!(!slot.has_room(now + OPERATION_TIMEOUT));
        assert!(slot.has_room(now + KEEP_REPLY));
        assert_eq!(slot.poll(ticket, now + KEEP_REPLY), 0);
    }
}

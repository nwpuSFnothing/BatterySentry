use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// One-shot shutdown signal shared by a scanner and all its HID collections.
/// The event only wakes waiters; the issuing thread still owns I/O completion.
#[derive(Clone, Debug)]
pub struct Shutdown(Arc<Signal>);

#[derive(Debug)]
struct Signal {
    event: Handle,
    requested: AtomicBool,
}

impl Shutdown {
    pub fn new() -> io::Result<Self> {
        // SAFETY: unnamed, non-inheritable manual-reset event, owned until the last clone drops.
        let event = unsafe { Handle::new(CreateEventW(ptr::null(), 1, 0, ptr::null()))? };
        Ok(Self(Arc::new(Signal {
            event,
            requested: AtomicBool::new(false),
        })))
    }

    pub fn request(&self) -> io::Result<()> {
        self.0.requested.store(true, Ordering::Release);
        // SAFETY: the shared signal keeps the event open for this call.
        if unsafe { SetEvent(self.event()) } == 0 {
            return Err(error("Signal HID shutdown"));
        }
        Ok(())
    }

    pub fn requested(&self) -> bool {
        self.0.requested.load(Ordering::Acquire)
    }

    pub(super) fn event(&self) -> HANDLE {
        self.0.event.raw()
    }

    pub(crate) fn check(signal: Option<&Self>) -> io::Result<()> {
        if signal.is_some_and(Self::requested) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "HID scanner stopping",
            ));
        }
        Ok(())
    }
}

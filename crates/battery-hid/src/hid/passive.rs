//! Native bridge for unsolicited reports. Each collection keeps one pending
//! read with stable storage. No kernel operation borrows a cancellable Future.
use super::*;
use std::{cell::UnsafeCell, sync::Arc};

// Windows limits one wait to 64 handles. Reserve slots for control and shutdown.
const CAPACITY: usize = 64;

#[derive(Clone)]
pub(crate) struct Control(Arc<Handle>);

pub(crate) enum Wake {
    Changed,
    Shutdown,
    Read(usize),
    Rotate(usize),
}

impl Control {
    pub fn new() -> io::Result<Self> {
        // SAFETY: private auto-reset event. The reader drains queued changes after a wake.
        let event = unsafe { Handle::new(CreateEventW(ptr::null(), 0, 0, ptr::null()))? };
        Ok(Self(Arc::new(event)))
    }

    pub fn signal(&self) -> io::Result<()> {
        // SAFETY: this clone keeps the control event alive.
        if unsafe { SetEvent(self.0.raw()) } == 0 {
            return Err(error("Signal HID listener"));
        }
        Ok(())
    }

    pub fn wait<'a>(
        &self,
        reads: impl ExactSizeIterator<Item = &'a PassiveRead>,
    ) -> io::Result<Wake> {
        let mut handles = [ptr::null_mut(); CAPACITY];
        handles[0] = self.0.raw();
        let mut base = 1;
        let mut reads = reads.peekable();
        if let Some(stop) = reads.peek().and_then(|r| r.shutdown.as_ref()) {
            handles[1] = stop.event();
            base = 2;
        }
        let paged = reads.len() > CAPACITY - base;
        let mut count = base;
        for read in reads.take(CAPACITY - base) {
            handles[count] = read.event.raw();
            count += 1;
        }
        // SAFETY: all events are borrowed from live owners on this thread. Only
        // oversized sets need a timed page rotation; reads remain pending.
        let status = unsafe {
            WaitForMultipleObjects(
                count as u32,
                handles.as_ptr(),
                0,
                if paged { 50 } else { INFINITE },
            )
        };
        if status == WAIT_FAILED {
            return Err(error("Wait for HID reports"));
        }
        if status == WAIT_TIMEOUT {
            return Ok(Wake::Rotate(count - base));
        }
        let index = (status - WAIT_OBJECT_0) as usize;
        match index {
            0 => Ok(Wake::Changed),
            1 if base == 2 => Ok(Wake::Shutdown),
            i if i < count => Ok(Wake::Read(i - base)),
            _ => Err(io::Error::other("Unexpected HID wait status")),
        }
    }
}

pub(crate) struct PassiveRead {
    reader: Handle,
    event: Handle,
    shutdown: Option<Shutdown>,
    buffer: Vec<u8>,
    operation: Box<UnsafeCell<OVERLAPPED>>,
    pending: bool,
    immediate: u32,
}

impl PassiveRead {
    pub fn open(i: &Interface) -> io::Result<Self> {
        Shutdown::check(i.shutdown.as_ref())?;
        if i.input_len == 0 {
            return Err(io::Error::other("HID collection has no input report"));
        }
        let reader = open(&i.path, GENERIC_READ, FILE_FLAG_OVERLAPPED)?;
        // SAFETY: owned manual-reset event for this collection only.
        let event = unsafe { Handle::new(CreateEventW(ptr::null(), 1, 0, ptr::null()))? };
        let mut read = Self {
            reader,
            event,
            shutdown: i.shutdown.clone(),
            buffer: vec![0; usize::from(i.input_len)],
            operation: Box::default(),
            pending: false,
            immediate: 0,
        };
        read.submit()?;
        Ok(read)
    }

    pub fn submit(&mut self) -> io::Result<()> {
        if self.pending {
            return Err(io::Error::other("HID read already pending"));
        }
        Shutdown::check(self.shutdown.as_ref())?;
        *self.operation.get_mut() = OVERLAPPED {
            hEvent: self.event.raw(),
            ..Default::default()
        };
        // SAFETY: the Vec allocation is never resized, the boxed OVERLAPPED
        // never moves, and Drop drains any pending request before freeing them.
        unsafe {
            if ResetEvent(self.event.raw()) == 0 {
                return Err(error("Reset HID read event"));
            }
            let mut bytes = 0;
            if ReadFile(
                self.reader.raw(),
                self.buffer.as_mut_ptr(),
                self.buffer.len() as u32,
                &mut bytes,
                self.operation.get(),
            ) != 0
            {
                self.immediate = bytes;
                if SetEvent(self.event.raw()) == 0 {
                    return Err(error("Signal immediate HID report"));
                }
            } else if GetLastError() == ERROR_IO_PENDING {
                self.pending = true;
            } else {
                return Err(error("Start passive HID read"));
            }
        }
        Ok(())
    }

    pub fn cancel(&self) {
        if self.pending {
            // SAFETY: cancellation is scoped to our operation. Its storage is
            // retained until Drop observes completion, even if cancellation races.
            unsafe {
                CancelIoEx(self.reader.raw(), self.operation.get());
            }
        }
    }

    pub fn complete(&mut self) -> io::Result<&[u8]> {
        let mut bytes = self.immediate;
        if self.pending {
            // SAFETY: the operation is live. Wait for its terminal status even if
            // the caller reaches this method before the event is signaled.
            let ok = unsafe {
                GetOverlappedResult(self.reader.raw(), self.operation.get(), &mut bytes, 1)
            };
            self.pending = false;
            if ok == 0 {
                return Err(error("Complete passive HID read"));
            }
        }
        self.buffer
            .get(..bytes as usize)
            .filter(|b| !b.is_empty())
            .ok_or_else(|| io::Error::other("Invalid passive HID report length"))
    }
}

impl Drop for PassiveRead {
    fn drop(&mut self) {
        if self.pending {
            self.cancel();
            // SAFETY: the reader, event and buffers are still owned until this
            // wait returns, even if cancellation was already requested in bulk.
            unsafe {
                let mut bytes = 0;
                GetOverlappedResult(self.reader.raw(), self.operation.get(), &mut bytes, 1);
            }
        }
    }
}

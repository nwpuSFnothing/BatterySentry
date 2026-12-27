use super::*;

#[cfg(test)]
mod tests;

pub struct Transport {
    // One reusable event for both handles: allow moving, never concurrent use.
    _single_owner: std::marker::PhantomData<std::cell::Cell<()>>,
    shutdown: Option<Shutdown>,
    reader: Handle,
    writer: Handle,
    event: Handle,
    input_len: usize,
}
impl Transport {
    /// Uses a descriptor-defined charge percentage, never an arbitrary capacity field.
    pub fn battery_percent(&self, i: &Interface) -> io::Result<Option<u8>> {
        if i.battery_features.is_empty() {
            return Ok(None);
        }
        Shutdown::check(self.shutdown.as_ref())?;
        let handle = open(&i.path, 0, 0)?;
        let descriptor = Descriptor::load(handle.raw())?;
        for usage in &i.battery_features {
            let report = self.get_feature(usage.report_id, usize::from(i.feature_len))?;
            let mut raw = 0;
            // SAFETY: descriptor and report belong to this HID collection and remain alive.
            let status = unsafe {
                HidP_GetUsageValue(
                    HidP_Feature,
                    usage.usage_page,
                    usage.link,
                    usage.usage,
                    &mut raw,
                    descriptor.0,
                    report.as_ptr(),
                    report.len() as u32,
                )
            };
            if status != HIDP_STATUS_SUCCESS {
                continue;
            }
            let value = i64::from(raw);
            let low = i64::from(*usage.range.start());
            let high = i64::from(*usage.range.end());
            if value >= low && value <= high {
                return Ok(Some(
                    (((value - low) * 100 + (high - low) / 2) / (high - low)) as u8,
                ));
            }
        }
        Ok(None)
    }

    /// Input-only collections do not require write access. Feature-only collections may open with access 0.
    pub fn open_collection(i: &Interface) -> io::Result<Self> {
        Shutdown::check(i.shutdown.as_ref())?;
        let reader = open(
            &i.path,
            if i.input_len == 0 { 0 } else { GENERIC_READ },
            FILE_FLAG_OVERLAPPED,
        )
        .or_else(|_| open(&i.path, 0, FILE_FLAG_OVERLAPPED))?;
        let writer = open(&i.path, GENERIC_READ | GENERIC_WRITE, FILE_FLAG_OVERLAPPED)
            .or_else(|_| open(&i.path, 0, FILE_FLAG_OVERLAPPED))?;
        Self::from_handles(reader, writer, usize::from(i.input_len), i.shutdown.clone())
    }

    /// Executes one operation; the existing finish() owns cancellation/completion discipline.
    fn transfer(&self, ioctl: Option<u32>, input: &[u8], output: &mut [u8]) -> io::Result<u32> {
        self.prepare()?;
        let mut overlapped = OVERLAPPED {
            hEvent: self.event.raw(),
            ..Default::default()
        };
        let mut transferred = 0;
        // SAFETY: buffers and OVERLAPPED live through finish, including cancellation.
        // Input and output are distinct allocations. This transport runs sequentially on its owner thread.
        unsafe {
            let completed = match ioctl {
                Some(code) => DeviceIoControl(
                    self.writer.raw(),
                    code,
                    input.as_ptr().cast(),
                    input.len() as u32,
                    if output.is_empty() {
                        ptr::null_mut()
                    } else {
                        output.as_mut_ptr().cast()
                    },
                    output.len() as u32,
                    &mut transferred,
                    &mut overlapped,
                ),
                None => WriteFile(
                    self.writer.raw(),
                    input.as_ptr(),
                    input.len() as u32,
                    &mut transferred,
                    &mut overlapped,
                ),
            };
            if completed != 0 {
                return Ok(transferred);
            }
            if GetLastError() != ERROR_IO_PENDING {
                return Err(error("HID report operation"));
            }
        }
        self.finish(
            self.writer.raw(),
            &mut overlapped,
            Duration::from_millis(500),
        )?
        .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "HID report operation timed out"))
    }
    pub fn write_interrupt(&self, bytes: &[u8]) -> io::Result<()> {
        let written = self.transfer(None, bytes, &mut [])?;
        if written as usize == bytes.len() {
            Ok(())
        } else {
            Err(io::Error::other("Incomplete HID write"))
        }
    }
    pub fn set_feature(&self, bytes: &[u8], length: usize) -> io::Result<()> {
        let mut report = bytes.to_vec();
        report.resize(length.max(bytes.len()), 0);
        // hidclass.h: HID_IN_CTL_CODE(100), METHOD_IN_DIRECT.
        self.transfer(Some((0x0b << 16) | (100 << 2) | 1), &report, &mut [])
            .map(|_| ())
    }
    fn report(&self, function: u32, id: u8, length: usize) -> io::Result<Vec<u8>> {
        if length == 0 || length > 65535 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid HID report length",
            ));
        }
        let mut input = vec![0; length];
        input[0] = id;
        let mut output = input.clone();
        // hidclass.h: HID_OUT_CTL_CODE(function), METHOD_OUT_DIRECT.
        self.transfer(
            Some((0x0b << 16) | (function << 2) | 2),
            &input,
            &mut output,
        )?;
        Ok(output)
    }
    pub fn get_feature(&self, id: u8, length: usize) -> io::Result<Vec<u8>> {
        self.report(100, id, length)
    }
    pub fn get_input(&self, id: u8, length: usize) -> io::Result<Vec<u8>> {
        self.report(104, id, length)
    }

    pub fn open(i: &Interface) -> io::Result<Self> {
        Shutdown::check(i.shutdown.as_ref())?;
        let reader = open(&i.path, GENERIC_READ, FILE_FLAG_OVERLAPPED)?;
        let writer = open(&i.path, GENERIC_READ | GENERIC_WRITE, FILE_FLAG_OVERLAPPED)?;
        Self::from_handles(reader, writer, usize::from(i.input_len), i.shutdown.clone())
    }

    fn from_handles(
        reader: Handle,
        writer: Handle,
        input_len: usize,
        shutdown: Option<Shutdown>,
    ) -> io::Result<Self> {
        // SAFETY: creates an owned manual-reset event for sequential I/O on these handles.
        let event = unsafe { Handle::new(CreateEventW(ptr::null(), 1, 0, ptr::null()))? };
        Ok(Self {
            _single_owner: std::marker::PhantomData,
            shutdown,
            reader,
            writer,
            event,
            input_len,
        })
    }
    fn prepare(&self) -> io::Result<()> {
        Shutdown::check(self.shutdown.as_ref())?;
        // SAFETY: the preceding operation completed before reusing this owned event.
        if unsafe { ResetEvent(self.event.raw()) } == 0 {
            return Err(error("Reset HID event"));
        }
        Ok(())
    }
    fn finish(&self, h: HANDLE, ov: &mut OVERLAPPED, timeout: Duration) -> io::Result<Option<u32>> {
        let handles = [
            self.event.raw(),
            self.shutdown
                .as_ref()
                .map_or(ptr::null_mut(), Shutdown::event),
        ];
        let count = if self.shutdown.is_some() { 2 } else { 1 };
        // SAFETY: the request owns its buffers, event and OVERLAPPED until the
        // blocking completion below. Even ERROR_NOT_FOUND from CancelIoEx can
        // mean completion won the race; never return on cancellation alone.
        unsafe {
            let wait = WaitForMultipleObjects(
                count,
                handles.as_ptr(),
                0,
                timeout.as_millis().clamp(1, u128::from(u32::MAX - 1)) as u32,
            );
            let wait_error = (wait == WAIT_FAILED).then(io::Error::last_os_error);
            let cancelled = wait != WAIT_OBJECT_0 && CancelIoEx(h, ov) != 0;
            let mut bytes = 0;
            let result = if GetOverlappedResult(h, ov, &mut bytes, 1) != 0 {
                Ok(bytes)
            } else {
                Err(io::Error::last_os_error())
            };
            if let Some(err) = wait_error {
                return Err(err);
            }
            Self::completion(wait, cancelled, result)
        }
    }

    fn completion(wait: u32, cancelled: bool, result: io::Result<u32>) -> io::Result<Option<u32>> {
        match result {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if cancelled && e.raw_os_error() == Some(ERROR_OPERATION_ABORTED as i32) => {
                if wait == WAIT_TIMEOUT {
                    Ok(None)
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "HID scanner stopping",
                    ))
                }
            }
            Err(e) => Err(e),
        }
    }
    pub fn read(&self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        if self.input_len == 0 {
            return Ok(None);
        }
        self.prepare()?;
        let mut buffer = vec![0; self.input_len];
        let mut ov = OVERLAPPED {
            hEvent: self.event.raw(),
            ..Default::default()
        };
        let mut count = 0;
        // SAFETY: buffer and OVERLAPPED live until completion or completed cancellation.
        unsafe {
            if ReadFile(
                self.reader.raw(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                &mut count,
                &mut ov,
            ) == 0
            {
                if GetLastError() != ERROR_IO_PENDING {
                    return Err(error("Read HID report"));
                }
                match self.finish(self.reader.raw(), &mut ov, timeout)? {
                    Some(n) => count = n,
                    None => return Ok(None),
                }
            }
        }
        buffer.truncate(count as usize);
        Ok(Some(buffer))
    }
    pub fn write(&self, buffer: &[u8]) -> io::Result<()> {
        self.prepare()?;
        let mut ov = OVERLAPPED {
            hEvent: self.event.raw(),
            ..Default::default()
        };
        let mut count = 0;
        // SAFETY: separate write handle, immutable buffer held until I/O completes.
        unsafe {
            // hidclass.h: HID_IN_CTL_CODE(101), equivalent to HidD_SetOutputReport.
            // These two allow-listed receivers use the control pipe. Unlike the
            // synchronous HidD helper, DeviceIoControl gives us cancellable I/O.
            const IOCTL_HID_SET_OUTPUT_REPORT: u32 = (0x0b << 16) | (101 << 2) | 1;
            if DeviceIoControl(
                self.writer.raw(),
                IOCTL_HID_SET_OUTPUT_REPORT,
                buffer.as_ptr().cast(),
                buffer.len() as u32,
                ptr::null_mut(),
                0,
                &mut count,
                &mut ov,
            ) != 0
            {
                return Ok(());
            }
            let code = GetLastError();
            if code == ERROR_IO_PENDING {
                return self
                    .finish(self.writer.raw(), &mut ov, Duration::from_millis(500))?
                    .map(|_| ())
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::TimedOut, "HID control query timed out")
                    });
            }
            if code != ERROR_INVALID_FUNCTION && code != ERROR_NOT_SUPPORTED {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
        }
        self.write_interrupt(buffer)
    }
    pub fn exchange<T>(
        &self,
        request: &[u8],
        decode: impl Fn(&[u8]) -> Option<T>,
        timeout: Duration,
    ) -> io::Result<Option<T>> {
        for _ in 0..32 {
            if self.read(Duration::from_millis(2))?.is_none() {
                break;
            }
        }
        self.write(request)?;
        self.receive(timeout, decode)
    }

    /// Reads until a matching reply arrives or the shared deadline expires.
    pub fn receive<T>(
        &self,
        timeout: Duration,
        decode: impl Fn(&[u8]) -> Option<T>,
    ) -> io::Result<Option<T>> {
        let deadline = Instant::now() + timeout;
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            if let Some(r) = self.read(remaining)? {
                if let Some(value) = decode(&r) {
                    return Ok(Some(value));
                }
            } else {
                break;
            }
        }
        Ok(None)
    }
}

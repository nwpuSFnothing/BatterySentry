//! Overlapped HID transport. Each request owns its buffers until completed cancellation.
use crate::win::{Handle, error, wide};
use std::{
    io,
    mem::size_of,
    ptr,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Devices::{DeviceAndDriverInstallation::*, HumanInterfaceDevice::*},
        Foundation::*,
        Storage::FileSystem::*,
        System::{IO::*, Threading::*},
    },
    core::GUID,
};
#[derive(Debug, Clone)]
pub struct Interface {
    pub path: String,
    pub vid: u16,
    pub pid: u16,
    pub page: u16,
    pub usage: u16,
    pub input_len: u16,
    pub output_len: u16,
    pub feature_len: u16,
    pub product: String,
    pub battery_features: Vec<BatteryFeature>,
}
#[derive(Debug, Clone)]
pub struct BatteryFeature {
    report_id: u8,
    usage_page: u16,
    usage: u16,
    link: u16,
    range: std::ops::RangeInclusive<i32>,
}
struct Descriptor(PHIDP_PREPARSED_DATA);
impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: exclusively owns the preparsed data returned by HidD_GetPreparsedData.
        unsafe { HidD_FreePreparsedData(self.0) };
    }
}
impl Descriptor {
    fn load(handle: HANDLE) -> io::Result<Self> {
        let mut data = 0;
        // SAFETY: the handle remains open; ownership of the returned allocation moves to Self.
        if unsafe { HidD_GetPreparsedData(handle, &mut data) } {
            Ok(Self(data))
        } else {
            Err(error("Read HID descriptor"))
        }
    }
    fn batteries(&self, count: u16) -> Vec<BatteryFeature> {
        let mut values = vec![HIDP_VALUE_CAPS::default(); usize::from(count)];
        let mut length = count;
        // SAFETY: allocated capacity matches length and self owns a valid descriptor.
        if unsafe { HidP_GetValueCaps(HidP_Feature, values.as_mut_ptr(), &mut length, self.0) }
            != HIDP_STATUS_SUCCESS
        {
            return Vec::new();
        }
        values
            .into_iter()
            .take(usize::from(length))
            .filter_map(|caps| {
                // SAFETY: IsRange selects the initialized union variant.
                let usage = unsafe {
                    if caps.IsRange {
                        caps.Anonymous.Range.UsageMin
                    } else {
                        caps.Anonymous.NotRange.Usage
                    }
                };
                // RemainingCapacity (0x66) is NOT necessarily a percentage; do not normalize it.
                if !matches!(
                    (caps.UsagePage, usage),
                    (6, 0x20) | (0x0d, 0x3b) | (0x85, 0x65)
                ) || caps.LogicalMax <= caps.LogicalMin
                {
                    return None;
                }
                Some(BatteryFeature {
                    report_id: caps.ReportID,
                    usage_page: caps.UsagePage,
                    usage,
                    link: caps.LinkCollection,
                    range: caps.LogicalMin..=caps.LogicalMax,
                })
            })
            .collect()
    }
}
struct DeviceSet(HDEVINFO);
impl Drop for DeviceSet {
    fn drop(&mut self) {
        // SAFETY: uniquely owns this SetupAPI device information set.
        unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}
fn open(path: &str, access: u32, flags: u32) -> io::Result<Handle> {
    // SAFETY: terminated UTF-16 path lives through the call.
    unsafe {
        Handle::new(CreateFileW(
            wide(path).as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            flags,
            ptr::null_mut(),
        ))
    }
}
pub fn enumerate() -> io::Result<Vec<Interface>> {
    enumerate_matching(|_, _| true)
}
pub fn enumerate_matching(accept: impl Fn(u16, u16) -> bool) -> io::Result<Vec<Interface>> {
    // SAFETY: sized output structures and aligned buffers with explicit byte capacities.
    unsafe {
        let mut guid = GUID::from_u128(0);
        HidD_GetHidGuid(&mut guid);
        let set = SetupDiGetClassDevsW(
            &guid,
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if set == -1 {
            return Err(error("Enumerate HID devices"));
        }
        let set = DeviceSet(set);
        let mut out = Vec::new();
        for index in 0.. {
            let mut data = SP_DEVICE_INTERFACE_DATA {
                cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInterfaces(set.0, ptr::null(), &guid, index, &mut data) == 0 {
                if GetLastError() == ERROR_NO_MORE_ITEMS {
                    break;
                }
                return Err(error("Enumerate HID interface"));
            }
            let mut needed = 0;
            SetupDiGetDeviceInterfaceDetailW(
                set.0,
                &data,
                ptr::null_mut(),
                0,
                &mut needed,
                ptr::null_mut(),
            );
            if needed < 6 {
                continue;
            }
            let mut storage = vec![0u64; (needed as usize).div_ceil(8)];
            let detail = storage
                .as_mut_ptr()
                .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
            (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(
                set.0,
                &data,
                detail,
                needed,
                ptr::null_mut(),
                ptr::null_mut(),
            ) == 0
            {
                continue;
            }
            let path_ptr = ptr::addr_of!((*detail).DevicePath).cast::<u16>();
            let capacity = (needed as usize - 4) / 2;
            let chars = std::slice::from_raw_parts(path_ptr, capacity);
            let len = chars.iter().position(|c| *c == 0).unwrap_or(capacity);
            let path = String::from_utf16_lossy(&chars[..len]);
            let hardware = path.to_ascii_lowercase();
            let id = |tag: &str| {
                hardware
                    .find(tag)
                    .and_then(|start| hardware.get(start + tag.len()..start + tag.len() + 4))
                    .and_then(|hex| u16::from_str_radix(hex, 16).ok())
            };
            if let (Some(vid), Some(pid)) = (id("vid_"), id("pid_"))
                && !accept(vid, pid)
            {
                continue;
            }
            if let Ok(iface) = inspect(&path) {
                out.push(iface);
            }
        }
        Ok(out)
    }
}
fn inspect(path: &str) -> io::Result<Interface> {
    let h = open(path, 0, 0)?;
    // SAFETY: valid handle, initialized output structs; preparsed allocation is freed.
    unsafe {
        let mut a = HIDD_ATTRIBUTES {
            Size: size_of::<HIDD_ATTRIBUTES>() as u32,
            ..Default::default()
        };
        if !HidD_GetAttributes(h.raw(), &mut a) {
            return Err(error("HID attributes"));
        }
        let descriptor = Descriptor::load(h.raw())?;
        let mut caps = HIDP_CAPS::default();
        if HidP_GetCaps(descriptor.0, &mut caps) != HIDP_STATUS_SUCCESS {
            return Err(io::Error::other("Invalid HID capabilities"));
        }
        let battery_features = descriptor.batteries(caps.NumberFeatureValueCaps);
        let mut product = [0u16; 256];
        HidD_GetProductString(
            h.raw(),
            product.as_mut_ptr().cast(),
            size_of_val(&product) as u32,
        );
        let len = product
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(product.len());
        Ok(Interface {
            path: path.into(),
            vid: a.VendorID,
            pid: a.ProductID,
            page: caps.UsagePage,
            usage: caps.Usage,
            input_len: caps.InputReportByteLength,
            output_len: caps.OutputReportByteLength,
            feature_len: caps.FeatureReportByteLength,
            product: String::from_utf16_lossy(&product[..len]),
            battery_features,
        })
    }
}
pub struct Transport {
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
        let reader = open(
            &i.path,
            if i.input_len == 0 { 0 } else { GENERIC_READ },
            FILE_FLAG_OVERLAPPED,
        )
        .or_else(|_| open(&i.path, 0, FILE_FLAG_OVERLAPPED))?;
        let writer = open(&i.path, GENERIC_READ | GENERIC_WRITE, FILE_FLAG_OVERLAPPED)
            .or_else(|_| open(&i.path, 0, FILE_FLAG_OVERLAPPED))?;
        Self::from_handles(reader, writer, usize::from(i.input_len))
    }

    /// Executes one operation; the existing finish() owns cancellation/completion discipline.
    fn transfer(&self, ioctl: Option<u32>, input: &[u8], output: &mut [u8]) -> io::Result<u32> {
        let mut overlapped = OVERLAPPED {
            hEvent: self.event.raw(),
            ..Default::default()
        };
        let mut transferred = 0;
        // SAFETY: buffers and OVERLAPPED live through finish, including cancellation.
        // Input and output are distinct allocations. This transport runs sequentially on its owner thread.
        unsafe {
            ResetEvent(self.event.raw());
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
        let reader = open(&i.path, GENERIC_READ, FILE_FLAG_OVERLAPPED)?;
        let writer = open(&i.path, GENERIC_READ | GENERIC_WRITE, FILE_FLAG_OVERLAPPED)?;
        Self::from_handles(reader, writer, usize::from(i.input_len))
    }

    fn from_handles(reader: Handle, writer: Handle, input_len: usize) -> io::Result<Self> {
        // SAFETY: creates an owned manual-reset event for sequential I/O on these handles.
        let event = unsafe { Handle::new(CreateEventW(ptr::null(), 1, 0, ptr::null()))? };
        Ok(Self {
            reader,
            writer,
            event,
            input_len,
        })
    }
    fn finish(&self, h: HANDLE, ov: &mut OVERLAPPED, timeout: Duration) -> io::Result<Option<u32>> {
        // SAFETY: caller keeps buffer and OVERLAPPED alive; cancellation is followed
        // by a completion wait so no kernel operation retains a freed address.
        unsafe {
            let wait = WaitForSingleObject(
                self.event.raw(),
                timeout.as_millis().max(1).min(u128::from(u32::MAX - 1)) as u32,
            );
            let mut count = 0;
            if wait == WAIT_OBJECT_0 {
                if GetOverlappedResult(h, ov, &mut count, 0) != 0 {
                    return Ok(Some(count));
                }
                return Err(error("Complete HID I/O"));
            }
            CancelIoEx(h, ov);
            GetOverlappedResult(h, ov, &mut count, 1);
            if wait == WAIT_TIMEOUT {
                Ok(None)
            } else {
                Err(error("Wait for HID I/O"))
            }
        }
    }
    pub fn read(&self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        if self.input_len == 0 {
            return Ok(None);
        }
        let mut buffer = vec![0; self.input_len];
        let mut ov = OVERLAPPED {
            hEvent: self.event.raw(),
            ..Default::default()
        };
        let mut count = 0;
        // SAFETY: buffer and OVERLAPPED live until completion or completed cancellation.
        unsafe {
            ResetEvent(self.event.raw());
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
        let mut ov = OVERLAPPED {
            hEvent: self.event.raw(),
            ..Default::default()
        };
        let mut count = 0;
        // SAFETY: separate write handle, immutable buffer held until I/O completes.
        unsafe {
            ResetEvent(self.event.raw());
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

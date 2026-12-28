//! Overlapped HID transport. Each request owns its buffers until completed cancellation.
mod enumeration;
pub(crate) mod passive;
mod shutdown;
mod transport;
use crate::win::{Handle, error, wide};
pub use enumeration::{enumerate, enumerate_matching};
pub use shutdown::Shutdown;
use std::{
    io,
    mem::size_of,
    ptr,
    time::{Duration, Instant},
};
pub use transport::Transport;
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
    pub(crate) shutdown: Option<Shutdown>,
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

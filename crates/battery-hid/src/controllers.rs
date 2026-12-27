//! Native XInput replacement. Only enabled in a detected Xbox USB receiver environment.
use crate::{
    hid::Interface,
    model::{BatteryLevel, BatteryValue, Reading},
    win::wide,
};
use std::{mem::size_of, ptr};
use windows_sys::Win32::{Devices::DeviceAndDriverInstallation::*, UI::Input::XboxController::*};

pub fn receiver_present() -> bool {
    struct Set(HDEVINFO);
    impl Drop for Set {
        fn drop(&mut self) {
            // SAFETY: this guard exclusively owns the SetupAPI set.
            unsafe { SetupDiDestroyDeviceInfoList(self.0) };
        }
    }
    // SAFETY: USB enumerator and initialized structures; the guard frees the device set.
    unsafe {
        let set = SetupDiGetClassDevsW(
            ptr::null(),
            wide("USB").as_ptr(),
            ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_ALLCLASSES,
        );
        if set == -1 {
            return false;
        }
        let set = Set(set);
        for index in 0.. {
            let mut info = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInfo(set.0, index, &mut info) == 0 {
                break;
            }
            let mut ids = [0u16; 512];
            if SetupDiGetDeviceRegistryPropertyW(
                set.0,
                &info,
                SPDRP_HARDWAREID,
                ptr::null_mut(),
                ids.as_mut_ptr().cast(),
                size_of_val(&ids) as u32,
                ptr::null_mut(),
            ) == 0
            {
                continue;
            }
            let ids = String::from_utf16_lossy(&ids).to_ascii_lowercase();
            if [
                "vid_045e&pid_02fe",
                "vid_045e&pid_02e6",
                "vid_045e&pid_02f9",
                "vid_045e&pid_0719",
            ]
            .iter()
            .any(|id| ids.contains(id))
            {
                return true;
            }
        }
    }
    false
}
pub fn read(interfaces: &[Interface]) -> Vec<Reading> {
    // XInput does not expose a transport identity. Suppress the ambiguous Microsoft Bluetooth case.
    if interfaces
        .iter()
        .any(|i| i.vid == 0x045e && i.path.to_ascii_lowercase().contains("bth"))
    {
        return Vec::new();
    }
    (0..XUSER_MAX_COUNT)
        .filter_map(|slot| {
            let mut caps = XINPUT_CAPABILITIES::default();
            let mut battery = XINPUT_BATTERY_INFORMATION::default();
            // SAFETY: slot is in the documented range; both output structures are initialized.
            unsafe {
                if XInputGetCapabilities(slot, XINPUT_FLAG_GAMEPAD, &mut caps) != 0
                    || caps.Flags & XINPUT_CAPS_WIRELESS == 0
                    || XInputGetBatteryInformation(slot, BATTERY_DEVTYPE_GAMEPAD, &mut battery) != 0
                {
                    return None;
                }
            }
            if !matches!(
                battery.BatteryType,
                BATTERY_TYPE_ALKALINE | BATTERY_TYPE_NIMH
            ) {
                return None;
            }
            let level = match battery.BatteryLevel {
                BATTERY_LEVEL_EMPTY => BatteryLevel::Empty,
                BATTERY_LEVEL_LOW => BatteryLevel::Low,
                BATTERY_LEVEL_MEDIUM => BatteryLevel::Medium,
                BATTERY_LEVEL_FULL => BatteryLevel::Full,
                _ => return None,
            };
            Some(Reading {
                device_key: format!("xinput:{slot}").into(),
                name: format!("Xbox Controller {}", slot + 1),
                identity: "XInput".into(),
                value: Some(BatteryValue::Level(level)),
                observed_at: None,
                last_known: None,
                detail: crate::model::Detail::LevelOnly,
            })
        })
        .collect()
}

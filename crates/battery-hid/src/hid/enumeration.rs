use super::*;
struct DeviceSet(HDEVINFO);
impl Drop for DeviceSet {
    fn drop(&mut self) {
        // SAFETY: uniquely owns this SetupAPI device information set.
        unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}
pub fn enumerate() -> io::Result<Vec<Interface>> {
    enumerate_matching(None, |_, _| true)
}
pub fn enumerate_matching(
    shutdown: Option<&Shutdown>,
    accept: impl Fn(u16, u16) -> bool,
) -> io::Result<Vec<Interface>> {
    Shutdown::check(shutdown)?;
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
            Shutdown::check(shutdown)?;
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
            if let Ok(iface) = inspect(&path, shutdown) {
                out.push(iface);
            }
        }
        Ok(out)
    }
}
fn inspect(path: &str, shutdown: Option<&Shutdown>) -> io::Result<Interface> {
    Shutdown::check(shutdown)?;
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
            shutdown: shutdown.cloned(),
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

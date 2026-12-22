use super::*;
struct NativeScan {
    bar: RECT,
    explorer: u32,
    own: u32,
    occupied: Vec<Span>,
}
unsafe extern "system" fn collect_native(hwnd: HWND, context: LPARAM) -> i32 {
    // SAFETY: Enum callbacks are synchronous; context points to its live scan record.
    unsafe {
        let s = &mut *(context as *mut NativeScan);
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == s.own {
            return 1;
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r) == 0
            || !intersects(&s.bar, &r)
            || r.bottom - r.top > (s.bar.bottom - s.bar.top) * 2
        {
            return 1;
        }
        let mut class = [0u16; 128];
        let n = GetClassNameW(hwnd, class.as_mut_ptr(), 128);
        let class = String::from_utf16_lossy(&class[..n.max(0) as usize]);
        // Foreign children include LiteMonitor and other taskbar widgets. Shell
        // containers are not occupied in their entirety: UIA measures their buttons.
        if pid != s.explorer
            || matches!(
                class.as_str(),
                "TrayNotifyWnd" | "Start" | "TrayClockWClass" | "TrayShowDesktopButtonWClass"
            )
        {
            s.occupied.push(Span {
                left: r.left,
                right: r.right,
            });
        }
        1
    }
}

pub(super) fn native_occupied(bar: HWND, bounds: RECT, explorer: u32) -> io::Result<Vec<Span>> {
    let mut scan = NativeScan {
        bar: bounds,
        explorer,
        own: std::process::id(),
        occupied: Vec::new(),
    };
    // SAFETY: callbacks are synchronous and receive this live, uniquely borrowed scan.
    unsafe {
        EnumChildWindows(
            bar,
            Some(collect_native),
            (&mut scan as *mut NativeScan) as isize,
        );
        if EnumWindows(
            Some(collect_native),
            (&mut scan as *mut NativeScan) as isize,
        ) == 0
        {
            return Err(crate::win::error("Read taskbar occupants"));
        }
    }
    Ok(scan.occupied)
}

pub fn current_occupied(bar: HWND) -> io::Result<(RECT, Vec<Span>)> {
    let mut bounds = RECT::default();
    let mut explorer = 0;
    // SAFETY: the live taskbar handle is only queried, with bounded output buffers.
    unsafe {
        if GetWindowRect(bar, &mut bounds) == 0 || GetWindowThreadProcessId(bar, &mut explorer) == 0
        {
            return Err(crate::win::error("Read current taskbar geometry"));
        }
    }
    Ok((bounds, native_occupied(bar, bounds, explorer)?))
}

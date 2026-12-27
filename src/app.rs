//! Native taskbar host. The device panel is always a separate egui process.
mod batch;
mod control;
mod frontend;
mod lifecycle;
mod widget;
mod worker;

use crate::{
    config::{Config, INTERVALS},
    model::Reading,
    startup, taskbar,
    taskbar::{renderer::WidgetRenderer, theme::Theme},
    tray,
    win::{Handle, desktop_instance_name, error, wide},
};
use battery_core::refresh::{self, RefreshState};
use battery_ipc::{Packs, ReloadStatus};
pub use control::{console, request_pack_reload, show_error};
pub use lifecycle::run;
use std::{
    cell::RefCell,
    io,
    mem::size_of,
    ptr, thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{Console::*, LibraryLoader::*, Threading::*},
    UI::{
        HiDpi::*,
        Shell::{NIN_SELECT, NINF_KEY},
        WindowsAndMessaging::*,
    },
};
use worker::Worker;

const CLASS: &str = "BatterySentry.Host";
const WM_RESULTS: u32 = WM_APP + 2;
const WM_OPEN: u32 = WM_APP + 3;
const WM_EXIT: u32 = WM_APP + 4;
const WM_RELOAD_PACKS: u32 = WM_APP + 5;
const WM_PACKS: u32 = WM_APP + 6;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;

struct App {
    context: *const RefCell<App>,
    host: HWND,
    frontend: Option<frontend::Session>,
    worker: Option<Worker>,
    packs: Packs,
    readings: Vec<Reading>,
    cfg: Config,
    widget: widget::WidgetState,
    refresh_state: RefreshState,
    taskbar: u32,
    scan_failed: bool,
    tray: Option<tray::TrayIcon>,
}

impl App {
    fn new() -> Self {
        Self {
            context: ptr::null(),
            host: ptr::null_mut(),
            frontend: None,
            worker: None,
            packs: Packs::default(),
            readings: Vec::new(),
            cfg: Config::load(),
            widget: widget::WidgetState::default(),
            refresh_state: RefreshState::default(),
            taskbar: 0,
            scan_failed: false,
            tray: None,
        }
    }

    fn sync_tray(&mut self) {
        if let Some(icon) = &mut self.tray {
            if self.cfg.show_tray_icon {
                if let Err(e) = icon.show() {
                    eprintln!("Tray: {e}");
                }
            } else {
                icon.hide();
            }
        }
    }

    fn request_exit(&self) {
        // SAFETY: fixed, pointer-free message to the host on this thread.
        unsafe {
            PostMessageW(self.host, WM_EXIT, 0, 0);
        }
    }

    fn reload_packs(&mut self) -> bool {
        if self.packs.reload == ReloadStatus::Running {
            return false;
        }
        let queued = self.worker.as_ref().is_some_and(Worker::reload);
        self.packs.reload = if queued {
            ReloadStatus::Running
        } else {
            ReloadStatus::Unavailable
        };
        self.publish_panel();
        queued
    }

    fn pack_results(&mut self) {
        while let Some((reload, result)) =
            self.worker.as_ref().and_then(|w| w.packs.try_recv().ok())
        {
            match result {
                Ok(source) => {
                    self.packs.active = source;
                    if reload {
                        self.packs.reload = ReloadStatus::Succeeded;
                        self.refresh_state.invalidate();
                        self.refresh();
                    }
                }
                Err(e) => {
                    self.packs.reload = match e.kind() {
                        io::ErrorKind::InvalidData => ReloadStatus::InvalidPack,
                        _ => ReloadStatus::ReadFailed,
                    }
                }
            }
            self.publish_panel();
        }
    }

    fn refresh(&mut self) {
        if self.refresh_state.request(|request| {
            self.worker
                .as_ref()
                .is_some_and(|worker| worker.request(request))
        }) {
            self.publish_panel();
        }
    }

    fn results(&mut self) {
        let Some(worker) = &self.worker else { return };
        let Some(batch::Batch { result, complete }) =
            batch::drain(&self.readings, std::iter::from_fn(|| worker.try_result()))
        else {
            return;
        };
        if !complete && result.as_ref().is_ok_and(|values| values == &self.readings) {
            return;
        }
        self.scan_failed = result.is_err();
        let values = result.unwrap_or_default();
        let changed = taskbar::widget::content_changed(&self.readings, &values);
        self.readings = values;
        let follow_up = complete && self.refresh_state.finish();
        self.publish_panel();
        if changed {
            self.invalidate_widget();
        }
        if follow_up {
            self.refresh();
        }
    }
}

fn scale(n: i32, dpi: u32) -> i32 {
    n * dpi as i32 / 96
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: userdata points to the stable RefCell<App> owned by run(). RefCell
    // prevents aliasing when Windows synchronously reenters during window calls.
    unsafe {
        if msg == WM_NCCREATE {
            let create = &*(lp as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        if msg == WM_DESTROY {
            let mut class = [0u16; 64];
            let len = GetClassNameW(hwnd, class.as_mut_ptr(), 64);
            if len > 0 && String::from_utf16_lossy(&class[..len as usize]) == CLASS {
                for timer in [1, 2, 3, 4, 7, frontend::TIMER] {
                    KillTimer(hwnd, timer);
                }
                PostQuitMessage(0);
            }
            return 0;
        }
        let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<App>;
        if state.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        if msg == tray::WM_TRAY && matches!(lp as u32, WM_RBUTTONUP | WM_CONTEXTMENU) {
            // TrackPopupMenu pumps messages, so avoid borrowing state across it.
            let command = tray::context_menu(hwnd);
            if IsWindow(hwnd) != 0
                && let Ok(mut app) = (*state).try_borrow_mut()
            {
                match command {
                    1 => app.open_panel(),
                    2 => app.refresh(),
                    3 => app.request_exit(),
                    4 => app.open_settings(),
                    _ => {}
                }
            }
            return 0;
        }
        let Ok(mut app) = (*state).try_borrow_mut() else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        match msg {
            WM_MOUSEACTIVATE if hwnd == app.widget.window => return MA_NOACTIVATE as isize,
            WM_ERASEBKGND => return 1,
            WM_PAINT if hwnd == app.widget.window => app.paint_widget(hwnd),
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_TIMER
                if hwnd == app.widget.window =>
            {
                app.widget_click(msg, wp)
            }
            WM_RBUTTONUP if hwnd == app.widget.window => app.open_panel(),
            WM_DPICHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE => app.request_layout(),
            taskbar::WM_LAYOUT_DIRTY => {
                app.widget.alignment.reset();
                KillTimer(app.host, 7);
                SetTimer(app.host, 3, 250, None);
            }
            taskbar::WM_LAYOUT => app.apply_layout(),
            frontend::MESSAGE if hwnd == app.host => app.pump_panel(),
            WM_TIMER if hwnd == app.host => match wp {
                frontend::TIMER => app.pump_panel(),
                7 | 3 => {
                    KillTimer(hwnd, wp);
                    app.request_layout();
                }
                4 => {
                    KillTimer(hwnd, wp);
                    if app.widget.retry_pending {
                        app.widget.retry_pending = false;
                        app.request_layout();
                    }
                }
                1 => app.refresh(),
                2 => {
                    KillTimer(hwnd, wp);
                    app.refresh();
                }
                _ => {}
            },
            WM_DEVICECHANGE => {
                SetTimer(app.host, 2, 1000, None);
                app.refresh_state.invalidate();
            }
            WM_POWERBROADCAST if wp == 0x12 || wp == 7 => {
                app.refresh_state.invalidate();
                app.refresh();
                return 1;
            }
            WM_RELOAD_PACKS if hwnd == app.host => return isize::from(app.reload_packs()),
            WM_PACKS if hwnd == app.host => app.pack_results(),
            WM_RESULTS if hwnd == app.host => app.results(),
            WM_OPEN if hwnd == app.host => app.open_panel(),
            tray::WM_TRAY if hwnd == app.host => {
                if matches!(
                    lp as u32,
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK | NIN_SELECT | NIN_KEYSELECT
                ) {
                    app.open_panel();
                }
            }
            WM_EXIT if hwnd == app.host => {
                app.tray.take();
                app.destroy_widget();
                DestroyWindow(hwnd);
            }
            _ if msg == app.taskbar && hwnd == app.host => {
                if let Some(icon) = &mut app.tray {
                    icon.explorer_restarted();
                }
                app.sync_tray();
                app.destroy_widget();
                app.request_layout();
            }
            _ => {
                drop(app);
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
        }
        0
    }
}

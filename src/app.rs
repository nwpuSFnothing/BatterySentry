//! Native message-driven tray and lazily-created borderless panel, in one process.
mod actions;
mod batch;
mod lifecycle;
mod widget;
pub use lifecycle::run;
mod refresh;
mod worker;
use crate::{
    config::{Config, INTERVALS},
    model::Reading,
    panel::{self, Panel},
    startup, taskbar,
    theme::Theme,
    tray,
    ui::types::{Control, Page},
    ui::{self, renderer::Renderer, widget::WidgetRenderer},
    win::{Handle, desktop_instance_name, error, wide},
};
use refresh::RefreshState;
use std::{
    cell::RefCell,
    io,
    mem::size_of,
    ptr, thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::{Console::*, LibraryLoader::*, Threading::*},
    UI::{
        Controls::WM_MOUSELEAVE,
        HiDpi::*,
        Input::KeyboardAndMouse::*,
        Shell::{NIN_SELECT, NINF_KEY},
        WindowsAndMessaging::*,
    },
};
use worker::Worker;

const CLASS: &str = "BatterySentry.Host";
const PANEL_CLASS: &str = "BatterySentry.Panel";
const WM_RESULTS: u32 = WM_APP + 2;
const WM_OPEN: u32 = WM_APP + 3;
const WM_EXIT: u32 = WM_APP + 4;
const WM_RELOAD_PACKS: u32 = WM_APP + 5;
const WM_PACKS: u32 = WM_APP + 6;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;

/// Ask only the instance running this executable to load its own adjacent directory.
pub fn request_pack_reload() -> io::Result<()> {
    use std::os::windows::ffi::OsStringExt;
    let name = desktop_instance_name()?;
    let mut path = vec![0u16; 32768];
    let mut len = path.len() as u32;
    // SAFETY: UTF-16 inputs and output buffers live through each synchronous call.
    // The remote window receives no pointer, only a fixed command identifier.
    unsafe {
        let host = FindWindowW(wide(CLASS).as_ptr(), wide(&name).as_ptr());
        if host.is_null() {
            return Err(io::Error::other(
                "Start BatterySentry before reloading device packs",
            ));
        }
        let mut pid = 0;
        GetWindowThreadProcessId(host, &mut pid);
        let process = Handle::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))?;
        if QueryFullProcessImageNameW(process.raw(), 0, path.as_mut_ptr(), &mut len) == 0 {
            return Err(error("Identify running BatterySentry"));
        }
        let running = std::ffi::OsString::from_wide(&path[..len as usize]);
        if std::fs::canonicalize(running)? != std::fs::canonicalize(std::env::current_exe()?)? {
            return Err(io::Error::other(
                "A different copy of BatterySentry is running; use that copy to reload",
            ));
        }
        let mut accepted = 0;
        if SendMessageTimeoutW(
            host,
            WM_RELOAD_PACKS,
            0,
            0,
            SMTO_ABORTIFHUNG,
            2000,
            &mut accepted,
        ) == 0
            || accepted != 1
        {
            return Err(io::Error::other(
                "Reload not accepted: instance busy or incompatible",
            ));
        }
    }
    Ok(())
}

pub fn console() {
    // SAFETY: attaching to the parent console has no borrowed pointers.
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
pub fn show_error(message: &str) {
    // SAFETY: both strings are terminated and live for this modal call.
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            wide(message).as_ptr(),
            wide("BatterySentry").as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

struct App {
    context: *const RefCell<App>,
    host: HWND,
    panel: HWND,
    worker: Option<Worker>,
    readings: Vec<Reading>,
    cfg: Config,
    saved_cfg: Config,
    renderer: Renderer,
    widget: widget::WidgetState,
    refresh_state: RefreshState,
    last: Option<Instant>,
    startup: bool,
    taskbar: u32,
    dpi: u32,
    ui: Panel,
    scan_error: String,
    tray: Option<tray::TrayIcon>,
}
impl App {
    fn new() -> Self {
        let cfg = Config::load();
        // Read Task Scheduler only when the Settings page is actually displayed.
        let startup = false;
        let mut ui = Panel::new(cfg.window_width, cfg.window_height, startup);
        ui.tray_target = cfg.show_tray_icon;
        ui.tray_switch = if cfg.show_tray_icon { 1.0 } else { 0.0 };
        Self {
            context: ptr::null(),
            host: ptr::null_mut(),
            panel: ptr::null_mut(),
            worker: None,
            readings: Vec::new(),
            cfg,
            saved_cfg: cfg,
            renderer: Renderer::default(),
            widget: widget::WidgetState::default(),
            refresh_state: RefreshState::default(),
            last: None,
            startup,
            taskbar: 0,
            dpi: 96,
            ui,
            scan_error: String::new(),
            tray: None,
        }
    }
    fn reload_packs(&mut self) -> bool {
        if self.ui.reloading {
            return false;
        }
        self.ui.reloading = self.worker.as_ref().is_some_and(Worker::reload);
        if !self.ui.reloading {
            self.ui.pack_status = "Device worker unavailable".into();
        }
        self.invalidate();
        self.ui.reloading
    }
    fn refresh(&mut self) {
        if self.refresh_state.request(|request| {
            self.worker
                .as_ref()
                .is_some_and(|worker| worker.request(request))
        }) {
            self.invalidate();
        }
    }
    fn invalidate(&self) {
        // SAFETY: invalidation only, and all window state belongs to the UI thread.
        unsafe {
            if !self.panel.is_null() {
                InvalidateRect(self.panel, ptr::null(), 0);
            }
        }
    }
    fn results(&mut self) {
        if let Some(worker) = &self.worker
            && let Some(batch::Batch { result, complete }) =
                batch::drain(&self.readings, std::iter::from_fn(|| worker.try_result()))
        {
            if !complete && result.as_ref().is_ok_and(|values| values == &self.readings) {
                return;
            }
            let widget_changed = result.as_ref().map_or(!self.readings.is_empty(), |values| {
                ui::widget::content_changed(&self.readings, values)
            });
            let first = (self.ui.scroll / panel::ROW_HEIGHT) as usize;
            let anchor = self.readings.get(first).map(|r| r.device_key.clone());
            match result {
                Ok(values) => {
                    self.readings = values;
                    self.scan_error.clear();
                    if let Some(key) = anchor
                        && let Some(index) = self.readings.iter().position(|r| r.device_key == key)
                    {
                        self.ui.scroll =
                            index as i32 * panel::ROW_HEIGHT + self.ui.scroll % panel::ROW_HEIGHT;
                    }
                }
                Err(e) => {
                    self.readings.clear();
                    self.scan_error = e.to_string();
                }
            }
            self.ui.clamp_scroll(self.readings.len());
            let follow_up = complete && self.refresh_state.finish();
            if complete {
                self.last = Some(Instant::now());
            }
            self.fit_panel();
            if widget_changed {
                self.invalidate_widget();
            }
            self.invalidate();
            if follow_up {
                self.refresh();
            }
        }
    }
    fn update_panel_size(&mut self) {
        // SAFETY: panel is a live HWND, dimensions are only read on the UI thread.
        unsafe {
            let mut rect = RECT::default();
            if GetClientRect(self.panel, &mut rect) != 0 && rect.right > 0 && rect.bottom > 0 {
                self.ui.width = rect.right * 96 / self.dpi.max(1) as i32;
                self.ui.height = rect.bottom * 96 / self.dpi.max(1) as i32;
                self.ui.clamp_scroll(self.readings.len());
            }
        }
        self.invalidate();
    }
    fn sync_startup(&mut self) {
        match startup::enabled() {
            Ok(enabled) => {
                self.startup = enabled;
                self.ui.switch = if enabled { 1.0 } else { 0.0 };
                self.ui.startup_unavailable = false;
            }
            Err(_) => self.ui.startup_unavailable = true,
        }
    }
    fn show_page(&mut self, page: Page) {
        if page == Page::Settings {
            self.sync_startup();
        }
        self.ui.show_page(page);
        self.fit_panel();
        self.invalidate();
    }
    fn fit_panel(&mut self) {
        if self.cfg.window_size_manual {
            return;
        }
        let count = if self.last.is_none() {
            2
        } else {
            self.readings.len()
        };
        let height = ui::layout::preferred_height(self.ui.page, count);
        if self.panel.is_null() {
            self.cfg.window_height = height;
            self.ui.height = height;
            return;
        }
        // SAFETY: geometry changes stay on the owning thread and within the current monitor.
        unsafe {
            if IsIconic(self.panel) != 0 {
                return;
            }
            let mut rect = RECT::default();
            let mut monitor = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetWindowRect(self.panel, &mut rect) == 0
                || GetMonitorInfoW(
                    MonitorFromWindow(self.panel, MONITOR_DEFAULTTONEAREST),
                    &mut monitor,
                ) == 0
            {
                return;
            }
            let area = monitor.rcWork;
            let h = scale(height, self.dpi).min(area.bottom - area.top);
            if rect.bottom - rect.top != h {
                SetWindowPos(
                    self.panel,
                    ptr::null_mut(),
                    rect.left,
                    rect.top.min(area.bottom - h).max(area.top),
                    rect.right - rect.left,
                    h,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                self.update_panel_size();
            }
        }
        self.cfg.window_width = self.ui.width;
        self.cfg.window_height = self.ui.height;
    }
    fn save_panel_size(&mut self) {
        self.cfg.window_width = self.ui.width.clamp(panel::MIN_WIDTH, 4096);
        self.cfg.window_height = self.ui.height.clamp(panel::MIN_HEIGHT, 4096);
        if let Err(e) = self.cfg.save_if_changed(&mut self.saved_cfg) {
            self.scan_error = format!("Could not save window size: {e}");
        }
    }
    fn update_animation_setting(&mut self) {
        // SAFETY: writes one BOOL to a correctly sized local variable.
        unsafe {
            let mut enabled = 1i32;
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                (&mut enabled as *mut i32).cast(),
                0,
            );
            self.ui.animations = enabled != 0;
        }
    }
    fn animate(&mut self) {
        self.ui.restart_animation();
        if !self.ui.animations {
            self.ui.tick(self.startup);
        }
        // SAFETY: timer targets this panel; it is killed when transitions finish.
        unsafe {
            if self.ui.animations {
                SetTimer(self.panel, panel::ANIMATION_TIMER, 16, None);
            }
        }
        self.invalidate();
    }
    fn hide_panel(&mut self) {
        self.save_panel_size();
        self.ui.hovered = None;
        self.ui.pressed = None;
        self.ui.focused = None;
        self.ui.drag_offset = None;
        self.ui.tick(self.startup);
        // SAFETY: no destruction; close retains the running background application.
        unsafe {
            KillTimer(self.panel, panel::ANIMATION_TIMER);
            KillTimer(self.panel, 6);
            self.renderer.release_target();
            ReleaseCapture();
            ShowWindow(self.panel, SW_HIDE);
        }
    }
    fn open_panel(&mut self) {
        self.ui.show_page(Page::Devices);
        if self.panel.is_null() {
            self.fit_panel();
        }
        // SAFETY: panel allocation and HWND mutations all run on this thread.
        unsafe {
            self.update_animation_setting();
            if self.panel.is_null() {
                let hinst = GetModuleHandleW(ptr::null());
                self.dpi = GetDpiForSystem().max(96);
                let mut area = RECT::default();
                SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0);
                let w = scale(self.cfg.window_width, self.dpi).min(area.right - area.left);
                let h = scale(self.cfg.window_height, self.dpi).min(area.bottom - area.top);
                self.panel = CreateWindowExW(
                    WS_EX_APPWINDOW,
                    wide(PANEL_CLASS).as_ptr(),
                    wide("BatterySentry").as_ptr(),
                    WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX,
                    area.left + (area.right - area.left - w) / 2,
                    area.top + (area.bottom - area.top - h) / 2,
                    w,
                    h,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    hinst,
                    self.context.cast(),
                );
                if self.panel.is_null() {
                    show_error(&error("Create panel").to_string());
                    return;
                }
                let corner = 2i32;
                DwmSetWindowAttribute(
                    self.panel,
                    DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                    (&corner as *const i32).cast(),
                    4,
                );
                let border = Theme::LIGHT.border;
                DwmSetWindowAttribute(
                    self.panel,
                    DWMWA_BORDER_COLOR as u32,
                    (&border as *const u32).cast(),
                    4,
                );
                self.dpi = GetDpiForWindow(self.panel).max(96);
                self.update_panel_size();
            }
            self.ui.switch = if self.startup { 1.0 } else { 0.0 };
            // The first ShowWindow may inherit SW_HIDE from a silent launcher.
            // Consume that startup setting, then explicitly restore the user-requested panel.
            ShowWindow(self.panel, SW_SHOW);
            ShowWindow(self.panel, SW_RESTORE);
            self.fit_panel();
            SetTimer(self.panel, 6, 1000, None);
            SetForegroundWindow(self.panel);
            self.invalidate();
        }
    }
    fn paint(&mut self, hwnd: HWND) {
        let view = ui::View {
            ui: &self.ui,
            readings: &self.readings,
            cfg: &self.cfg,
            busy: self.refresh_state.busy(),
            last: self.last,
            scan_error: &self.scan_error,
            layout_status: &self.widget.status,
        };
        let _ = self.renderer.paint(hwnd, self.dpi, |c| view.paint(c));
    }
}

fn scale(n: i32, dpi: u32) -> i32 {
    n * dpi as i32 / 96
}
unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: userdata points to the stable RefCell<App> owned by run(). RefCell
    // prevents aliasing when Windows synchronously reenters during window calls.
    unsafe {
        if msg == WM_NCCALCSIZE && GetWindowLongPtrW(hwnd, GWL_STYLE) & WS_THICKFRAME as isize != 0
        {
            return 0;
        }
        if msg == WM_NCCREATE {
            let create = &*(lp as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        if msg == WM_DESTROY {
            let mut class = [0u16; 64];
            let len = GetClassNameW(hwnd, class.as_mut_ptr(), 64);
            if len > 0 && String::from_utf16_lossy(&class[..len as usize]) == CLASS {
                KillTimer(hwnd, 1);
                KillTimer(hwnd, 2);
                KillTimer(hwnd, 3);
                KillTimer(hwnd, 4);
                PostQuitMessage(0);
            }
            return 0;
        }
        let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<App>;
        if state.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        if msg == tray::WM_TRAY && matches!(lp as u32, WM_RBUTTONUP | WM_CONTEXTMENU) {
            // TrackPopupMenu pumps messages. Hold no RefCell borrow while it is open,
            // so battery/layout completions and shutdown can still be processed.
            let command = tray::context_menu(hwnd);
            if IsWindow(hwnd) != 0
                && let Ok(mut app) = (*state).try_borrow_mut()
            {
                match command {
                    1 => app.open_panel(),
                    2 => app.refresh(),
                    3 => app.activate_control(Control::Exit),
                    4 => {
                        app.open_panel();
                        app.show_page(Page::Settings);
                        app.invalidate();
                    }
                    _ => {}
                }
            }
            return 0;
        }
        let Ok(mut app) = (*state).try_borrow_mut() else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        match msg {
            WM_NCHITTEST if hwnd == app.panel => {
                let mut p = POINT {
                    x: (lp as u16 as i16) as i32,
                    y: ((lp >> 16) as u16 as i16) as i32,
                };
                ScreenToClient(hwnd, &mut p);
                let x = p.x * 96 / app.dpi as i32;
                let y = p.y * 96 / app.dpi as i32;
                let left = x < 5;
                let right = x >= app.ui.width - 5;
                let top = y < 5;
                let bottom = y >= app.ui.height - 5;
                let hit = match (left, right, top, bottom) {
                    (true, _, true, _) => HTTOPLEFT,
                    (_, true, true, _) => HTTOPRIGHT,
                    (true, _, _, true) => HTBOTTOMLEFT,
                    (_, true, _, true) => HTBOTTOMRIGHT,
                    (true, _, _, _) => HTLEFT,
                    (_, true, _, _) => HTRIGHT,
                    (_, _, true, _) => HTTOP,
                    (_, _, _, true) => HTBOTTOM,
                    _ if y < 64 && x < app.ui.width - 80 => HTCAPTION,
                    _ => HTCLIENT,
                };
                return hit as isize;
            }
            WM_GETMINMAXINFO if hwnd == app.panel => {
                let info = &mut *(lp as *mut MINMAXINFO);
                let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                let mut area = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                GetMonitorInfoW(monitor, &mut area);
                let width = area.rcWork.right - area.rcWork.left;
                let height = area.rcWork.bottom - area.rcWork.top;
                info.ptMinTrackSize = POINT {
                    x: scale(panel::MIN_WIDTH, app.dpi).min(width),
                    y: scale(panel::MIN_HEIGHT, app.dpi).min(height),
                };
                info.ptMaxTrackSize = POINT {
                    x: width,
                    y: height,
                };
                return 0;
            }
            WM_SIZE if hwnd == app.panel => {
                if wp != SIZE_MINIMIZED as usize {
                    app.update_panel_size();
                    if IsWindowVisible(hwnd) != 0 {
                        SetTimer(hwnd, 6, 1000, None);
                    }
                } else {
                    KillTimer(hwnd, panel::ANIMATION_TIMER);
                    KillTimer(hwnd, 6);
                    app.renderer.release_target();
                }
                return 0;
            }
            WM_EXITSIZEMOVE if hwnd == app.panel => {
                app.update_panel_size();
                if app.ui.width != app.cfg.window_width || app.ui.height != app.cfg.window_height {
                    app.cfg.window_size_manual = true;
                }
                app.save_panel_size();
                return 0;
            }
            WM_MOUSEACTIVATE if hwnd == app.widget.window => return MA_NOACTIVATE as isize,
            WM_ERASEBKGND => return 1,
            WM_PAINT if hwnd == app.widget.window => {
                app.paint_widget(hwnd);
                return 0;
            }
            WM_PAINT if hwnd == app.panel => {
                app.paint(hwnd);
                return 0;
            }
            WM_CLOSE if hwnd == app.panel => {
                app.hide_panel();
                return 0;
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_TIMER
                if hwnd == app.widget.window =>
            {
                app.widget_click(msg, wp);
                return 0;
            }
            WM_RBUTTONUP if hwnd == app.widget.window => {
                app.open_panel();
                return 0;
            }
            WM_MOUSEMOVE if hwnd == app.panel => {
                let x = (lp as u16 as i16) as i32 * 96 / app.dpi as i32;
                let y = ((lp >> 16) as u16 as i16) as i32 * 96 / app.dpi as i32;
                app.pointer_move(x, y);
                return 0;
            }
            WM_MOUSELEAVE if hwnd == app.panel => {
                app.ui.hovered = None;
                app.animate();
                return 0;
            }
            WM_LBUTTONDOWN if hwnd == app.panel => {
                let x = (lp as u16 as i16) as i32 * 96 / app.dpi as i32;
                let y = ((lp >> 16) as u16 as i16) as i32 * 96 / app.dpi as i32;
                app.pointer_down(x, y);
                return 0;
            }
            WM_LBUTTONUP if hwnd == app.panel => {
                let x = (lp as u16 as i16) as i32 * 96 / app.dpi as i32;
                let y = ((lp >> 16) as u16 as i16) as i32 * 96 / app.dpi as i32;
                app.pointer_up(x, y);
                return 0;
            }
            WM_CAPTURECHANGED | WM_CANCELMODE if hwnd == app.panel => {
                app.ui.pressed = None;
                app.ui.drag_offset = None;
                app.invalidate();
                return 0;
            }
            WM_KEYDOWN if hwnd == app.panel => {
                app.key(wp);
                return 0;
            }
            WM_MOUSEWHEEL if hwnd == app.panel => {
                let mut p = POINT {
                    x: (lp as u16 as i16) as i32,
                    y: ((lp >> 16) as u16 as i16) as i32,
                };
                ScreenToClient(hwnd, &mut p);
                let y = p.y * 96 / app.dpi as i32;
                if (app.ui.content_top()..app.ui.footer()).contains(&y) {
                    let count = app.readings.len();
                    app.ui.wheel((wp >> 16) as u16 as i16 as i32, count);
                }
                app.invalidate();
                return 0;
            }
            WM_DPICHANGED if hwnd == app.widget.window => {
                app.request_layout();
                return 0;
            }
            WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
                app.request_layout();
                app.update_animation_setting();
                return 0;
            }
            WM_DPICHANGED => {
                app.dpi = (wp & 0xffff) as u32;
                let r = &*(lp as *const RECT);
                SetWindowPos(
                    hwnd,
                    ptr::null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                app.update_panel_size();
                return 0;
            }
            taskbar::WM_LAYOUT_DIRTY => {
                app.widget.alignment.reset();
                KillTimer(app.host, 7);
                SetTimer(app.host, 3, 250, None);
                return 0;
            }
            taskbar::WM_LAYOUT => {
                app.apply_layout();
                return 0;
            }
            WM_TIMER if hwnd == app.panel && wp == 6 => {
                if app.ui.page == Page::Devices && IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0
                {
                    app.invalidate();
                }
                return 0;
            }
            WM_TIMER if hwnd == app.panel && wp == panel::ANIMATION_TIMER => {
                let startup = app.startup;
                if !app.ui.tick(startup) {
                    KillTimer(hwnd, panel::ANIMATION_TIMER);
                }
                app.invalidate();
                return 0;
            }
            WM_TIMER if hwnd == app.host && wp == 7 => {
                KillTimer(hwnd, 7);
                app.request_layout();
                return 0;
            }
            WM_TIMER if hwnd == app.host && wp == 4 => {
                KillTimer(hwnd, 4);
                if app.widget.retry_pending {
                    app.widget.retry_pending = false;
                    if !app.widget.intentionally_hidden && app.widget.failures < 3 {
                        app.widget.failures += 1;
                        if app.widget.failures == 3 {
                            app.open_panel();
                        }
                    }
                    app.request_layout();
                }
                return 0;
            }
            WM_TIMER if hwnd == app.host && wp == 3 => {
                KillTimer(hwnd, wp);
                app.request_layout();
                return 0;
            }
            WM_TIMER if hwnd == app.host => {
                if wp == 2 {
                    KillTimer(hwnd, 2);
                }
                app.refresh();
                return 0;
            }
            WM_DEVICECHANGE => {
                // Debounce hotplug bursts with a one-shot Windows timer.
                SetTimer(app.host, 2, 1000, None);
                app.refresh_state.invalidate();
                return 0;
            }
            WM_POWERBROADCAST if wp == 0x12 || wp == 7 => {
                app.refresh_state.invalidate();
                app.refresh();
                return 1;
            }
            WM_RELOAD_PACKS if hwnd == app.host => return isize::from(app.reload_packs()),
            WM_PACKS if hwnd == app.host => {
                while let Some((reload, result)) =
                    app.worker.as_ref().and_then(|w| w.packs.try_recv().ok())
                {
                    if reload {
                        app.ui.reloading = false;
                    }
                    match result {
                        Ok(status) => {
                            app.ui.pack_status = status;
                            if reload {
                                app.refresh_state.invalidate();
                                app.refresh();
                            }
                        }
                        Err(error) => {
                            app.ui.pack_status =
                                "Reload failed · previous database retained".into();
                            app.invalidate();
                            // MessageBox pumps messages, including pending scan completions.
                            drop(app);
                            show_error(&format!("Device packs were not changed.\n{error}"));
                            return 0;
                        }
                    }
                    app.invalidate();
                }
                return 0;
            }
            WM_RESULTS => {
                app.results();
                return 0;
            }
            WM_OPEN => {
                app.open_panel();
                return 0;
            }
            tray::WM_TRAY if hwnd == app.host => {
                match lp as u32 {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK | NIN_SELECT | NIN_KEYSELECT => {
                        app.open_panel()
                    }
                    _ => {}
                }
                return 0;
            }
            WM_EXIT => {
                if !app.panel.is_null() {
                    app.save_panel_size();
                }
                app.tray.take();
                app.destroy_widget();
                if !app.panel.is_null() {
                    let panel = app.panel;
                    app.panel = ptr::null_mut();
                    app.renderer.release_target();
                    DestroyWindow(panel);
                }
                DestroyWindow(hwnd);
                return 0;
            }
            WM_ACTIVATE if hwnd == app.panel && wp & 0xffff != WA_INACTIVE as usize => {
                if app.ui.page == Page::Settings {
                    app.sync_startup();
                }
                app.invalidate();
            }
            WM_ACTIVATE if hwnd == app.panel => {
                app.ui.hovered = None;
                app.ui.pressed = None;
                app.animate();
            }
            _ => {
                if msg == app.taskbar {
                    if let Some(icon) = &mut app.tray {
                        icon.explorer_restarted();
                    }
                    app.sync_tray();
                    app.destroy_widget();
                    app.request_layout();
                    return 0;
                }
            }
        }
        drop(app);
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

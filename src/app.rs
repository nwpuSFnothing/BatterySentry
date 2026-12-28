//! Native taskbar host. The device panel is always a separate egui process.
mod batch;
mod control;
mod frontend;
mod lifecycle;
mod schedule;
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
use battery_ipc::{Operation, Outcome, Packs, Rejected, ReloadStatus};
pub use control::{console, show_error};
pub(crate) use control::{request_pack_reload, request_quit};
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
use worker::{ActivePacks, PackEvent, ScanId, Source, Worker};

const WM_DUE: u32 = WM_APP + 8;
const WM_QUIT_REQUEST: u32 = WM_APP + 9;
const QUIT_ACCEPTED: LRESULT = 1;
const CLASS: &str = "BatterySentry.Host";
const WM_RESULTS: u32 = WM_APP + 2;
const WM_OPEN: u32 = WM_APP + 3;
const WM_EXIT: u32 = WM_APP + 4;
const WM_RELOAD_REQUEST: u32 = WM_APP + 12;
const WM_RELOAD_RESULT: u32 = WM_APP + 13;
const WM_WORKER_STOPPED: u32 = WM_APP + 14;
const WM_PACKS: u32 = WM_APP + 6;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;

struct App {
    context: *const RefCell<App>,
    host: HWND,
    frontend: Option<frontend::Session>,
    frontend_prompt: Option<std::sync::mpsc::Receiver<bool>>,
    exiting: bool,
    worker: Option<Worker>,
    packs: Packs,
    cli_reload: control::CliReload,
    readings: Vec<Reading>,
    cfg: Config,
    widget: widget::WidgetState,
    refresh_state: RefreshState,
    refresh_deferred: bool,
    last_scan: ScanId,
    active_scan: Option<ScanId>,
    generation: u64,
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
            frontend_prompt: None,
            exiting: false,
            worker: None,
            packs: Packs::default(),
            cli_reload: control::CliReload::default(),
            readings: Vec::new(),
            cfg: Config::load().unwrap_or_else(|e| {
                eprintln!("Settings: {e}; using defaults");
                Config::default()
            }),
            widget: widget::WidgetState::default(),
            refresh_state: RefreshState::default(),
            refresh_deferred: false,
            last_scan: ScanId::default(),
            active_scan: None,
            generation: 0,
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

    fn reload_packs(&mut self) -> Result<(), Rejected> {
        if self.packs.reload == ReloadStatus::Running {
            return Err(Rejected::Busy);
        }
        let queued = !self.exiting && self.worker.as_ref().is_some_and(Worker::reload);
        self.packs.reload = if queued {
            ReloadStatus::Running
        } else {
            ReloadStatus::Unavailable
        };
        self.publish_panel();
        queued.then_some(()).ok_or(Rejected::Unavailable)
    }

    fn reload_from_cli(&mut self, now: Instant) -> LRESULT {
        if !self.cli_reload.has_room(now) {
            return control::RELOAD_BUSY;
        }
        match self.reload_packs() {
            Ok(()) => self.cli_reload.begin(now),
            Err(Rejected::Busy) => control::RELOAD_BUSY,
            Err(_) => control::RELOAD_UNAVAILABLE,
        }
    }

    fn finish_reload(&mut self, outcome: Outcome) {
        self.cli_reload.complete(outcome);
        self.complete_panel_operation(Operation::ReloadPacks, outcome);
    }

    fn pack_results(&mut self) {
        while let Some(event) = self.worker.as_ref().and_then(|w| w.packs.try_recv().ok()) {
            let outcome = match event {
                PackEvent::Initialized(packs) => {
                    self.commit_packs(packs);
                    None
                }
                PackEvent::Reloaded(Ok(packs)) => {
                    self.commit_packs(packs);
                    self.packs.reload = ReloadStatus::Succeeded;
                    self.invalidate_connections();
                    self.refresh_deferred = true;
                    Some(Outcome::Succeeded)
                }
                PackEvent::Reloaded(Err(e)) => {
                    let (status, outcome) = if e.kind() == io::ErrorKind::InvalidData {
                        (ReloadStatus::InvalidPack, Outcome::InvalidPack)
                    } else {
                        (ReloadStatus::ReadFailed, Outcome::ReadFailed)
                    };
                    self.packs.reload = status;
                    Some(outcome)
                }
            };
            if self.refresh_deferred {
                self.refresh();
            }
            self.publish_panel();
            if let Some(outcome) = outcome {
                self.finish_reload(outcome);
            }
        }
    }

    fn commit_packs(&mut self, packs: ActivePacks) {
        self.packs.active = packs.source;
        self.packs.revision = Some(packs.revision);
    }

    fn invalidate_connections(&mut self) {
        // Broadcast device changes do not identify a trustworthy HID path.
        // Fence all old results immediately, before the debounced enumeration.
        self.generation = self.generation.wrapping_add(1);
        let notify = self.refresh_state == RefreshState::Idle || !self.readings.is_empty();
        self.refresh_state.invalidate();
        self.scan_failed = false;
        if !self.readings.is_empty() {
            self.readings.clear();
            self.check_expiry();
            self.invalidate_widget();
        }
        if notify {
            self.publish_panel();
        }
    }

    fn refresh(&mut self) {
        self.queue_refresh();
    }

    fn refresh_from_panel(&mut self) -> Result<(), Rejected> {
        if self.exiting || !self.worker.as_ref().is_some_and(Worker::available) {
            return Err(Rejected::Unavailable);
        }
        if self.active_scan.is_some()
            || self.packs.revision.is_none()
            || self.packs.reload == ReloadStatus::Running
        {
            return Err(Rejected::Busy);
        }
        self.queue_refresh()
            .then_some(())
            .ok_or(Rejected::Unavailable)
    }

    fn queue_refresh(&mut self) -> bool {
        // Don't enqueue a scan behind an uncommitted catalog. Any already
        // admitted scan is ahead of the reload in the worker's FIFO.
        if self.packs.revision.is_none() || self.packs.reload == ReloadStatus::Running {
            self.refresh_deferred = true;
            return false;
        }
        self.refresh_deferred = false;
        if matches!(
            self.refresh_state,
            RefreshState::Dirty | RefreshState::RunningDirty
        ) && let Some(worker) = &self.worker
        {
            worker.schedule.debounce(None);
        }
        let id = self.last_scan.next();
        if self.refresh_state.request(|request| {
            self.worker
                .as_ref()
                .is_some_and(|worker| worker.request(request, id, self.generation))
        }) {
            self.last_scan = id;
            self.active_scan = Some(id);
            self.publish_panel();
            true
        } else {
            false
        }
    }

    fn on_due(&mut self) {
        let Some(worker) = &self.worker else { return };
        let (refresh, expire) = worker.schedule.take_due(self.cfg.interval);
        if expire {
            self.check_expiry();
        }
        if refresh {
            self.refresh();
        }
    }

    fn check_expiry(&mut self) {
        if expire_and_schedule(self.worker.as_ref(), &mut self.readings) {
            self.invalidate_widget();
            self.publish_panel();
        }
    }

    fn results(&mut self) {
        let Some(worker) = &self.worker else { return };
        let Some(batch::Batch { result, complete }) = batch::drain(
            &self.readings,
            self.packs.revision.map(|packs| Source {
                generation: self.generation,
                packs,
            }),
            self.active_scan,
            std::iter::from_fn(|| worker.try_result()),
        ) else {
            return;
        };
        let follow_up = if complete.is_some() {
            self.active_scan = None;
            self.refresh_state.finish()
        } else {
            false
        };
        if let Some(result) = result {
            self.apply_readings(result, complete.is_some());
        } else {
            self.publish_panel();
        }
        if let Some(outcome) = complete {
            self.complete_panel_operation(Operation::Refresh, outcome);
        }
        if follow_up {
            self.refresh();
        }
    }

    fn worker_stopped(&mut self) {
        self.refresh_state = RefreshState::Idle;
        self.refresh_deferred = false;
        self.scan_failed = true;
        if self.active_scan.take().is_some() {
            self.complete_panel_operation(Operation::Refresh, Outcome::Unavailable);
        }
        if self.packs.reload == ReloadStatus::Running {
            self.packs.reload = ReloadStatus::Unavailable;
            self.finish_reload(Outcome::Unavailable);
        }
        self.publish_panel();
    }

    fn apply_readings(&mut self, result: io::Result<Vec<Reading>>, complete: bool) {
        let failed = result.is_err();
        let mut values = result.unwrap_or_default();
        expire_and_schedule(self.worker.as_ref(), &mut values);
        // A new measurement with unchanged content only renews the local timer.
        if !complete && !self.scan_failed && values.len() == self.readings.len() {
            for (old, new) in self.readings.iter_mut().zip(&values) {
                old.observed_at = new.observed_at;
            }
            if values == self.readings {
                return;
            }
        }
        self.scan_failed = failed;
        let changed = taskbar::widget::content_changed(&self.readings, &values);
        self.readings = values;
        self.publish_panel();
        if changed {
            self.invalidate_widget();
        }
    }
}

fn expire_rows(rows: &mut [Reading], now: Instant) -> (bool, Option<Duration>) {
    let mut changed = false;
    for row in rows.iter_mut() {
        changed |= row.expire(now);
    }
    let next = rows.iter().filter_map(Reading::valid_through).min();
    (changed, next.map(|end| end.saturating_duration_since(now)))
}

fn expire_and_schedule(worker: Option<&Worker>, rows: &mut [Reading]) -> bool {
    let now = Instant::now();
    let (changed, next) = expire_rows(rows, now);
    if let Some(worker) = worker {
        // TTL is inclusive; do not immediately wake again at the exact boundary.
        worker
            .schedule
            .expiry(next.map(|delay| now + delay + Duration::from_millis(1)));
    }
    changed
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
                for timer in [3, 4, 7, frontend::TIMER] {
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
        if app.exiting
            && !(hwnd == app.host
                && (matches!(
                    msg,
                    WM_EXIT | WM_QUIT_REQUEST | WM_RELOAD_RESULT | frontend::MESSAGE
                ) || (msg == WM_TIMER && wp == frontend::TIMER)))
        {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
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
            WM_DUE if hwnd == app.host => app.on_due(),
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
                _ => {}
            },
            WM_DEVICECHANGE
                if hwnd == app.host
                    && matches!(
                        wp as u32,
                        DBT_DEVNODES_CHANGED | DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE
                    ) =>
            {
                app.invalidate_connections();
                if let Some(worker) = &app.worker {
                    worker
                        .schedule
                        .debounce(Some(Instant::now() + Duration::from_secs(1)));
                }
            }
            WM_POWERBROADCAST if hwnd == app.host && (wp == 0x12 || wp == 7) => {
                app.invalidate_connections();
                app.refresh();
                return 1;
            }
            WM_RELOAD_REQUEST if hwnd == app.host => return app.reload_from_cli(Instant::now()),
            WM_RELOAD_RESULT if hwnd == app.host => return app.cli_reload.poll(wp, Instant::now()),
            WM_WORKER_STOPPED if hwnd == app.host => app.worker_stopped(),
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
            WM_QUIT_REQUEST if hwnd == app.host => {
                // Acknowledge before processing shutdown; the requester waits on
                // the process handle, not on this reply or the window's lifetime.
                return if app.exiting || PostMessageW(hwnd, WM_EXIT, 0, 0) != 0 {
                    QUIT_ACCEPTED
                } else {
                    0
                };
            }
            WM_EXIT if hwnd == app.host => {
                if !app.exiting {
                    app.exiting = true;
                    app.complete_panel_operation(Operation::Refresh, Outcome::Cancelled);
                    app.finish_reload(Outcome::Cancelled);
                    if let Some(worker) = &app.worker {
                        worker.request_shutdown();
                    }
                    app.tray.take();
                    app.destroy_widget();
                    app.close_panel_for_exit();
                }
                if app.frontend.is_none() {
                    DestroyWindow(hwnd);
                }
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

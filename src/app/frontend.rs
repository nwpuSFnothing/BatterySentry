//! The native host owns the scanner; all main-window interactions use this child session.
use super::*;
use crate::model::{BatteryLevel, BatteryValue, Detail};
use battery_ipc::{Client, Device, Frame, Host, Snapshot, VERSION, Value};
use std::{
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
};

pub(super) const MESSAGE: u32 = WM_APP + 7;
pub(super) const TIMER: usize = 8;

fn report_error(message: String) {
    // A modal dialog must not run a nested message pump while App is borrowed.
    let _ = thread::Builder::new()
        .name("host-error".into())
        .spawn(move || show_error(&message));
}

fn device(row: &Reading) -> Device {
    let cached = row.value.is_none() && row.last_known.is_some() && row.detail != Detail::Expired;
    let reading = match if cached { row.last_known } else { row.value } {
        Some(BatteryValue::Percent(n)) => Value::Percent(n),
        Some(BatteryValue::PercentCharging(n)) => Value::Charging(Some(n)),
        Some(BatteryValue::Charging) => Value::Charging(None),
        Some(BatteryValue::Level(level)) => match level {
            BatteryLevel::Empty => Value::Empty,
            BatteryLevel::Low => Value::Low,
            BatteryLevel::Medium => Value::Medium,
            BatteryLevel::Full => Value::Full,
        },
        None if row.detail == Detail::Expired => Value::Expired,
        None => Value::Unknown,
    };
    Device {
        name: row.name.clone(),
        reading,
        cached,
    }
}

#[derive(PartialEq, Eq)]
enum Phase {
    Starting,
    Running,
    Showing,
    Toggling,
    Closing,
}

pub(super) struct Session {
    child: Child,
    tx: SyncSender<Host>,
    rx: Receiver<Client>,
    phase: Phase,
    reopen: bool,
    settings_pending: bool,
    startup_failed: bool,
    size_save_failed: bool,
    updating: bool,
    dirty: bool,
    deadline: Option<Instant>,
}

impl Session {
    fn spawn(hwnd: HWND, state: Snapshot) -> io::Result<Self> {
        let exe = std::env::current_exe()?.with_file_name("BatterySentry-ui.exe");
        let mut child = Command::new(exe)
            .arg("--live")
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut input = child.stdin.take().expect("piped stdin");
        let mut output = child.stdout.take().expect("piped stdout");
        let (tx, commands) = mpsc::sync_channel::<Host>(8);
        let (events, rx) = mpsc::sync_channel(16);
        let address = hwnd as usize;
        let start = || -> io::Result<()> {
            thread::Builder::new()
                .name("panel-send".into())
                .spawn(move || {
                    if (Host::Start {
                        version: VERSION,
                        state,
                    })
                    .send(&mut input)
                    .is_err()
                    {
                        return;
                    }
                    for msg in commands {
                        if msg.send(&mut input).is_err() {
                            break;
                        }
                    }
                })?;
            thread::Builder::new()
                .name("panel-receive".into())
                .spawn(move || {
                    // The message is only a wakeup. No commands or pointers are accepted
                    // from window messages, and each child gets fresh queues.
                    let wake = || {
                        // SAFETY: PostMessageW takes a numeric HWND, no borrowed payload.
                        unsafe { PostMessageW(address as HWND, MESSAGE, 0, 0) != 0 }
                    };
                    while let Ok(msg) = Client::receive(&mut output) {
                        if events.try_send(msg).is_err() || !wake() {
                            break;
                        }
                    }
                    drop(events);
                    wake();
                })?;
            Ok(())
        };
        if let Err(err) = start() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
        Ok(Self {
            child,
            tx,
            rx,
            phase: Phase::Starting,
            reopen: false,
            settings_pending: false,
            startup_failed: false,
            size_save_failed: false,
            updating: false,
            dirty: false,
            deadline: Some(Instant::now() + Duration::from_secs(10)),
        })
    }

    fn ready(&mut self) {
        self.phase = Phase::Running;
        self.deadline = None;
        self.reopen = false;
        if std::mem::take(&mut self.settings_pending)
            && self.tx.try_send(Host::OpenSettings).is_err()
        {
            self.close();
        }
    }

    fn close(&mut self) {
        if self.phase == Phase::Closing {
            return;
        }
        self.startup_failed = self.phase == Phase::Starting;
        self.reopen |= self.phase == Phase::Showing;
        self.phase = Phase::Closing;
        self.deadline = Some(Instant::now() + Duration::from_secs(2));
        let _ = self.tx.try_send(Host::Close);
    }

    pub(super) fn shutdown(mut self) {
        self.close();
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(15));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl App {
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            devices: self.readings.iter().map(device).collect(),
            // Include the hotplug debounce: an empty list is not yet a discovery result.
            scanning: self.worker.is_some() && self.refresh_state != RefreshState::Idle,
            failed: self.scan_failed,
            interval: self.cfg.interval,
            packs: self.packs,
            window_size: self.cfg.initial_size(),
            size_save_failed: self.frontend.as_ref().is_some_and(|s| s.size_save_failed),
        }
    }

    // One snapshot in flight, plus a dirty bit. No UI means no DTO construction.
    pub(super) fn publish_panel(&mut self) {
        let Some(s) = self.frontend.as_mut() else {
            return;
        };
        if s.phase == Phase::Closing {
            return;
        }
        if s.phase == Phase::Starting || s.updating {
            s.dirty = true;
            return;
        }
        s.updating = true;
        s.dirty = false;
        let tx = s.tx.clone();
        if tx.try_send(Host::Update(self.snapshot())).is_err() {
            self.frontend.as_mut().expect("current session").close();
            self.arm_panel_timer();
        }
    }

    pub(super) fn open_panel(&mut self) {
        self.open_frontend(false);
    }

    pub(super) fn open_settings(&mut self) {
        self.open_panel();
        if let Some(session) = self.frontend.as_mut() {
            session.settings_pending = true;
        }
    }

    fn update_desktop(&mut self, cmd: Client) {
        let result = match cmd {
            Client::SetStartup(enabled) => startup::set_enabled(enabled),
            Client::SetTray(show) => self.set_tray(show),
            _ => Ok(()),
        };
        if let Err(e) = result {
            report_error(format!("Could not update desktop settings: {e}"));
        }
        let settings = Host::Desktop {
            startup: startup::enabled().ok(),
            tray: self.cfg.show_tray_icon,
        };
        if let Some(session) = self.frontend.as_mut()
            && session.tx.try_send(settings).is_err()
        {
            session.close();
        }
    }

    fn set_tray(&mut self, show: bool) -> io::Result<()> {
        if self.cfg.show_tray_icon == show {
            return Ok(());
        }
        let mut next = self.cfg;
        next.show_tray_icon = show;
        if show && let Some(icon) = self.tray.as_mut() {
            icon.show()?;
        }
        let result = next.save_if_changed(&mut self.cfg);
        self.sync_tray();
        result
    }

    pub(super) fn open_frontend(&mut self, toggle: bool) {
        self.check_expiry();
        if let Some(s) = self.frontend.as_mut() {
            match s.phase {
                Phase::Closing | Phase::Toggling => s.reopen = true,
                Phase::Starting | Phase::Showing => {}
                Phase::Running => {
                    s.phase = if toggle {
                        Phase::Toggling
                    } else {
                        Phase::Showing
                    };
                    s.deadline = Some(Instant::now() + Duration::from_secs(3));
                    if s.tx
                        .try_send(if toggle { Host::Toggle } else { Host::Show })
                        .is_err()
                    {
                        s.close();
                    }
                }
            }
        } else {
            match Session::spawn(self.host, self.snapshot()) {
                Ok(s) => self.frontend = Some(s),
                Err(e) => {
                    report_error(format!(
                        "Could not start BatterySentry-ui.exe: {e}\nPlace both executables in the same folder and try again. Taskbar monitoring is still active."
                    ));
                    return;
                }
            }
        }
        self.arm_panel_timer();
    }

    fn arm_panel_timer(&self) {
        // SAFETY: only the host thread controls this private HWND timer.
        unsafe {
            KillTimer(self.host, TIMER);
            if let Some(s) = &self.frontend
                && let Some(end) = s.deadline
            {
                let ms = end
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .max(1) as u32;
                SetTimer(
                    self.host,
                    TIMER,
                    if s.phase == Phase::Closing {
                        ms.min(50)
                    } else {
                        ms
                    },
                    None,
                );
            }
        }
    }

    pub(super) fn pump_panel(&mut self) {
        while let Some(s) = self.frontend.as_mut() {
            let cmd = match s.rx.try_recv() {
                Ok(cmd) => cmd,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    s.close();
                    break;
                }
            };
            match cmd {
                Client::Ready(VERSION) if s.phase == Phase::Starting => {
                    s.ready();
                    if s.dirty {
                        self.publish_panel();
                    }
                }
                Client::Closing => {
                    s.close();
                    s.startup_failed = false;
                }
                _ if s.phase == Phase::Closing => break,
                _ if s.phase == Phase::Starting => s.close(),
                Client::Shown if matches!(s.phase, Phase::Showing | Phase::Toggling) => {
                    s.ready();
                }
                Client::Applied if s.updating => {
                    s.updating = false;
                    if s.dirty {
                        self.publish_panel();
                    }
                }
                Client::Refresh => self.refresh(),
                Client::ReadDesktop | Client::SetTray(_) | Client::SetStartup(_) => {
                    self.update_desktop(cmd)
                }
                Client::SetInterval(seconds) => {
                    if INTERVALS.contains(&seconds) && seconds != self.cfg.interval {
                        let mut next = self.cfg;
                        next.interval = seconds;
                        match next.save_if_changed(&mut self.cfg) {
                            Ok(()) => {
                                // SAFETY: replace the host's existing refresh timer on its owning thread.
                                if unsafe { SetTimer(self.host, 1, seconds * 1000, None) } == 0 {
                                    report_error(error("Restart refresh timer").to_string());
                                }
                            }
                            Err(e) => report_error(format!("Could not save refresh interval: {e}")),
                        }
                    }
                    self.publish_panel();
                }
                Client::SetWindowSize(size) => {
                    let mut candidate = self.cfg;
                    candidate.egui_size = Some(size);
                    s.size_save_failed =
                        !size.valid() || candidate.save_if_changed(&mut self.cfg).is_err();
                    self.publish_panel();
                }
                Client::ReloadPacks => {
                    self.reload_packs();
                }
                Client::ExitApplication => self.request_exit(),
                _ => s.close(),
            }
        }
        if let Some(s) = &mut self.frontend {
            if s.deadline.is_some_and(|end| Instant::now() >= end) {
                if s.phase == Phase::Closing {
                    let _ = s.child.kill();
                    s.deadline = Some(Instant::now() + Duration::from_secs(2));
                } else {
                    s.close();
                }
            }
            if s.phase == Phase::Closing && matches!(s.child.try_wait(), Ok(Some(_))) {
                let reopen = s.reopen;
                let failed = s.startup_failed;
                let settings = s.settings_pending;
                self.frontend = None;
                if failed {
                    report_error("The CPU panel failed to initialize. Check that both executables are from the same build. Taskbar monitoring is still active.".into());
                } else if reopen && settings {
                    self.open_settings();
                } else if reopen {
                    self.open_panel();
                }
            }
        }
        self.arm_panel_timer();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_preserve_cache_and_expiration_without_exporting_identity() {
        let mut row = Reading {
            device_key: "private-path".into(),
            name: "Mouse".into(),
            identity: "serial".into(),
            value: None,
            observed_at: None,
            last_known: Some(BatteryValue::Level(BatteryLevel::Low)),
            detail: Detail::Cached { seconds: 5 },
        };
        assert_eq!(
            device(&row),
            Device {
                name: "Mouse".into(),
                reading: Value::Low,
                cached: true
            }
        );
        row.detail = Detail::Expired;
        assert_eq!(device(&row).reading, Value::Expired);
        assert!(!device(&row).cached);
        row.detail = Detail::Connected;
        row.value = Some(BatteryValue::PercentCharging(0));
        assert_eq!(device(&row).reading, Value::Charging(Some(0)));
        assert!(!device(&row).cached);
    }
}

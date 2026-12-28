//! The native host owns the scanner; all main-window interactions use this child session.
mod process;
mod state;

use super::*;
use crate::model::{BatteryLevel, BatteryValue, Detail};
use battery_ipc::{
    Client, Device, Frame, Host, Operation, OperationReply, Outcome, Rejected, RequestId, Snapshot,
    VERSION, Value,
};
use process::PanelProcess;
use state::{CLOSE_GRACE, Intent, KILL_GRACE, Phase, State};
use std::sync::mpsc::{self, Receiver, SyncSender};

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

#[derive(Default)]
enum Reaping {
    #[default]
    Graceful,
    Terminated,
    Unconfirmed,
}

#[derive(Default)]
struct Operations {
    latest: Option<RequestId>,
    refresh: Option<RequestId>,
    reload: Option<RequestId>,
}

impl Operations {
    fn check(&mut self, id: RequestId, operation: Operation) -> Result<(), Rejected> {
        if self.latest.is_some_and(|latest| id <= latest) {
            return Err(Rejected::InvalidRequest);
        }
        self.latest = Some(id);
        if self.slot(operation).is_some() {
            return Err(Rejected::Busy);
        }
        Ok(())
    }

    fn slot(&mut self, operation: Operation) -> &mut Option<RequestId> {
        match operation {
            Operation::Refresh => &mut self.refresh,
            Operation::ReloadPacks => &mut self.reload,
        }
    }
}

pub(super) struct Session {
    child: PanelProcess,
    tx: Option<SyncSender<Host>>,
    rx: Receiver<Client>,
    state: State,
    reaping: Reaping,
    operations: Operations,
    settings_pending: bool,
    size_save_failed: bool,
    updating: bool,
    dirty: bool,
}

impl Session {
    fn spawn(hwnd: HWND, state: Snapshot) -> io::Result<Self> {
        let exe = std::env::current_exe()?.with_file_name("BatterySentry-ui.exe");
        let (child, mut input, mut output) = PanelProcess::start(&exe)?;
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
                            return;
                        }
                    }
                    // Disconnecting the sender requests Close even if the queue was full.
                    let _ = Host::Close.send(&mut input);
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
        let mut session = Self {
            child,
            tx: Some(tx),
            rx,
            state: State::new(Instant::now()),
            reaping: Reaping::default(),
            operations: Operations::default(),
            settings_pending: false,
            size_save_failed: false,
            updating: false,
            dirty: false,
        };
        if let Err(err) = start() {
            // Keep the child handle until the reaper confirms exit.
            session.close();
            session.state.startup_failed = false;
            report_error(format!(
                "Could not start the panel communication threads: {err}"
            ));
        }
        Ok(session)
    }

    fn send(&mut self, msg: Host) {
        if self.tx.as_ref().is_some_and(|tx| tx.try_send(msg).is_err()) {
            self.close();
        }
    }

    fn ready(&mut self) {
        self.state.acknowledged();
        if std::mem::take(&mut self.settings_pending) {
            self.send(Host::OpenSettings);
        }
    }

    fn close(&mut self) {
        if self.state.close(Instant::now()) {
            self.tx.take();
        }
    }

    fn reaped(&mut self, now: Instant) -> bool {
        if matches!(self.child.exited(), Ok(true)) {
            self.close();
            return true;
        }
        if self.state.phase != Phase::Closing || !self.state.is_due(now) {
            return false;
        }
        match self.reaping {
            Reaping::Graceful => {
                if let Err(err) = self.child.terminate() {
                    if matches!(self.child.exited(), Ok(true)) {
                        return true;
                    }
                    self.recovery_error(format!("Could not end the previous window: {err}"));
                } else {
                    self.reaping = Reaping::Terminated;
                    self.state.deadline = Some(now + KILL_GRACE);
                }
            }
            Reaping::Terminated => {
                self.recovery_error("Could not confirm that the previous window exited.".into())
            }
            Reaping::Unconfirmed => {}
        }
        false
    }

    fn recovery_error(&mut self, message: String) {
        self.reaping = Reaping::Unconfirmed;
        self.state.deadline = None;
        report_error(format!(
            "{message}\nNo replacement window will start until the previous process has exited."
        ));
    }

    pub(super) fn shutdown(mut self) -> io::Result<()> {
        self.close();
        let wait = |child: &PanelProcess, grace| -> io::Result<bool> {
            let until = Instant::now() + grace;
            loop {
                if child.exited()? {
                    return Ok(true);
                }
                if Instant::now() >= until {
                    return Ok(false);
                }
                thread::sleep(Duration::from_millis(15));
            }
        };
        if wait(&self.child, CLOSE_GRACE)? {
            return Ok(());
        }
        if let Err(err) = self.child.terminate() {
            return if self.child.exited()? {
                Ok(())
            } else {
                Err(err)
            };
        }
        if wait(&self.child, KILL_GRACE)? {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Could not confirm that BatterySentry-ui.exe exited",
        ))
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
        if s.state.phase == Phase::Closing {
            return;
        }
        if matches!(s.state.phase, Phase::Starting | Phase::Unresponsive) || s.updating {
            s.dirty = true;
            return;
        }
        s.updating = true;
        s.dirty = false;
        let snapshot = self.snapshot();
        if let Some(s) = &mut self.frontend {
            s.send(Host::Update(snapshot));
            if s.state.phase == Phase::Closing {
                self.arm_panel_timer();
            }
        }
    }

    pub(super) fn open_panel(&mut self) {
        self.open_frontend(Intent::Show);
    }

    pub(super) fn toggle_panel(&mut self) {
        self.open_frontend(Intent::Toggle);
    }

    pub(super) fn open_settings(&mut self) {
        if self.exiting {
            return;
        }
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
        if let Some(session) = self.frontend.as_mut() {
            session.send(settings);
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

    fn open_frontend(&mut self, intent: Intent) {
        if self.exiting {
            return;
        }
        self.check_expiry();
        if let Some(s) = self.frontend.as_mut() {
            // Handle clicks delivered before the reader thread posts its EOF wakeup.
            if matches!(s.child.exited(), Ok(true)) {
                s.close();
            }
            if let Some(intent) = s.state.request(intent, Instant::now()) {
                s.send(match intent {
                    Intent::Show => Host::Show,
                    Intent::Toggle => Host::Toggle,
                });
            }
            if s.state.phase == Phase::Unresponsive {
                self.prompt_panel_restart();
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

    pub(super) fn close_panel_for_exit(&mut self) {
        self.frontend_prompt = None;
        if let Some(s) = &mut self.frontend {
            s.state.reopen = false;
            s.close();
        }
        self.arm_panel_timer();
    }

    fn arm_panel_timer(&self) {
        // SAFETY: only the host thread controls this private HWND timer.
        unsafe {
            KillTimer(self.host, TIMER);
            if let Some(s) = &self.frontend {
                let ms = s.state.deadline.map(|end| {
                    end.saturating_duration_since(Instant::now())
                        .as_millis()
                        .max(1) as u32
                });
                let delay = match s.state.phase {
                    Phase::Closing => Some(ms.map_or(500, |ms| ms.min(50))),
                    _ => ms,
                };
                if let Some(delay) = delay {
                    SetTimer(self.host, TIMER, delay, None);
                }
            }
        }
    }

    fn prompt_panel_restart(&mut self) {
        // A window message only wakes the host; it cannot authorize a restart.
        if self.frontend_prompt.is_some() {
            return;
        }
        let Some(s) = self.frontend.as_mut() else {
            return;
        };
        if s.state.phase != Phase::Unresponsive {
            return;
        }
        let (answer, rx) = mpsc::channel();
        let hwnd = self.host as usize;
        match thread::Builder::new().name("panel-recovery".into()).spawn(move || {
            // SAFETY: the strings outlive the modal call; the host HWND is used
            // only for a pointer-free wakeup, never as an owner of the dialog.
            unsafe {
                let choice = MessageBoxW(
                    ptr::null_mut(),
                    wide("The BatterySentry window is not responding. End it and reopen it?\n\nChoose No to keep waiting. Taskbar monitoring will continue either way.").as_ptr(),
                    wide("BatterySentry — Window not responding").as_ptr(),
                    MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING | MB_SETFOREGROUND,
                );
                let _ = answer.send(choice == IDYES);
                PostMessageW(hwnd as HWND, MESSAGE, 0, 0);
            }
        }) {
            Ok(_) => {
                s.state.prompt_active = true;
                self.frontend_prompt = Some(rx);
            }
            Err(e) => report_error(format!("Could not show the panel recovery prompt: {e}")),
        }
    }

    fn apply_panel_answer(&mut self) {
        let restart = match self.frontend_prompt.as_ref().map(Receiver::try_recv) {
            None | Some(Err(mpsc::TryRecvError::Empty)) => return,
            Some(Err(mpsc::TryRecvError::Disconnected)) => false,
            Some(Ok(restart)) => restart,
        };
        self.frontend_prompt = None;
        if let Some(s) = &mut self.frontend {
            if !restart && s.state.prompt_active {
                s.settings_pending = false;
            }
            if s.state.resolve_prompt(restart) {
                s.close();
            }
        }
    }

    fn run_panel_operation(&mut self, id: RequestId, operation: Operation) {
        let Some(session) = &mut self.frontend else {
            return;
        };
        let admission = session
            .operations
            .check(id, operation)
            .and_then(|()| match operation {
                Operation::Refresh => self.refresh_from_panel(),
                Operation::ReloadPacks => self.reload_packs(),
            });
        if let Some(session) = &mut self.frontend {
            let reply = match admission {
                Ok(()) => {
                    *session.operations.slot(operation) = Some(id);
                    OperationReply::Accepted
                }
                Err(reason) => OperationReply::Rejected(reason),
            };
            session.send(Host::Operation { id, reply });
        }
    }

    pub(super) fn complete_panel_operation(&mut self, operation: Operation, outcome: Outcome) {
        if let Some(session) = &mut self.frontend
            && let Some(id) = session.operations.slot(operation).take()
        {
            session.send(Host::Operation {
                id,
                reply: OperationReply::Completed(outcome),
            });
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
                Client::Ready(VERSION) if s.state.phase == Phase::Starting => {
                    s.ready();
                    if s.dirty {
                        self.publish_panel();
                    }
                }
                Client::Closing => {
                    s.close();
                }
                _ if s.state.phase == Phase::Closing => break,
                _ if s.state.phase == Phase::Starting => s.close(),
                Client::Shown => {
                    if matches!(s.state.phase, Phase::Awaiting(_) | Phase::Unresponsive) {
                        s.ready();
                        if s.dirty {
                            self.publish_panel();
                        }
                    }
                }
                Client::Applied if s.updating => {
                    s.updating = false;
                    if s.dirty {
                        self.publish_panel();
                    }
                }
                Client::Run { id, operation } => self.run_panel_operation(id, operation),
                Client::ReadDesktop | Client::SetTray(_) | Client::SetStartup(_) => {
                    self.update_desktop(cmd)
                }
                Client::SetInterval(seconds) => {
                    if INTERVALS.contains(&seconds) && seconds != self.cfg.interval {
                        let mut next = self.cfg;
                        next.interval = seconds;
                        match next.save_if_changed(&mut self.cfg) {
                            Ok(()) => {
                                if let Some(worker) = &self.worker {
                                    worker.schedule.set_interval(seconds);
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
                Client::ExitApplication => self.request_exit(),
                _ => s.close(),
            }
        }
        let now = Instant::now();
        let mut timed_out = false;
        if let Some(s) = &mut self.frontend {
            if s.state.phase == Phase::Starting && s.state.is_due(now) {
                s.close();
            }
            if s.reaped(now) {
                let reopen = s.state.reopen;
                let failed = s.state.startup_failed;
                let settings = s.settings_pending;
                self.frontend = None;
                if self.exiting {
                    self.request_exit();
                } else if failed {
                    report_error("The CPU panel failed to initialize. Check that both executables are from the same build. Taskbar monitoring is still active.".into());
                }
                if !self.exiting && reopen {
                    if settings {
                        self.open_settings();
                    } else {
                        self.open_panel();
                    }
                }
            } else {
                timed_out = s.state.response_timed_out(now);
            }
        }
        // Drain UI replies and observe process exit before accepting user consent.
        self.apply_panel_answer();
        if timed_out {
            self.prompt_panel_restart();
        }
        self.arm_panel_timer();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_operations_are_session_scoped_and_request_ids_never_replay() {
        use std::num::NonZeroU64;
        let first = RequestId(NonZeroU64::MIN);
        let second = RequestId(first.0.checked_add(1).expect("test second request"));
        let mut session = Operations::default();
        assert_eq!(session.check(first, Operation::Refresh), Ok(()));
        *session.slot(Operation::Refresh) = Some(first);
        assert_eq!(
            session.check(first, Operation::ReloadPacks),
            Err(Rejected::InvalidRequest)
        );
        assert_eq!(
            session.check(second, Operation::Refresh),
            Err(Rejected::Busy)
        );
        assert_eq!(session.slot(Operation::Refresh).take(), Some(first));
        assert_eq!(session.slot(Operation::Refresh).take(), None);
        assert_eq!(
            session.check(second, Operation::Refresh),
            Err(Rejected::InvalidRequest)
        );
        assert_eq!(
            Operations::default().check(first, Operation::ReloadPacks),
            Ok(())
        );
    }

    #[test]
    fn reaper_does_not_release_live_child_and_waits_after_termination() -> io::Result<()> {
        // The helper stays alive until killed or the input pipe closes on scope exit.
        let (child, _input, _output) =
            PanelProcess::spawn(&std::env::current_exe()?, process::HELPER_ARGS)?;
        let (tx, close_request) = mpsc::sync_channel(1);
        let (_events, rx) = mpsc::sync_channel(1);
        let now = Instant::now();
        let mut session = Session {
            child,
            tx: Some(tx),
            rx,
            state: State::new(now),
            reaping: Reaping::default(),
            operations: Operations::default(),
            settings_pending: false,
            size_save_failed: false,
            updating: false,
            dirty: false,
        };
        session.state.acknowledged();
        session.state.reopen = true;
        session.close();
        assert!(matches!(
            close_request.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        assert!(
            !session.reaped(now),
            "an open intent must not release a live child"
        );
        let deadline = session.state.deadline.expect("close schedules a deadline");
        assert!(
            !session.reaped(deadline),
            "requesting termination is not an exit confirmation"
        );
        assert!(matches!(session.reaping, Reaping::Terminated));
        let until = Instant::now() + KILL_GRACE;
        while !session.reaped(deadline) {
            assert!(
                Instant::now() < until,
                "terminated child never signaled exit"
            );
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            session.state.reopen,
            "one open intent survives confirmed exit"
        );
        assert!(session.child.exited()?);
        Ok(())
    }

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

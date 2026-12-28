//! Real Windows child process, synthetic host. Never touches a receiver or user settings.
use battery_ipc::{Client, Device, Frame, Host, Snapshot, VERSION, Value};
use std::{
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

struct Panel(Child);
impl Drop for Panel {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(version: u16) -> (Panel, mpsc::Receiver<Client>) {
    let mut panel = Panel(
        Command::new(env!("CARGO_BIN_EXE_BatterySentry-ui"))
            .arg("--live")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut rx = panel.0.stdout.take().unwrap();
    let (tx, replies) = mpsc::channel();
    thread::spawn(move || {
        while let Ok(msg) = Client::receive(&mut rx) {
            if tx.send(msg).is_err() {
                break;
            }
        }
    });
    Host::Start {
        version,
        state: Snapshot {
            devices: vec![],
            scanning: true,
            failed: false,
            interval: 60,
            packs: Default::default(),
            window_size: None,
            size_save_failed: false,
        },
    }
    .send(panel.0.stdin.as_mut().unwrap())
    .unwrap();
    (panel, replies)
}

fn exited_cleanly(panel: &mut Panel) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = panel.0.try_wait().unwrap() {
            return status.success();
        }
        assert!(Instant::now() < end, "child failed to terminate");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "opens a real window on the interactive Windows desktop"]
fn real_panel_applies_snapshot_restores_and_exits_on_eof_or_close() {
    for eof in [true, false] {
        let (mut panel, replies) = start(VERSION);
        let reply = || replies.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(reply(), Client::Ready(VERSION));
        let input = panel.0.stdin.as_mut().unwrap();
        Host::Update(Snapshot {
            devices: vec![Device {
                name: "无线鼠标".into(),
                reading: Value::Charging(Some(42)),
                cached: false,
            }],
            scanning: false,
            failed: false,
            interval: 120,
            packs: battery_ipc::Packs {
                active: battery_ipc::PackSource::External(3),
                revision: Some(battery_ipc::PackRevision::FIRST),
                reload: battery_ipc::ReloadStatus::Succeeded,
            },
            window_size: None,
            size_save_failed: false,
        })
        .send(&mut *input)
        .unwrap();
        assert_eq!(reply(), Client::Applied);
        Host::Show.send(&mut *input).unwrap();
        assert_eq!(reply(), Client::Shown);
        if eof {
            drop(panel.0.stdin.take());
        } else {
            Host::Close.send(input).unwrap();
        }
        assert!(exited_cleanly(&mut panel));
    }
}

#[test]
#[ignore = "requires a Windows event loop"]
fn normal_window_toggle_requests_close_and_times_out_without_a_host_ack() {
    let (mut panel, replies) = start(VERSION);
    let reply = || replies.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(reply(), Client::Ready(VERSION));
    Host::Toggle.send(panel.0.stdin.as_mut().unwrap()).unwrap();
    assert_eq!(reply(), Client::Closing);
    // Keep stdin open: the host has neither acknowledged nor disconnected.
    assert!(exited_cleanly(&mut panel));
}

#[test]
#[ignore = "opens a real window on the interactive Windows desktop"]
fn tray_settings_request_queries_host_without_changing_startup_or_tray() {
    let (mut panel, replies) = start(VERSION);
    let reply = || replies.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(reply(), Client::Ready(VERSION));
    let input = panel.0.stdin.as_mut().unwrap();
    Host::OpenSettings.send(&mut *input).unwrap();
    assert_eq!(reply(), Client::ReadDesktop);
    Host::Desktop {
        startup: None,
        tray: false,
    }
    .send(&mut *input)
    .unwrap();
    Host::Show.send(&mut *input).unwrap();
    assert_eq!(reply(), Client::Shown);
    Host::Close.send(input).unwrap();
    assert!(exited_cleanly(&mut panel));
}

#[test]
#[ignore = "requires a Windows event loop"]
fn incompatible_start_is_rejected_before_ready() {
    let (mut panel, replies) = start(VERSION + 1);
    assert!(!exited_cleanly(&mut panel));
    assert!(replies.try_recv().is_err());
}

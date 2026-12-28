//! A single-thread Tokio coordinator owns the scanner between jobs. Native
//! enumeration, HID queries, catalog I/O and listener joins stay off that thread.
use super::{WM_PACKS, WM_RESULTS, refresh::Request, schedule::Schedule};
use crate::model::Reading;
use battery_hid::{Scanner, Shutdown};
use battery_ipc::PackSource;
use std::{
    io,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::{
    runtime::Builder,
    sync::{Notify, mpsc as commands},
    task::spawn_blocking,
};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::PostMessageW};

fn pack_source(scanner: &Scanner) -> PackSource {
    match scanner.external_pack_files() {
        None => PackSource::Fallback,
        Some(0) => PackSource::BuiltIn,
        Some(n) => PackSource::External(n),
    }
}

enum Work {
    Scan(Request, u64),
    Reload,
    Stop,
}
pub(super) struct ScanResult {
    pub(super) values: Vec<Reading>,
    pub(super) complete: bool,
}
pub(super) type Event = (u64, io::Result<ScanResult>);

#[derive(Clone)]
struct Publisher {
    address: usize,
    stop: Shutdown,
    results: Sender<Event>,
    packs: Sender<(bool, io::Result<PackSource>)>,
}
impl Publisher {
    fn wake(&self, message: u32) {
        // SAFETY: messages contain no pointers; channels own all payloads.
        unsafe {
            PostMessageW(self.address as HWND, message, 0, 0);
        }
    }
    fn packs(&self, reload: bool, source: io::Result<PackSource>) {
        if !self.stop.requested() && self.packs.send((reload, source)).is_ok() {
            self.wake(WM_PACKS);
        }
    }
    fn result(&self, generation: u64, result: io::Result<ScanResult>) {
        if !self.stop.requested() && self.results.send((generation, result)).is_ok() {
            self.wake(WM_RESULTS);
        }
    }
    fn delta(&self, generation: u64, row: Reading) {
        self.result(
            generation,
            Ok(ScanResult {
                values: vec![row],
                complete: false,
            }),
        );
    }
}

async fn coordinate(mut rx: commands::Receiver<Work>, host: Publisher) -> io::Result<()> {
    let reports = Arc::new(Notify::new());
    let wake = reports.clone();
    let stop = host.stop.clone();
    let mut scanner = spawn_blocking(move || {
        let mut scanner = Scanner::with_shutdown(stop);
        scanner.set_notify(move || wake.notify_one());
        scanner
    })
    .await?;
    host.packs(false, Ok(pack_source(&scanner)));
    // The generation belongs to the enumeration that opened the listeners.
    let mut generation = 0;
    while !host.stop.requested() {
        let work = tokio::select! {
            biased;
            work = rx.recv() => work,
            () = reports.notified() => {
                for row in scanner.pending() {
                    host.delta(generation, row);
                }
                // Frequent reports must not starve the independent deadline task.
                tokio::task::yield_now().await;
                continue;
            }
        };
        if host.stop.requested() {
            break;
        }
        match work {
            None | Some(Work::Stop) => break,
            Some(Work::Reload) => {
                let (next, result) = spawn_blocking(move || {
                    let result = crate::catalog::Catalog::directory()
                        .and_then(|dir| scanner.reload(&dir))
                        .map(|()| pack_source(&scanner));
                    (scanner, result)
                })
                .await?;
                scanner = next;
                host.packs(true, result);
            }
            Some(Work::Scan(request, next)) => {
                let invalidate = request == Request::Rescan || generation != next;
                generation = next;
                let output = host.clone();
                // Move, never share, the scanner. Its scan inbox still delivers
                // passive reports while native query threads are waiting.
                let (returned, result) = spawn_blocking(move || {
                    if invalidate {
                        scanner.invalidate_connections();
                    }
                    let result =
                        scanner
                            .scan_with(|row| output.delta(generation, row))
                            .map(|values| ScanResult {
                                values,
                                complete: true,
                            });
                    (scanner, result)
                })
                .await?;
                scanner = returned;
                host.result(generation, result);
            }
        }
    }
    // Dropping Reports can join a native listener. Do not abandon that join or
    // abort an in-flight blocking task when the Windows host requests shutdown.
    spawn_blocking(move || drop(scanner)).await?;
    Ok(())
}

pub(super) struct Worker {
    shutdown: Shutdown,
    commands: commands::Sender<Work>,
    results: Receiver<Event>,
    pub(super) schedule: Schedule,
    pub(super) packs: Receiver<(bool, io::Result<PackSource>)>,
    join: Option<JoinHandle<()>>,
}
impl Worker {
    pub(super) fn new(hwnd: HWND, interval: u32) -> io::Result<Self> {
        // At most one outstanding scan and one reload are admitted by App.
        // Passive notifications and deadlines never consume command capacity.
        let (commands, rx) = commands::channel(3);
        let (tx, results) = mpsc::channel();
        let (updates, packs) = mpsc::channel();
        let address = hwnd as usize;
        let shutdown = Shutdown::new()?;
        let host = Publisher {
            address,
            stop: shutdown.clone(),
            results: tx,
            packs: updates,
        };
        let (schedule, clock) = Schedule::new(address, interval);
        let runtime = Builder::new_current_thread()
            .enable_time()
            .max_blocking_threads(1)
            .thread_name("battery-native")
            .thread_keep_alive(Duration::from_secs(2))
            .build()?;
        let join = thread::Builder::new()
            .name("battery-coordinator".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let timer = tokio::spawn(clock);
                    if let Err(e) = coordinate(rx, host).await {
                        eprintln!("Battery coordinator: {e}");
                    }
                    timer.abort();
                });
            })?;
        Ok(Self {
            shutdown,
            commands,
            results,
            schedule,
            packs,
            join: Some(join),
        })
    }
    pub(super) fn reload(&self) -> bool {
        self.commands.try_send(Work::Reload).is_ok()
    }
    pub(super) fn request(&self, request: Request, generation: u64) -> bool {
        self.commands
            .try_send(Work::Scan(request, generation))
            .is_ok()
    }
    pub(super) fn try_result(&self) -> Option<Event> {
        self.results.try_recv().ok()
    }
    pub(super) fn request_shutdown(&self) {
        if let Err(err) = self.shutdown.request() {
            eprintln!("HID shutdown: {err}");
        }
        let _ = self.commands.try_send(Work::Stop);
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.request_shutdown();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

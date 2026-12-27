use super::{WM_PACKS, WM_RESULTS, refresh::Request};
use crate::model::Reading;
use battery_ipc::PackSource;

fn pack_source(scanner: &battery_hid::Scanner) -> PackSource {
    match scanner.external_pack_files() {
        None => PackSource::Fallback,
        Some(0) => PackSource::BuiltIn,
        Some(n) => PackSource::External(n),
    }
}
use std::{
    io,
    sync::mpsc::{self, Receiver, Sender},
    thread::{self, JoinHandle},
};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::PostMessageW};

enum Work {
    Scan(Request),
    Reports,
    Reload,
    Stop,
}
pub(super) struct ScanResult {
    pub(super) values: Vec<Reading>,
    pub(super) complete: bool,
}
pub(super) struct Worker {
    commands: Sender<Work>,
    results: Receiver<io::Result<ScanResult>>,
    pub(super) packs: Receiver<(bool, io::Result<PackSource>)>,
    join: Option<JoinHandle<()>>,
}
impl Worker {
    pub(super) fn new(hwnd: HWND) -> io::Result<Self> {
        let (commands, rx) = mpsc::channel();
        let (tx, results) = mpsc::channel();
        let (updates, packs) = mpsc::channel();
        let address = hwnd as usize;
        let wake = commands.clone();
        let join = thread::Builder::new()
            .name("battery-reader".into())
            .spawn(move || {
                let mut scanner = battery_hid::Scanner::new();
                let report_packs = |result, reload: bool| {
                    if updates.send((reload, result)).is_ok() {
                        // SAFETY: the message carries no data; the channel owns the result.
                        unsafe {
                            PostMessageW(address as HWND, WM_PACKS, 0, 0);
                        }
                    }
                };
                report_packs(Ok(pack_source(&scanner)), false);
                scanner.set_notify(move || {
                    let _ = wake.send(Work::Reports);
                });
                let publish = |value| {
                    if tx
                        .send(Ok(ScanResult {
                            values: vec![value],
                            complete: false,
                        }))
                        .is_ok()
                    {
                        // SAFETY: no borrowed data or pointers cross the window message boundary.
                        unsafe {
                            PostMessageW(address as HWND, WM_RESULTS, 0, 0);
                        }
                    }
                };
                while let Ok(work) = rx.recv() {
                    match work {
                        Work::Stop => break,
                        Work::Reload => {
                            let result = crate::catalog::Catalog::directory()
                                .and_then(|dir| scanner.reload(&dir))
                                .map(|()| pack_source(&scanner));
                            report_packs(result, true);
                            continue;
                        }
                        Work::Reports => {
                            for row in scanner.pending() {
                                publish(row);
                            }
                            continue;
                        }
                        Work::Scan(Request::Rescan) => scanner.invalidate_identities(),
                        Work::Scan(Request::Refresh) => {}
                    }
                    let values = scanner.scan_with(publish).map(|values| ScanResult {
                        values,
                        complete: true,
                    });
                    if tx.send(values).is_err() {
                        break;
                    }
                    // SAFETY: no pointer payload is sent. A destroyed HWND simply rejects it.
                    unsafe {
                        PostMessageW(address as HWND, WM_RESULTS, 0, 0);
                    }
                }
            })?;
        Ok(Self {
            commands,
            results,
            packs,
            join: Some(join),
        })
    }
    pub(super) fn reload(&self) -> bool {
        self.commands.send(Work::Reload).is_ok()
    }
    pub(super) fn request(&self, request: Request) -> bool {
        self.commands.send(Work::Scan(request)).is_ok()
    }

    pub(super) fn try_result(&self) -> Option<io::Result<ScanResult>> {
        self.results.try_recv().ok()
    }

    pub(super) fn shutdown(mut self) {
        let _ = self.commands.send(Work::Stop);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.commands.send(Work::Stop);
    }
}

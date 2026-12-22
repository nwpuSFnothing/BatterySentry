use super::{WM_RESULTS, refresh::Request};
use crate::{drivers, model::Reading};
use std::{
    io,
    sync::mpsc::{self, Receiver, Sender},
    thread::{self, JoinHandle},
    time::Instant,
};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::PostMessageW};

enum Work {
    Scan(Request),
    Reports,
    Stop,
}
pub(super) struct ScanResult {
    pub(super) values: Vec<Reading>,
    pub(super) complete: bool,
}
pub(super) struct Worker {
    commands: Sender<Work>,
    results: Receiver<io::Result<ScanResult>>,
    join: Option<JoinHandle<()>>,
}
impl Worker {
    pub(super) fn new(hwnd: HWND) -> io::Result<Self> {
        let (commands, rx) = mpsc::channel();
        let (tx, results) = mpsc::channel();
        let address = hwnd as usize;
        let wake = commands.clone();
        let join = thread::Builder::new()
            .name("battery-reader".into())
            .spawn(move || {
                let mut cache = drivers::ReadingCache::default();
                let mut scanner = crate::scan::Scanner::default();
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
                        Work::Reports => {
                            for row in scanner.pending() {
                                publish(row);
                            }
                            continue;
                        }
                        Work::Scan(Request::Rescan) => scanner.invalidate_identities(),
                        Work::Scan(Request::Refresh) => {}
                    }
                    let values = scanner
                        .scan_with(|mut value| {
                            cache.update(&mut value, Instant::now());
                            publish(value);
                        })
                        .map(|mut values| {
                            cache.apply(&mut values, Instant::now());
                            ScanResult {
                                values,
                                complete: true,
                            }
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
            join: Some(join),
        })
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

//! A single-thread Tokio coordinator owns the scanner between jobs. Native
//! enumeration, HID queries, catalog I/O and listener joins stay off that thread.
use super::{WM_PACKS, WM_RESULTS, WM_WORKER_STOPPED, refresh::Request, schedule::Schedule};
use crate::model::Reading;
use battery_hid::{ScanReading, Scanner, Shutdown};
use battery_ipc::{PackRevision, PackSource};
use std::{
    io,
    path::Path,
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
    Scan {
        request: Request,
        id: ScanId,
        generation: u64,
    },
    Reload,
    Stop,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ScanId(pub(super) u64);

impl ScanId {
    pub(super) fn next(self) -> Self {
        Self(self.0.checked_add(1).expect("scan sequence exhausted u64"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Source {
    pub(super) generation: u64,
    pub(super) packs: PackRevision,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Scan {
    pub(super) id: ScanId,
    pub(super) source: Source,
}

pub(super) enum Event {
    Active(Scan, Reading),
    Passive(Source, Reading),
    Finished(Scan, io::Result<Vec<Reading>>),
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ActivePacks {
    pub(super) source: PackSource,
    pub(super) revision: PackRevision,
}

impl ActivePacks {
    fn initial(scanner: &Scanner) -> Self {
        Self {
            source: pack_source(scanner),
            revision: PackRevision::FIRST,
        }
    }

    fn reload(self, scanner: &mut Scanner, dir: &Path) -> io::Result<Self> {
        scanner.reload(dir)?;
        Ok(Self {
            source: pack_source(scanner),
            revision: self.revision.next(),
        })
    }
}

pub(super) enum PackEvent {
    Initialized(ActivePacks),
    Reloaded(io::Result<ActivePacks>),
}

#[derive(Clone)]
struct Publisher {
    address: usize,
    stop: Shutdown,
    results: Sender<Event>,
    packs: Sender<PackEvent>,
}
impl Publisher {
    fn wake(&self, message: u32) {
        // SAFETY: messages contain no pointers; channels own all payloads.
        unsafe {
            PostMessageW(self.address as HWND, message, 0, 0);
        }
    }
    fn packs(&self, event: PackEvent) {
        if !self.stop.requested() && self.packs.send(event).is_ok() {
            self.wake(WM_PACKS);
        }
    }
    fn result(&self, event: Event) {
        if !self.stop.requested() && self.results.send(event).is_ok() {
            self.wake(WM_RESULTS);
        }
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
    let mut active_packs = ActivePacks::initial(&scanner);
    host.packs(PackEvent::Initialized(active_packs));
    // A listener belongs to the enumeration and catalog that opened it.
    let mut listener_source = None;
    while !host.stop.requested() {
        let work = tokio::select! {
            biased;
            work = rx.recv() => work,
            () = reports.notified() => {
                let rows = scanner.pending();
                if let Some(source) = listener_source {
                    for row in rows {
                        host.result(Event::Passive(source, row));
                    }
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
                        .and_then(|dir| active_packs.reload(&mut scanner, &dir));
                    (scanner, result)
                })
                .await?;
                scanner = next;
                if let Ok(next) = result {
                    active_packs = next;
                    listener_source = None;
                }
                host.packs(PackEvent::Reloaded(result));
            }
            Some(Work::Scan {
                request,
                id,
                generation,
            }) => {
                let source = Source {
                    generation,
                    packs: active_packs.revision,
                };
                let scan = Scan { id, source };
                let invalidate =
                    listener_source.is_some_and(|old| old != source || request == Request::Rescan);
                listener_source = Some(source);
                let output = host.clone();
                // Move, never share, the scanner. Listener reports keep their
                // own provenance even when the scan inbox delivers them.
                let (returned, result) = spawn_blocking(move || {
                    if invalidate {
                        scanner.invalidate_connections();
                    }
                    let result = scanner.scan_with_origin(|update| {
                        output.result(match update {
                            ScanReading::Active(row) => Event::Active(scan, row),
                            ScanReading::Passive(row) => Event::Passive(source, row),
                        })
                    });
                    (scanner, result)
                })
                .await?;
                scanner = returned;
                host.result(Event::Finished(scan, result));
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
    pub(super) packs: Receiver<PackEvent>,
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
                // SAFETY: pointer-free wake after the sender has finished publishing results.
                unsafe { PostMessageW(address as HWND, WM_WORKER_STOPPED, 0, 0) };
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
    pub(super) fn available(&self) -> bool {
        !self.commands.is_closed()
    }
    pub(super) fn reload(&self) -> bool {
        self.commands.try_send(Work::Reload).is_ok()
    }
    pub(super) fn request(&self, request: Request, id: ScanId, generation: u64) -> bool {
        self.commands
            .try_send(Work::Scan {
                request,
                id,
                generation,
            })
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::SystemTime};

    #[test]
    fn successful_catalog_commits_advance_revision_even_with_the_same_file_count() -> io::Result<()>
    {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("test system clock is after Unix epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "BatterySentry-revisions-{}-{nonce}",
            std::process::id()
        ));
        struct Cleanup<'root>(&'root Path);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(self.0);
            }
        }
        let dir = root.join("local");
        fs::create_dir_all(&dir)?;
        let _cleanup = Cleanup(&root);
        let file = dir.join("models.toml");
        let write_valid = |name| {
            fs::write(
                &file,
                format!(
                    "schema_version=1\npack_version='test'\n[[models]]\nreceiver='atk-nk-receiver'\ncid=2\nmid=[4]\nname='{name}'"
                ),
            )
        };
        let mut scanner = Scanner::default();
        let initial = ActivePacks::initial(&scanner);
        assert_eq!(initial.revision, PackRevision::FIRST);
        write_valid("First override")?;
        let first = initial.reload(&mut scanner, &root)?;
        assert_eq!(first.source, PackSource::External(1));
        assert_eq!(first.revision, initial.revision.next());

        fs::write(&file, "[[models]")?;
        let failure = first
            .reload(&mut scanner, &root)
            .expect_err("invalid pack was committed");
        assert_eq!(failure.kind(), io::ErrorKind::InvalidData);
        assert_eq!(pack_source(&scanner), first.source);
        write_valid("Second override")?;
        let second = first.reload(&mut scanner, &root)?;
        assert_eq!(second.source, first.source);
        assert_eq!(
            second.revision,
            first.revision.next(),
            "a failed reload must not consume a revision"
        );
        Ok(())
    }
}

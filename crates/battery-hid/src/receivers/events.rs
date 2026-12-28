//! One demand-created reader for recognized unsolicited battery reports.
use super::{Sample, path_number, reading};
use crate::{
    hid::{Interface, Transport},
    model::Reading,
};
use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug)]
enum Format {
    Beken,
    Delux,
    Inphic,
    Rapoo,
    Aula,
    Steam,
    Jbl,
    Pulse,
    Flight,
}
fn format(i: &Interface) -> Option<Format> {
    use Format::*;
    match (i.vid, i.pid, i.page, i.usage) {
        (0x1d57, 0xfa60 | 0xfa62, 0x0a, _) if path_number(&i.path, "&mi_") == Some(2) => {
            Some(Beken)
        }
        (0x1d57, 0xfa65, 0x0a, _) => Some(Delux),
        (0x1d57, 0xfa65, 0xff00, 1) => Some(Inphic),
        (
            0x24ae,
            0x1412 | 0x4612 | 0x1b13 | 0x4b13 | 0x1460 | 0x4660 | 0x1406 | 0x4606 | 0x1410 | 0x1411
            | 0x1417,
            0xff00,
            2,
        ) if i.input_len >= 19 => Some(Rapoo),
        (0x38a6, 0x0030, 0xffab, _) => Some(Aula),
        (0x28de, 0x1304 | 0x1305, 0xff00..=0xffff, _)
            if path_number(&i.path, "&mi_").is_some_and(|n| (2..=5).contains(&n)) =>
        {
            Some(Steam)
        }
        (0x0ecb, 0x2088, 0xff13, 1) => Some(Jbl),
        (0x054c, 0x0d5e, 0xff01, 0x20) => Some(Pulse),
        (0x03f0, 0x0ac1, 0xff90, _) => Some(Flight),
        _ => None,
    }
}
pub(super) fn matches(i: &Interface) -> bool {
    format(i).is_some()
}
fn title(k: Format, b: &[u8]) -> &'static str {
    match k {
        Format::Beken => match b.get(1) {
            Some(0xb1) => "ATTACK SHARK X1",
            Some(0x55) => "ATTACK SHARK X11",
            Some(0x10) => "ATTACK SHARK R1",
            Some(0x85) => "ATTACK SHARK X6",
            Some(0x4d) => "ATTACK SHARK X3",
            Some(0xbe) => "ATTACK SHARK X11 Pro",
            Some(7) => "ATTACK SHARK X11 SE",
            _ => "ATTACK SHARK Device",
        },
        Format::Delux => "DELUX M900 Pro",
        Format::Inphic => "Inphic ZHEN",
        Format::Rapoo => "Rapoo Device",
        Format::Aula => "AULA G9",
        Format::Steam => "Steam Controller",
        Format::Jbl => "JBL Quantum 910 Wireless",
        Format::Pulse => "PULSE 3D Wireless Headset",
        Format::Flight => "HyperX Cloud Flight 2",
    }
}
fn decode(k: Format, b: &[u8], previous: Option<Sample>) -> Option<Sample> {
    use Format::*;
    let n = |at: usize| b.get(at).copied();
    let base = previous.unwrap_or_default();
    match k {
        Beken if n(0)? == 3 && n(2)? == 0x40 => {
            let coarse = n(1)? == 0x85;
            let raw = n(4)?;
            let level = if coarse && (1..=10).contains(&raw) {
                raw * 10
            } else {
                raw
            };
            Some(Sample {
                approximate: coarse,
                ..Sample::percent(level, matches!(n(3)?, 2 | 3 | 0x80))?
            })
        }
        Delux if b.starts_with(&[3, 0x30, 0x40]) => {
            Sample::percent(if n(3)? == 2 { 100 } else { n(4)? }, n(3)? == 3)
        }
        Inphic if b.starts_with(&[3, 0x76, 0x41]) => Sample::percent(n(4)?, n(3)? == 3),
        Rapoo if n(0)? == 7 => {
            if n(1)? & 15 == 0 && n(18)? & 0x80 == 0 {
                return previous.map(|s| Sample {
                    stale: true,
                    charging: false,
                    ..s
                });
            }
            let level = n(8)?;
            if !(2..=100).contains(&level) {
                return None;
            }
            Sample::percent(level, n(7)? == 2 && level < 100)
        }
        Aula if b.starts_with(&[0xab, 0x47, 0x4d, 0x86]) && (n(6)? != 0 || n(7)? != 0) => {
            Sample::percent(n(6)?, n(7)? == 2)
        }
        Steam if n(0)? == 0x43 && matches!(n(1)?, 1 | 2 | 4) && b.len() >= 15 => {
            Sample::percent(n(2)?, n(1)? == 2)
        }
        Steam if matches!(n(0)?, 0x79 | 0x46) && matches!(n(1)?, 1 | 2) => {
            previous.map(|s| Sample {
                stale: b[1] == 1,
                charging: s.charging && b[1] == 2,
                ..s
            })
        }
        Jbl if n(0)? == 8 => Sample::percent(n(1)?, false),
        Jbl if n(0)? == 9 && n(1)? <= 1 => previous.map(|s| Sample {
            stale: b[1] == 0,
            ..s
        }),
        Pulse if n(0)? == 0xb0 => {
            if n(4)? & 8 == 0 {
                return previous.map(|s| Sample {
                    stale: true,
                    charging: false,
                    ..s
                });
            }
            if n(3)? == 0x80 {
                return Some(Sample {
                    charging: true,
                    stale: false,
                    approximate: true,
                    ..base
                });
            }
            Some(Sample {
                approximate: true,
                ..Sample::percent(n(3)?, false)?
            })
        }
        Flight if b.starts_with(&[0xfb, 0x13, 0]) => Some(Sample {
            percent: Some(Sample::percent(n(3)?, false)?.percent?),
            stale: false,
            ..base
        }),
        Flight if b.starts_with(&[0xfb, 9]) && n(2)? <= 1 => Some(Sample {
            charging: b[2] == 1,
            ..base
        }),
        Flight if b.starts_with(&[0xfb, 0x0a]) && n(2)? <= 1 => previous.map(|s| Sample {
            stale: b[2] == 0,
            ..s
        }),
        Flight if b.starts_with(&[0x51, 2]) => Some(Sample {
            percent: Some(Sample::percent(n(2)?, false)?.percent?),
            stale: false,
            ..base
        }),
        _ => None,
    }
}

#[test]
fn synthetic_jbl_disconnect_and_invalid_levels() {
    let parse = |bytes: &[u8], previous| decode(Format::Jbl, bytes, previous);
    let sample = parse(&[8, 74], None).unwrap();
    assert_eq!(sample.percent, Some(74));
    for bytes in [&[8][..], &[7, 74], &[8, 101], &[9, 2]] {
        assert!(parse(bytes, Some(sample)).is_none());
    }
    assert!(parse(&[9, 0], None).is_none());
    let stale = parse(&[9, 0], Some(sample)).unwrap();
    assert!(stale.stale);
    assert_eq!(stale.percent, Some(74));
    assert_eq!(parse(&[9, 1], Some(stale)), Some(sample));
}

#[derive(Debug)]
pub struct Report {
    pub path: String,
    pub generation: u64,
    pub at: std::time::Instant,
    pub row: Reading,
}

pub enum ListenerEvent {
    Packet(Report),
    Lost { path: String, generation: u64 },
}

type Notify = Arc<dyn Fn() + Send + Sync>;
type ScanNotify = Box<dyn Fn() -> bool + Send>;
type Collection = (Interface, u64);

#[derive(Default)]
struct LastSample {
    sample: Option<Sample>,
    observed_at: Option<Instant>,
}

impl LastSample {
    fn update(&mut self, kind: Format, bytes: &[u8], now: Instant) -> Option<Sample> {
        let sample = decode(kind, bytes, self.sample)?;
        // Connection/charging packets may reuse the previous percentage. Only
        // fresh measurements, even identical ones, extend its validity.
        let fresh = match (kind, bytes) {
            (Format::Steam, [0x79 | 0x46, ..])
            | (Format::Jbl, [9, ..])
            | (Format::Flight, [0xfb, 0x0a, ..]) => false,
            (Format::Flight, [0xfb, 9, ..]) | (Format::Pulse, [0xb0, _, _, 0x80, ..]) => {
                !sample.stale && sample.percent.is_none()
            }
            _ => !sample.stale,
        };
        if fresh {
            self.observed_at = sample.value().map(|_| now);
        } else if self.sample == Some(sample) {
            return None;
        }
        self.sample = Some(sample);
        Some(sample)
    }
}

#[test]
fn status_packets_do_not_extend_battery_lifetime_but_matching_measurements_do() {
    let mut last = LastSample::default();
    let now = Instant::now();
    let later = now + Duration::from_secs(90);
    last.update(Format::Jbl, &[8, 74], now).unwrap();
    last.update(Format::Jbl, &[9, 0], later).unwrap();
    last.update(Format::Jbl, &[9, 1], later).unwrap();
    assert_eq!(last.observed_at, Some(now));
    last.update(Format::Jbl, &[8, 74], later).unwrap();
    assert_eq!(last.observed_at, Some(later));
}

#[derive(Default)]
struct Inbox {
    events: Vec<ListenerEvent>,
    scan_notify: Option<ScanNotify>,
}

impl Inbox {
    /// Keep only the newest pending state per collection and device. A loss
    /// event is an ordering barrier, never overwritten by a later packet.
    fn push(&mut self, event: ListenerEvent) -> bool {
        if let ListenerEvent::Packet(next) = &event {
            for index in (0..self.events.len()).rev() {
                let ListenerEvent::Packet(old) = &self.events[index] else {
                    break;
                };
                if old.generation == next.generation
                    && old.path == next.path
                    && old.row.device_key == next.row.device_key
                {
                    if next.at < old.at {
                        return false;
                    }
                    self.events.remove(index);
                    self.events.push(event);
                    return false;
                }
            }
        }
        self.events.push(event);
        self.events.len() == 1
    }
}

#[derive(Default)]
pub struct Reports {
    sender: Option<mpsc::Sender<Option<Vec<Collection>>>>,
    join: Option<JoinHandle<()>>,
    incoming: Option<Arc<Mutex<Inbox>>>,
    next_generation: u64,
    pub paths: HashMap<String, u64>,
    notify: Option<Notify>,
}
impl std::fmt::Debug for Reports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reports")
            .field("collections", &self.paths.len())
            .finish_non_exhaustive()
    }
}
impl Reports {
    pub fn set_notify(&mut self, notify: impl Fn() + Send + Sync + 'static) {
        self.notify = Some(Arc::new(notify));
    }
    /// Return false from the callback once the scan inbox has closed. Reports
    /// already queued before registration are drained by the new scanner.
    pub fn wake_during_scan(&self, wake: impl Fn() -> bool + Send + 'static) {
        if let Some(inbox) = &self.incoming {
            inbox.lock().unwrap().scan_notify = Some(Box::new(wake));
        }
    }

    pub(crate) fn listener_channel(&mut self) -> impl Fn(ListenerEvent) + Send + Sync + use<> {
        let incoming = Arc::new(Mutex::new(Inbox::default()));
        self.incoming = Some(incoming.clone());
        let idle = self.notify.clone();
        move |event| {
            // One wake per pending batch. Taking the batch and rearming the
            // notification are atomic with respect to producers.
            let mut inbox = incoming.lock().unwrap();
            if !inbox.push(event) || inbox.scan_notify.as_ref().is_some_and(|wake| wake()) {
                return;
            }
            inbox.scan_notify = None;
            drop(inbox);
            if let Some(wake) = &idle {
                wake();
            }
        }
    }

    pub fn invalidate(&mut self) {
        // Do not reset next_generation: the reader can still enqueue old packets.
        self.paths.clear();
        if let Some(sender) = &self.sender {
            let _ = sender.send(Some(Vec::new()));
        }
    }

    fn generation_for(&mut self, path: &str) -> u64 {
        self.paths.get(path).copied().unwrap_or_else(|| {
            self.next_generation += 1;
            self.next_generation
        })
    }

    pub fn sync(&mut self, infos: &[Interface]) -> io::Result<()> {
        let infos: Vec<_> = infos
            .iter()
            .filter(|i| matches(i) && !i.path.to_ascii_lowercase().contains("bth"))
            .cloned()
            .collect();
        let mut paths = HashMap::new();
        let infos: Vec<_> = infos
            .into_iter()
            .map(|i| {
                let generation = self.generation_for(&i.path);
                paths.insert(i.path.clone(), generation);
                (i, generation)
            })
            .collect();
        if self.sender.is_none() && !infos.is_empty() {
            let (tx, rx) = mpsc::channel::<Option<Vec<Collection>>>();
            let deliver = self.listener_channel();
            self.join = Some(
                thread::Builder::new()
                    .name("battery-reports".into())
                    .spawn(move || {
                        let mut active: Vec<(Collection, Transport, Format, LastSample, String)> =
                            Vec::new();
                        loop {
                            let update = if active.is_empty() {
                                match rx.recv() {
                                    Ok(value) => Some(value),
                                    Err(_) => break,
                                }
                            } else {
                                rx.try_recv().ok()
                            };
                            if let Some(update) = update {
                                let Some(infos) = update else {
                                    break;
                                };
                                active.retain(|((_, generation), ..)| {
                                    infos.iter().any(|(_, next)| next == generation)
                                });
                                for (info, generation) in infos {
                                    if active.iter().any(|((_, g), ..)| *g == generation) {
                                        continue;
                                    }
                                    if let (Some(kind), Ok(t)) =
                                        (format(&info), Transport::open_collection(&info))
                                    {
                                        active.push((
                                            (info, generation),
                                            t,
                                            kind,
                                            LastSample::default(),
                                            title(kind, &[]).into(),
                                        ));
                                    }
                                }
                            }
                            active.retain_mut(|((i, generation), t, k, previous, name)| {
                                let bytes = match t.read(Duration::from_millis(50)) {
                                    Ok(Some(b)) => b,
                                    Ok(None) => return true,
                                    Err(_) => {
                                        deliver(ListenerEvent::Lost {
                                            path: i.path.clone(),
                                            generation: *generation,
                                        });
                                        return false;
                                    }
                                };
                                let at = Instant::now();
                                let Some(sample) = previous.update(*k, &bytes, at) else {
                                    return true;
                                };
                                let next_name = if matches!(k, Format::Beken) {
                                    title(*k, &bytes)
                                } else {
                                    name.as_str()
                                };
                                if next_name != name {
                                    *name = next_name.to_owned();
                                }
                                let slot = if matches!(k, Format::Steam) {
                                    format!("slot:{}", path_number(&i.path, "&mi_").unwrap_or(0))
                                } else {
                                    "device".into()
                                };
                                let mut value = reading(i, &slot, name, sample);
                                value.observed_at = previous.observed_at;
                                deliver(ListenerEvent::Packet(Report {
                                    path: i.path.clone(),
                                    generation: *generation,
                                    at,
                                    row: value,
                                }));
                                true
                            });
                        }
                    })?,
            );
            self.sender = Some(tx);
        }
        if let Some(sender) = &self.sender {
            sender
                .send(Some(infos))
                .map_err(|_| io::Error::other("Battery report reader stopped"))?;
        }
        self.paths = paths;
        Ok(())
    }
    pub fn take_events(&self) -> Vec<ListenerEvent> {
        self.incoming
            .as_ref()
            .map(|inbox| std::mem::take(&mut inbox.lock().unwrap().events))
            .unwrap_or_default()
    }
}

#[test]
fn same_path_listener_is_replaced_only_on_invalidation() {
    let mut reports = Reports::default();
    let (tx, rx) = mpsc::channel();
    reports.sender = Some(tx);
    let original = reports.generation_for("same-path");
    reports.paths.insert("same-path".into(), original);
    assert_eq!(reports.generation_for("same-path"), original);
    reports.invalidate();
    assert!(rx.try_recv().unwrap().unwrap().is_empty());
    assert_ne!(reports.generation_for("same-path"), original);
}

#[test]
fn pressure_coalesces_packets_without_crossing_a_loss_or_generation_boundary() {
    let mut reports = Reports::default();
    let (tx, wakes) = mpsc::channel();
    reports.set_notify(move || tx.send(()).unwrap());
    let deliver = reports.listener_channel();
    let start = Instant::now();
    let packet = |generation, n| {
        let at = start + Duration::from_millis(u64::from(n));
        deliver(ListenerEvent::Packet(Report {
            path: "path".into(),
            generation,
            at,
            row: Reading {
                device_key: "key".into(),
                name: String::new(),
                identity: String::new(),
                observed_at: Some(at),
                value: Some(crate::model::BatteryValue::Percent(n)),
                last_known: None,
                detail: crate::model::Detail::Connected,
            },
        }));
    };
    for n in 1..=99 {
        packet(1, n);
    }
    packet(1, 12); // reordered, not newer
    deliver(ListenerEvent::Lost {
        path: "path".into(),
        generation: 1,
    });
    packet(1, 100);
    packet(2, 41);
    assert_eq!(wakes.try_iter().count(), 1);
    assert!(matches!(reports.take_events().as_slice(), [
        ListenerEvent::Packet(old), ListenerEvent::Lost { generation: 1, .. },
        ListenerEvent::Packet(late), ListenerEvent::Packet(new),
    ] if old.row.value_text() == "99%" && late.generation == 1 && new.generation == 2));
    packet(2, 42);
    assert_eq!(wakes.try_iter().count(), 1);
}

#[test]
fn idle_report_is_queued_before_wakeup_without_refresh() {
    let mut reports = Reports::default();
    let (tx, woken) = mpsc::channel();
    reports.set_notify(move || tx.send(()).unwrap());
    let deliver = reports.listener_channel();
    let row = Reading {
        device_key: "test".into(),
        name: String::new(),
        identity: String::new(),
        value: Some(crate::model::BatteryValue::Percent(79)),
        observed_at: None,
        last_known: None,
        detail: crate::model::Detail::Connected,
    };
    deliver(ListenerEvent::Packet(Report {
        path: "test".into(),
        generation: 1,
        at: std::time::Instant::now(),
        row: row.clone(),
    }));
    woken.try_recv().unwrap();
    assert!(
        matches!(reports.take_events().as_slice(), [ListenerEvent::Packet(packet)] if packet.row == row)
    );
}

impl Drop for Reports {
    fn drop(&mut self) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(None);
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

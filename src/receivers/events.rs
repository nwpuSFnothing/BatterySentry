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
    time::Duration,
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

type Notify = Arc<dyn Fn(Reading) + Send + Sync>;
#[derive(Default)]
pub struct Reports {
    sender: Option<mpsc::Sender<Option<Vec<Interface>>>>,
    join: Option<JoinHandle<()>>,
    values: Arc<Mutex<HashMap<String, Reading>>>,
    paths: Vec<String>,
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
    pub fn set_notify(&mut self, notify: impl Fn(Reading) + Send + Sync + 'static) {
        self.notify = Some(Arc::new(notify));
    }
    pub fn sync(&mut self, infos: &[Interface]) -> io::Result<()> {
        let infos: Vec<_> = infos
            .iter()
            .filter(|i| matches(i) && !i.path.to_ascii_lowercase().contains("bth"))
            .cloned()
            .collect();
        let paths: Vec<_> = infos.iter().map(|i| i.path.clone()).collect();
        if self.sender.is_none() && !infos.is_empty() {
            let (tx, rx) = mpsc::channel::<Option<Vec<Interface>>>();
            let values = Arc::clone(&self.values);
            let notify = self.notify.clone();
            self.join = Some(
                thread::Builder::new()
                    .name("battery-reports".into())
                    .spawn(move || {
                        let mut active: Vec<(
                            Interface,
                            Transport,
                            Format,
                            Option<Sample>,
                            String,
                        )> = Vec::new();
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
                                active.retain(|(i, _, _, _, _)| {
                                    infos.iter().any(|next: &Interface| next.path == i.path)
                                });
                                if let Ok(mut values) = values.lock() {
                                    values.retain(|path, _| infos.iter().any(|i| &i.path == path));
                                }
                                for info in infos {
                                    if active.iter().any(|(i, _, _, _, _)| i.path == info.path) {
                                        continue;
                                    }
                                    if let (Some(kind), Ok(t)) =
                                        (format(&info), Transport::open_collection(&info))
                                    {
                                        active.push((info, t, kind, None, title(kind, &[]).into()));
                                    }
                                }
                            }
                            active.retain_mut(|(i, t, k, previous, name)| {
                                let bytes = match t.read(Duration::from_millis(50)) {
                                    Ok(Some(b)) => b,
                                    Ok(None) => return true,
                                    Err(_) => return false,
                                };
                                let Some(sample) = decode(*k, &bytes, *previous) else {
                                    return true;
                                };
                                let next_name = if matches!(k, Format::Beken) {
                                    title(*k, &bytes)
                                } else {
                                    name.as_str()
                                };
                                if Some(sample) == *previous && next_name == name {
                                    return true;
                                }
                                let next_name = next_name.to_owned();
                                *name = next_name;
                                *previous = Some(sample);
                                let slot = if matches!(k, Format::Steam) {
                                    format!("slot:{}", path_number(&i.path, "&mi_").unwrap_or(0))
                                } else {
                                    "device".into()
                                };
                                let value = reading(i, &slot, name, sample);
                                if let Ok(mut values) = values.lock() {
                                    values.insert(i.path.clone(), value.clone());
                                }
                                if let Some(notify) = &notify {
                                    notify(value);
                                }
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
    pub fn readings(&self) -> Vec<Reading> {
        self.values
            .lock()
            .map(|values| values.values().cloned().collect())
            .unwrap_or_default()
    }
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
#[cfg(test)]
mod ordering {
    use super::*;
    use crate::model::BatteryValue;
    use std::time::Instant;

    fn sample(n: u8) -> Reading {
        Reading {
            device_key: "usb:test:device".into(),
            name: "fixture".into(),
            identity: String::new(),
            value: Some(BatteryValue::Percent(n)),
            last_known: None,
            detail: String::new(),
        }
    }

    #[test]
    fn queued_removal_can_still_return_old_report() {
        let (tx, rx) = mpsc::channel();
        let mut reports = Reports::default();
        reports.sender = Some(tx);
        reports
            .values
            .lock()
            .unwrap()
            .insert("removed".into(), sample(80));
        reports.sync(&[]).unwrap();
        // Hold the listener at recv until the scanner has read its snapshot.
        assert_eq!(reports.readings(), [sample(80)]);
        assert!(rx.recv().unwrap().unwrap().is_empty());
    }

    #[test]
    fn snapshot_message_can_follow_a_newer_notification() {
        let mut reports = Reports::default();
        let (tx, rx) = mpsc::channel();
        let old = Instant::now();
        let new = old + Duration::from_millis(1);
        let events = tx.clone();
        reports.set_notify(move |row| events.send((new, vec![row])).unwrap());
        reports
            .values
            .lock()
            .unwrap()
            .insert("path".into(), sample(80));
        let snapshot = reports.readings();
        reports
            .values
            .lock()
            .unwrap()
            .insert("path".into(), sample(79));
        reports.notify.as_ref().unwrap()(sample(79));
        tx.send((old, snapshot)).unwrap();
        assert_eq!(rx.recv().unwrap(), (new, vec![sample(79)]));
        assert_eq!(rx.recv().unwrap(), (old, vec![sample(80)]));
    }
}

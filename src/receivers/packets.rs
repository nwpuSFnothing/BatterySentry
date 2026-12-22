//! Packet encoding/decoding from the wire-format notes in protocols/README.md.
use super::{
    Adapter, Kind, Sample, exchange,
    models::{self, Table},
    path_number, reading,
};
use crate::{
    hid::{Interface, Transport},
    model::Reading,
};
use std::{
    io, thread,
    time::{Duration, Instant},
};

#[cfg(test)]
mod fixtures;

fn padded(size: usize, prefix: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; size.max(prefix.len())];
    bytes[..prefix.len()].copy_from_slice(prefix);
    bytes
}
mod bitmouse;
use bitmouse::bitmouse;
mod adapters;
use adapters::{command, decode};
fn feature(t: &Transport, i: &Interface, request: &[u8], delay: Duration) -> io::Result<Vec<u8>> {
    t.set_feature(request, usize::from(i.feature_len))?;
    thread::sleep(delay);
    t.get_feature(request[0], usize::from(i.feature_len).max(request.len()))
}
pub(super) fn query(i: &Interface, adapter: Adapter) -> io::Result<Option<Sample>> {
    let channels = [(i, Transport::open_collection(i)?)];
    let t = &channels[0].1;
    let (mut request, mode) = command(i, adapter);
    if matches!(adapter.kind, Kind::Inphic) {
        t.set_feature(
            &padded(33, &[0x0c, 1, 0xf0, 0, 1, 1, 1, 0xff]),
            usize::from(i.feature_len),
        )?;
        thread::sleep(Duration::from_millis(10));
    }
    if matches!(adapter.kind, Kind::Rapoo) {
        t.write_interrupt(&request)?;
        let end = Instant::now() + Duration::from_millis(600);
        let mut busy_seen = false;
        while Instant::now() < end {
            let b = t.get_input(0xba, usize::from(i.input_len).max(33))?;
            let b = if b.first() == Some(&0xba) {
                &b[1..]
            } else {
                &b
            };
            if let Some(&status) = b.first() {
                if status != 1 {
                    busy_seen = true;
                }
                if busy_seen && status == 1 && b.len() >= 3 && matches!(b[1], 1 | 2) {
                    return Ok(Sample::percent(b[2], b[1] == 2));
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        return Ok(None);
    }
    let mut sample = None;
    let attempts = if matches!(adapter.kind, Kind::F83 | Kind::Razer | Kind::Mchose) {
        3
    } else {
        1
    };
    for _ in 0..attempts {
        sample = if let Some(delay) = mode {
            decode(adapter, i, &feature(t, i, &request, delay)?)
        } else if matches!(adapter.kind, Kind::Compx) && i.page == 0xff04 {
            t.set_feature(&request, usize::from(i.feature_len)).ok();
            t.get_feature(8, usize::from(i.feature_len).max(17))
                .ok()
                .and_then(|b| decode(adapter, i, &b))
        } else {
            exchange(&channels, 0, &request, Duration::from_millis(600), |b| {
                decode(adapter, i, b)
            })?
        };
        if sample.is_some() {
            break;
        }
        if matches!(adapter.kind, Kind::F83) {
            thread::sleep(Duration::from_millis(50));
        }
    }
    if sample.is_none() && matches!(adapter.kind, Kind::Compx) && i.page == 0xff04 {
        sample = exchange(&channels, 0, &request, Duration::from_millis(350), |b| {
            decode(adapter, i, b)
        })?;
    }
    if sample.is_none() && matches!(adapter.kind, Kind::BitMouse) {
        request = bitmouse(7, 0);
        sample = exchange(&channels, 0, &request, Duration::from_millis(350), |b| {
            decode(adapter, i, b)
        })?;
    }
    if sample.is_none() && matches!(adapter.kind, Kind::Realtek) {
        request = vec![0xff; 65];
        request[0] = 0x12;
        request[1] = 0xf9;
        sample = decode(
            adapter,
            i,
            &feature(t, i, &request, Duration::from_millis(120))?,
        );
    }
    if let Some(s) = &mut sample {
        let charging = match adapter.kind {
            Kind::BitMouse => {
                let target = request[5];
                exchange(
                    &channels,
                    0,
                    &bitmouse(0x0f, target),
                    Duration::from_millis(200),
                    |b| {
                        (b.len() >= 8 && b[..3] == [8, 0x72, 0] && b[5] == 0x0f && b[7] <= 1)
                            .then(|| b[7] == 1)
                    },
                )
                .ok()
                .flatten()
            }
            Kind::Razer if adapter.model.is_some_and(|m| m.flag("charging")) => {
                request[8] = 0x84;
                request[89] = request[3..89].iter().fold(0, |a, b| a ^ b);
                feature(t, i, &request, mode.unwrap_or(Duration::from_millis(1)))
                    .ok()
                    .and_then(|b| {
                        (b.len() >= 91
                            && b[1] == 2
                            && b[7..9] == [7, 0x84]
                            && b[3..89].iter().fold(0, |a, b| a ^ b) == b[89])
                            .then(|| b[10] != 0)
                    })
            }
            Kind::Asus if adapter.model.is_some_and(|m| m.number("family") == 2) => {
                request[2] = 8;
                exchange(&channels, 0, &request, Duration::from_millis(200), |b| {
                    (b.len() >= 6 && b[..3] == request[..3]).then(|| b[5] == 1)
                })
                .ok()
                .flatten()
            }
            _ => None,
        };
        s.charging |= charging.unwrap_or(false);
    }
    Ok(sample)
}

// Receiver headset families. The numeric routes are protocol data, not device-type guesses.
pub(super) fn headset(i: &Interface) -> Option<u8> {
    let k = match (i.vid, i.pid) {
        (0x1038, 0x1260 | 0x12ad | 0x1252 | 0x1280) => 0,
        (0x1038, 0x12c2 | 0x12c4) => 1,
        (0x1038, 0x22a1 | 0x227e | 0x2258 | 0x229e | 0x22ad | 0x22a9 | 0x22a5) => 2,
        (0x1038, 0x2202 | 0x2206 | 0x223a | 0x227a | 0x22a4) => 3,
        (0x1038, 0x12e0 | 0x12e5) => 4,
        (0x03f0, 0x098d) => 5,
        (0x03f0, 0x0696 | 0x018b) => 6,
        (0x0951, 0x16c4 | 0x1723) => 7,
        (0x3837, 0x6045) => 8,
        (0x03f0, 0x05b7 | 0x0c9d | 0x0995 | 0x0795) => 9,
        (0x03f0, 0x02cc | 0x06be) => 10,
        (0x03f0, 0x08be) => 11,
        _ => return None,
    };
    let valid = match k {
        0 => path_number(&i.path, "&mi_") == Some(5),
        1 => path_number(&i.path, "&mi_") == Some(0),
        2 | 3 => i.page == 0xffc0,
        4 => path_number(&i.path, "&mi_") == Some(4),
        6 | 8 => i.page == 0xff90,
        9 | 11 => i.page == 0xff13,
        10 => path_number(&i.path, "&mi_") == Some(3) && i.page >= 0xff00,
        _ => i.page >= 0xff00,
    };
    valid.then_some(k)
}
mod headsets;
use headsets::headset_sample;
pub(super) fn query_headset(i: &Interface, infos: &[Interface]) -> Option<Reading> {
    let k = headset(i)?;
    let (prefix, size, label) = headsets::request(k);
    let mut channels = vec![(i, Transport::open_collection(i).ok()?)];
    if k == 10 {
        channels.extend(
            infos
                .iter()
                .filter(|other| {
                    other.path != i.path
                        && other.input_len > 0
                        && path_number(&other.path, "&mi_") == path_number(&i.path, "&mi_")
                })
                .filter_map(|other| Some((other, Transport::open_collection(other).ok()?))),
        );
    }
    let parse = |b: &[u8]| headset_sample(k, if b.first() == Some(&0) { &b[1..] } else { b });
    if k == 5 {
        let connected = exchange(
            &channels,
            0,
            &padded(31, &[0x21, 0xbb, 3]),
            Duration::from_millis(300),
            |b| (b.len() >= 4 && b[..3] == [0x21, 0xbb, 3]).then(|| b[3] != 1),
        )
        .ok()
        .flatten();
        if connected == Some(false) {
            return None;
        }
    }
    let request = padded(size, prefix);
    let sample = exchange(&channels, 0, &request, Duration::from_millis(1000), parse);
    let mut sample = match sample {
        Ok(Some(s)) => s,
        Err(e) if k == 9 && e.raw_os_error() == Some(1) => {
            channels[0]
                .1
                .set_feature(&request, usize::from(i.feature_len))
                .ok()?;
            channels[0]
                .1
                .receive(Duration::from_millis(600), parse)
                .ok()??
        }
        _ => return None,
    };
    let extra = match k {
        5 => Some((0x0c, 2, 3)),
        6 => Some((3, 3, 4)),
        9 => Some((0x8a, 1, 2)),
        10 => Some((0x48, 5, 6)),
        _ => None,
    };
    if let Some((command, at, status_at)) = extra {
        let mut charge = request;
        charge[at] = command;
        sample.charging |= exchange(&channels, 0, &charge, Duration::from_millis(250), |b| {
            let b = if b.first() == Some(&0) { &b[1..] } else { b };
            (b.get(at) == Some(&command)).then(|| b.get(status_at).copied() == Some(1))
        })
        .ok()
        .flatten()
        .unwrap_or(false);
    }
    Some(reading(i, "device", label, sample))
}
pub(super) fn special(i: &Interface) -> bool {
    (i.vid == 0x0b05 && i.pid == 0x1ace)
        || (i.vid == 0x1b1c
            && matches!(i.pid, 0x1b7f | 0x0a40 | 0x0a3e | 0x0a3d | 0x0a64 | 0x0a62)
            && i.page >= 0xff00)
        || (i.vid == 0x054c
            && matches!(i.pid, 0x0ce6 | 0x0df2 | 0x05c4 | 0x09cc | 0x0ba0)
            && i.page == 1
            && i.usage == 5)
}
pub(super) fn query_special(infos: &[Interface]) -> Option<Vec<Reading>> {
    let first = infos.iter().find(|i| special(i))?;
    if first.vid == 0x054c {
        let t = Transport::open_collection(first).ok()?;
        let sense = matches!(first.pid, 0x0ce6 | 0x0df2);
        let sample = t
            .receive(Duration::from_millis(350), |b| {
                if b.len() < 64 || b[0] != 1 {
                    return None;
                }
                let status = b[if sense { 53 } else { 30 }];
                let step = status & 15;
                let (percent, charging) = if sense {
                    match status >> 4 {
                        0 | 1 if step <= 10 => ((step * 10 + 5).min(100), status >> 4 == 1),
                        2 => (100, false),
                        _ => return None,
                    }
                } else {
                    match (status & 0x10 != 0, step) {
                        (true, 0..=9) => (step * 10 + 5, true),
                        (true, 10) => (100, true),
                        (true, 11) => (100, false),
                        (false, 0..=10) => ((step * 10 + 5).min(100), false),
                        _ => return None,
                    }
                };
                Some(Sample {
                    approximate: true,
                    ..Sample::percent(percent, charging)?
                })
            })
            .ok()
            .flatten();
        return Some(
            sample
                .map(|s| {
                    vec![reading(
                        first,
                        "device",
                        if sense { "DualSense" } else { "DualShock 4" },
                        s,
                    )]
                })
                .unwrap_or_default(),
        );
    }
    if first.vid == 0x0b05 {
        let i = infos.iter().find(|i| {
            path_number(&i.path, "&mi_") == Some(2) && path_number(&i.path, "&col") == Some(1)
        })?;
        let channels = [(i, Transport::open_collection(i).ok()?)];
        let table = exchange(&channels, 0, &[1, 0xa0], Duration::from_millis(500), |b| {
            (b.len() >= 5 && b[..3] == [1, 0xa0, 0]).then(|| b.to_vec())
        })
        .ok()
        .flatten()?;
        let mut output = Vec::new();
        for row in table[5..].chunks_exact(4).take(usize::from(table[3])) {
            let pid = u16::from_le_bytes([row[0], row[1]]);
            let report = row[2];
            if !(1..16).contains(&report) {
                continue;
            }
            let Some(model) = models::find(Table::Omni, 0x0b05, pid) else {
                continue;
            };
            let Some(i) = infos.iter().find(|i| {
                path_number(&i.path, "&mi_") == Some(2)
                    && path_number(&i.path, "&col") == Some(report)
            }) else {
                continue;
            };
            let Ok(t) = Transport::open_collection(i) else {
                continue;
            };
            let channels = [(i, t)];
            let cmd = if model.number("family") == 1 { 1 } else { 7 };
            if let Ok(Some(s)) = exchange(
                &channels,
                0,
                &[report, 0x12, cmd],
                Duration::from_millis(400),
                |b| {
                    if b.get(..3) != Some(&[report, 0x12, cmd]) {
                        return None;
                    }
                    let level = *b.get(model.number("level_at") as usize)?;
                    if model.flag("steps") && level > 4 {
                        return None;
                    }
                    Some(Sample {
                        approximate: model.flag("steps"),
                        ..Sample::percent(
                            if model.flag("steps") {
                                level * 25
                            } else {
                                level
                            },
                            if model.number("family") == 1 {
                                *b.get(9)? == 1
                            } else {
                                *b.get(10)? != 0
                            },
                        )?
                    })
                },
            ) {
                output.push(reading(i, &format!("omni:{report}"), model.text("name"), s));
            }
        }
        return Some(output);
    }
    Some(corsair(infos))
}
fn corsair(infos: &[Interface]) -> Vec<Reading> {
    let Some(i) = infos
        .iter()
        .filter(|i| i.page >= 0xff00)
        .min_by_key(|i| (i.page != 0xff42, i.usage != 1))
    else {
        return Vec::new();
    };
    let Ok(t) = Transport::open_collection(i) else {
        return Vec::new();
    };
    let channels = [(i, t)];
    let bare = i.pid != 0x1b7f;
    let request = |route, property| {
        padded(
            if bare { 64 } else { 65 },
            &[if bare { 2 } else { 0 }, route, 2, property],
        )
    };
    let parse = |b: &[u8]| {
        let b = if b.len() >= 65 && b[0] == 0 {
            &b[1..]
        } else {
            b
        };
        if b.first() != Some(&1) {
            return None;
        }
        let offset = if b.get(1..3) == Some(&[2, 0]) {
            3
        } else if b.get(1..4) == Some(&[1, 2, 0]) {
            4
        } else {
            return None;
        };
        Some(u16::from_le_bytes([*b.get(offset)?, *b.get(offset + 1)?]))
    };
    if i.pid == 0x0a40 {
        for (route, property) in [(8, 0x13), (8, 0x12), (9, 0x12)] {
            let _ = exchange(
                &channels,
                0,
                &request(route, property),
                Duration::from_millis(200),
                parse,
            );
        }
    }
    let routes: &[u8] = match i.pid {
        0x0a3d | 0x0a62 => &[8, 9],
        0x0a3e | 0x0a64 => &[9, 8],
        _ => &[9],
    };
    for route in routes {
        let percent = |b: &[u8]| {
            parse(b)
                .filter(|n| *n > 0 && *n <= 1000)
                .map(|n| (n / 10) as u8)
        };
        let Ok(Some(level)) = exchange(
            &channels,
            0,
            &request(*route, 0x0f),
            Duration::from_millis(1200),
            percent,
        ) else {
            continue;
        };
        // Repeat the property read: stale session replies must not become a battery value.
        if exchange(
            &channels,
            0,
            &request(*route, 0x0f),
            Duration::from_millis(600),
            percent,
        )
        .ok()
        .flatten()
            != Some(level)
        {
            continue;
        }
        let charging = bare
            && exchange(
                &channels,
                0,
                &request(*route, 0x10),
                Duration::from_millis(300),
                parse,
            )
            .ok()
            .flatten()
                == Some(1);
        let name = match i.pid {
            0x1b7f => "Corsair Dark Core RGB Pro SE",
            0x0a64 | 0x0a62 => "Corsair Virtuoso RGB Wireless XT",
            _ => "Corsair Virtuoso RGB Wireless SE",
        };
        if let Some(s) = Sample::percent(level, charging) {
            return vec![reading(i, "device", name, s)];
        }
    }
    Vec::new()
}

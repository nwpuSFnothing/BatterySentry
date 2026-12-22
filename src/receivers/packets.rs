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
fn bitmouse(command: u8, destination: u8) -> Vec<u8> {
    let mut bytes = padded(64, &[8, 0, 0x72, 2, 0, destination, command, 1]);
    bytes[1] = bytes[2..].iter().copied().fold(0u8, u8::wrapping_add);
    bytes
}
fn command(i: &Interface, adapter: Adapter) -> (Vec<u8>, Option<Duration>) {
    use Kind::*;
    let feature = |bytes, delay| (bytes, Some(Duration::from_millis(delay)));
    match adapter.kind {
        BitMouse => (bitmouse(7, 1), None),
        Compx => {
            let mut b = padded(17, &[8, 4]);
            b[16] = 0x49;
            (b, None)
        }
        Keyboard => (
            padded(
                64,
                &[
                    4,
                    0,
                    0,
                    0x1a,
                    match i.vid {
                        0x046a => 4,
                        0x35bb => 0,
                        _ => 6,
                    },
                ],
            ),
            None,
        ),
        Endgame => feature(padded(i.feature_len.into(), &[0xa1, 0xb4]), 350),
        Vaxee => feature(padded(i.feature_len.into(), &[0x0e, 0xa5, 0x0b, 1, 1]), 120),
        Inphic => feature(padded(33, &[0x0c, 1, 0x20, 0, 1]), 10),
        Mchose => {
            let mut b = padded(64, &[0x4d, 1, 1, 0, 0, 9]);
            b[8] = 8;
            (b, None)
        }
        Ajazz => (padded(33, &[0, 0x10]), None),
        F83 => {
            let old = adapter.model.is_some_and(|m| m.flag("old"));
            let bytes = if old {
                padded(
                    65,
                    &[
                        0,
                        0,
                        2,
                        0x8f,
                        u8::from(!adapter.model.is_some_and(|m| m.flag("cable"))),
                    ],
                )
            } else {
                padded(65, &[0, 0, 0, 2, 2, 0, 0x83])
            };
            feature(bytes, 34)
        }
        Nordic => feature(padded(i.feature_len.into(), &[5, 0x15, 0, 0, 1]), 90),
        Realtek => {
            let mut b = vec![0xff; 21];
            b[0] = 0x11;
            b[1] = 0xf9;
            feature(b, 120)
        }
        Gmouse => (
            padded(65, &[0, 0x55, 0x30, 0xa5, 0x0b, 0x2e, 1, 1, 1]),
            None,
        ),
        Lingbao => feature(padded(65, &[0, 0xf7]), 50),
        Nzxt => (padded(64, &[0x4e, 2, 0x81, 0, 0xb0]), None),
        Asus => {
            let m = adapter.model;
            (
                vec![
                    m.map_or(0, |m| m.number("report") as u8),
                    0x12,
                    if m.is_some_and(|m| m.number("family") == 1) {
                        1
                    } else {
                        7
                    },
                ],
                None,
            )
        }
        Steel => {
            let cmd = adapter.model.map_or(0, |m| m.number("command") as u8);
            (
                if cmd == 0xaa {
                    vec![0, cmd, 1]
                } else {
                    vec![0, cmd]
                },
                None,
            )
        }
        Razer => {
            let mut b = vec![0; 91];
            b[2] = adapter
                .model
                .map_or(0xff, |m| m.number("transaction") as u8);
            b[6..9].copy_from_slice(&[2, 7, 0x80]);
            b[89] = b[3..89].iter().fold(0, |a, b| a ^ b);
            (
                b,
                Some(Duration::from_micros(
                    adapter
                        .model
                        .map_or(1000, |m| m.number("wait_us").max(1000) as u64),
                )),
            )
        }
        Rapoo => (
            padded(33, &[0xba, if i.pid == 0x4431 { 0xff } else { 0xa5 }, 0xaa]),
            None,
        ),
    }
}
fn decode(adapter: Adapter, i: &Interface, bytes: &[u8]) -> Option<Sample> {
    use Kind::*;
    let b = bytes;
    let n = |index: usize| b.get(index).copied();
    let value = |index, charging| Sample::percent(n(index)?, charging);
    match adapter.kind {
        BitMouse => {
            if b.get(..3)? != [8, 0x72, 0] || n(5)? != 7 {
                return None;
            }
            let mv = u16::from_le_bytes([n(8)?, n(9)?]);
            if n(7)? == 0 && mv < 2000 {
                return None;
            }
            value(7, false)
        }
        Compx => {
            if b.get(..2)? != [8, 4] {
                return None;
            }
            if i.page == 0xff02
                && (b.get(..17)?.iter().copied().fold(0u8, u8::wrapping_add) != 0x55
                    || b.get(2..16)?.iter().all(|v| *v == 0))
            {
                return None;
            }
            value(6, n(7)? == 1)
        }
        Keyboard => {
            if n(0)? != 4 || n(3)? != 0x1a {
                return None;
            }
            value(
                8,
                match i.vid {
                    0x046a => n(9)? & 1 != 0,
                    0x35bb => n(9)? == 1,
                    _ => n(9)? != 0,
                },
            )
        }
        Endgame if b.get(..2)? == [0xa1, 1] => value(16, false),
        Vaxee if n(0)? == 0x0e && n(5)? <= 20 => Some(Sample {
            approximate: true,
            ..Sample::percent(n(5)? * 5, false)?
        }),
        Inphic if n(0)? == 0x0c && n(2)? == 0x20 && n(6)? != 0 => value(18, n(19)? == 2),
        Mchose if n(0)? == 0x4d && n(4)? == 0 && n(5)? == 9 && n(8)? != 0xff && n(20)? != 0 => {
            value(20, n(19)? != 0)
        }
        Ajazz => {
            let b = if b.first() == Some(&0) {
                b.get(1..)?
            } else {
                b
            };
            if b.starts_with(&[0xc0, 1]) {
                return Sample::percent(*b.get(2)?, false);
            }
            if *b.first()? != 0x10 {
                return None;
            }
            let battery = *b.get(13)?;
            let connected = *b.get(14)?;
            if battery == 0 && connected == 0 {
                return None;
            }
            Some(Sample {
                stale: i.vid == 0x249a && connected == 0,
                ..Sample::percent(battery, *b.get(12)? != 0)?
            })
        }
        F83 => {
            let m = adapter.model?;
            let b = [bytes.get(1..), Some(bytes)]
                .into_iter()
                .flatten()
                .find(|b| {
                    matches!(b.first(), Some(0xa1 | 0xa2))
                        && if m.flag("old") {
                            b.get(1..3) == Some(&[2, 0x8f])
                        } else {
                            b.get(4..6) == Some(&[0, 0x83])
                        }
                })?;
            if b[0] == 0xa2 {
                if m.flag("strict") || m.flag("old") {
                    return Some(Sample {
                        stale: true,
                        ..Sample::default()
                    });
                }
                if m.flag("clamp") {
                    return None;
                }
            }
            let offset = if m.flag("old") { 4 } else { 6 };
            let level = *b.get(offset + 1)?;
            Sample::percent(
                if m.flag("clamp") {
                    level.min(100)
                } else {
                    level
                },
                *b.get(offset)? != 0,
            )
        }
        Nordic if n(0)? == 5 => {
            if n(12)? == 0 || n(9)? == 0 {
                Some(Sample {
                    stale: true,
                    ..Sample::default()
                })
            } else {
                Sample::percent(
                    if n(11)? != 0 { 100 } else { n(9)? },
                    n(10)? != 0 && n(11)? == 0,
                )
            }
        }
        Realtek
            if matches!(n(0)?, 0x11 | 0x12)
                && n(1)? == 0xf9
                && matches!(u16::from_le_bytes([!n(2)?, !n(3)?]), 0x5253 | 0x3837) =>
        {
            Sample::percent(!n(11)?, n(12)? != 0xff)
        }
        Gmouse => {
            let b = if b.starts_with(&[0xaa, 0x30]) {
                b
            } else {
                b.get(1..)?
            };
            if !b.starts_with(&[0xaa, 0x30]) {
                return None;
            }
            Sample::percent(*b.get(8)?, *b.get(9)? != 0)
        }
        Lingbao if n(0)? == 0 && n(2)? == 0 && n(4)? == 1 => value(3, n(5)? == 1),
        Nzxt if b.starts_with(&[0x4e, 2, 0x97]) => {
            let p = u16::from_le_bytes([n(17)?, n(18)?]);
            if p > 100 {
                None
            } else {
                Sample::percent(p as u8, n(22)? & 1 != 0)
            }
        }
        Asus => {
            let m = adapter.model?;
            if n(0)? != m.number("report") as u8
                || n(1)? != 0x12
                || n(2)? != if m.number("family") == 1 { 1 } else { 7 }
            {
                return None;
            }
            let p = n(m.number("level_at") as usize)?;
            let steps = m.flag("steps");
            if steps && p > 4 {
                return None;
            }
            let charging = match m.number("family") {
                0 => n(10)? != 0,
                1 => n(9)? == 1,
                _ => false,
            };
            Some(Sample {
                approximate: steps,
                ..Sample::percent(if steps { p * 25 } else { p }, charging)?
            })
        }
        Steel => {
            let command = adapter.model?.number("command") as u8;
            let b = if b.first() == Some(&0) {
                b.get(1..)?
            } else {
                b
            };
            if command == 0xaa {
                let b = if b.first() == Some(&0xaa) {
                    b.get(1..)?
                } else {
                    b
                };
                return Sample::percent(*b.first()?, *b.get(2)? != 0);
            }
            if b.first() != Some(&command) {
                return None;
            }
            let raw = *b.get(1)?;
            let level = raw & 0x7f;
            if level == 0 {
                return Some(Sample {
                    stale: true,
                    ..Sample::default()
                });
            }
            Some(Sample {
                approximate: level <= 21,
                ..Sample::percent(
                    if level <= 21 { (level - 1) * 5 } else { level },
                    raw & 0x80 != 0,
                )?
            })
        }
        Razer
            if n(1)? == 2
                && n(7)? == 7
                && n(8)? == 0x80
                && b.get(3..89)?.iter().fold(0, |a, b| a ^ b) == n(89)? =>
        {
            Sample::percent(((u16::from(n(10)?) * 100 + 127) / 255) as u8, false)
        }
        _ => None,
    }
}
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
fn headset_sample(k: u8, b: &[u8]) -> Option<Sample> {
    let n = |at: usize| b.get(at).copied();
    let (level, charging, approximate) = match k {
        0 if n(0)? == 6 => (n(2)?, false, false),
        1 if (0x64..=0x9a).contains(&n(3)?) => (
            (((u16::from(n(3)?) - 100) * 100 + 27) / 54) as u8,
            n(4)? == 1,
            true,
        ),
        2 if n(3)? != 0 => (n(2)?, matches!(n(3)?, 1 | 2), false),
        3 if n(3)? != 0 && n(2)? <= 4 => (n(2)? * 25, matches!(n(3)?, 1 | 2), true),
        4 if n(0)? == 6 && n(15)? != 1 && n(6)? <= 8 => (
            (f32::from(n(6)?) * 12.5).round_ties_even() as u8,
            n(15)? == 2,
            true,
        ),
        5 if b.starts_with(&[0x21, 0xbb, 0x0b]) => (n(3)?, false, false),
        6 if b.starts_with(&[6, 0xff, 0xbb, 2]) => (n(7)?, false, false),
        7 if b.starts_with(&[0x21, 0xff, 5]) => {
            let mv = u16::from_be_bytes([n(3)?, n(4)?]);
            if mv <= 3000 {
                return None;
            }
            return Some(Sample {
                percent: if mv > 4107 {
                    None
                } else {
                    Some(
                        ((f64::from(mv) - 3648.0) * 100.0 / 327.0)
                            .round()
                            .clamp(0.0, 100.0) as u8,
                    )
                },
                charging: mv > 4107,
                approximate: true,
                ..Sample::default()
            });
        }
        8 if b.starts_with(&[0x55, 0x65]) && n(3)? == 2 => (n(2)?, false, false),
        9 if n(0)? == 0x66 && matches!(n(1)?, 0x89 | 0x0d) && (n(2)? != 0 || n(3)? != 0) => {
            (n(4)?, false, false)
        }
        10 if n(0)? == 0x0c && n(5)? == 6 => (n(6)?, false, false),
        10 if n(0)? == 0x0d && n(4)? == 1 => (n(5)?, false, false),
        11 if b.starts_with(&[0x51, 2]) => (n(2)?, n(6)? & 0x80 != 0, false),
        _ => return None,
    };
    Some(Sample {
        approximate,
        ..Sample::percent(level, charging)?
    })
}
pub(super) fn query_headset(i: &Interface, infos: &[Interface]) -> Option<Reading> {
    let k = headset(i)?;
    let (prefix, size, label): (&[u8], usize, &str) = match k {
        0 => (&[6, 0x18], 2, "SteelSeries Arctis 7"),
        1 => (&[0, 0x20], 2, "SteelSeries Arctis 9"),
        2 | 3 => (&[0, 0xb0], 2, "SteelSeries Arctis Nova 7"),
        4 => (&[6, 0xb0], 31, "SteelSeries Arctis Nova Pro Wireless"),
        5 => (&[0x21, 0xbb, 0x0b], 31, "HyperX Cloud Alpha Wireless"),
        6 => (&[6, 0xff, 0xbb, 2], 52, "HyperX Cloud II Wireless"),
        7 => (&[0x21, 0xff, 5], 20, "HyperX Cloud Flight"),
        8 => (&[0x55, 0x65, 1], 64, "MCHOSE X9"),
        9 => (&[0x66, 0x89], 62, "HyperX Cloud III Wireless"),
        10 => (&[0x0c, 2, 3, 1, 0, 6], 64, "HyperX Cloud III S Wireless"),
        _ => (&[0x50, 2], 64, "HyperX Cloud Alpha 2"),
    };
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

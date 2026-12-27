//! Wire codecs for the single-collection adapter family. No device I/O.
use super::{Adapter, Interface, Kind, Sample, bitmouse, padded};
use std::time::Duration;
pub(super) fn command(i: &Interface, adapter: Adapter) -> (Vec<u8>, Option<Duration>) {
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
pub(super) fn decode(adapter: Adapter, i: &Interface, bytes: &[u8]) -> Option<Sample> {
    use Kind::*;
    let b = bytes;
    let n = |index: usize| b.get(index).copied();
    let value = |index, charging| Sample::percent(n(index)?, charging);
    match adapter.kind {
        BitMouse => bitmouse::decode(b),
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

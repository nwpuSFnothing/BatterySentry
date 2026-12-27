//! HID++ root feature discovery and slot routing; see Logitech/cpg-docs.
use super::{Sample, exchange, reading};
use crate::{
    hid::{Interface, Transport},
    model::Reading,
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

enum Reply {
    Payload(Vec<u8>),
    Fault(u8),
}
fn reply(b: &[u8], slot: u8, feature: u8, function_id: u8) -> Option<Reply> {
    if b.len() < 6 || !matches!(b[0], 0x10 | 0x11) || b[1] != slot {
        return None;
    }
    if b[2] == feature && b[3] == function_id {
        return Some(Reply::Payload(b[4..].to_vec()));
    }
    if matches!((b[0], b[2]), (0x10, 0x8f) | (0x11, 0xff)) && b[3] == feature && b[4] == function_id
    {
        return Some(Reply::Fault(b[5]));
    }
    None
}

#[test]
fn synthetic_hidpp_matches_slot_function_and_fault() {
    let payload = [0x11, 2, 4, 0x1e, 82, 1];
    let parse = |b: &[u8]| reply(b, 2, 4, 0x1e);
    assert!(matches!(parse(&payload), Some(Reply::Payload(data)) if data==[82,1]));
    for len in 0..payload.len() {
        assert!(parse(&payload[..len]).is_none());
    }
    for index in 0..4 {
        let mut wrong = payload;
        wrong[index] = 0;
        assert!(parse(&wrong).is_none());
    }
    assert!(matches!(
        parse(&[0x10, 2, 0x8f, 4, 0x1e, 7]),
        Some(Reply::Fault(7))
    ));
}

struct Slot<'a, 'b> {
    channels: &'a [(&'b Interface, Transport)],
    number: u8,
    end: Instant,
    indices: HashMap<u16, u8>,
}
impl Slot<'_, '_> {
    fn request(&self, feature: u8, function: u8, parameters: &[u8]) -> Option<Reply> {
        let timeout = self
            .end
            .checked_duration_since(Instant::now())?
            .min(Duration::from_millis(180));
        let function_id = (function << 4) | 0x0e;
        let mut command = [0; 20];
        command[..4].copy_from_slice(&[0x11, self.number, feature, function_id]);
        let count = parameters.len().min(16);
        command[4..4 + count].copy_from_slice(&parameters[..count]);
        exchange(self.channels, 0, &command, timeout, |b| {
            reply(b, self.number, feature, function_id)
        })
        .ok()
        .flatten()
    }
    fn feature(&mut self, id: u16, function: u8, args: &[u8]) -> Option<Vec<u8>> {
        let index = if let Some(index) = self.indices.get(&id) {
            *index
        } else {
            let Reply::Payload(bytes) = self.request(0, 0, &id.to_be_bytes())? else {
                return None;
            };
            let index = *bytes.first()?;
            self.indices.insert(id, index);
            index
        };
        if index == 0 {
            return None;
        }
        match self.request(index, function, args)? {
            Reply::Payload(bytes) => Some(bytes),
            Reply::Fault(_) => None,
        }
    }
    fn register(&self, register: u8) -> Option<Vec<u8>> {
        let sender = self.channels.iter().position(|(i, _)| i.usage == 1)?;
        let timeout = self
            .end
            .checked_duration_since(Instant::now())?
            .min(Duration::from_millis(180));
        exchange(
            self.channels,
            sender,
            &[0x10, self.number, 0x81, register, 0, 0, 0],
            timeout,
            |b| {
                if b.len() < 6 || b[0] != 0x10 || b[1] != self.number {
                    return None;
                }
                if b[2..4] == [0x81, register] {
                    Some(Some(b[4..].to_vec()))
                } else if b[2..5] == [0x8f, 0x81, register] {
                    Some(None)
                } else {
                    None
                }
            },
        )
        .ok()
        .flatten()
        .flatten()
    }
    fn legacy(&self) -> Option<Sample> {
        if let Some(b) = self.register(0x0d)
            && b.len() >= 3
        {
            return Sample::percent(b[0], matches!(b[2] >> 6, 1 | 2));
        }
        let b = self.register(7)?;
        let status = *b.get(1)?;
        let percent = if matches!(status, 0x22 | 0x26) {
            Some(100)
        } else {
            match *b.first()? {
                1 => Some(5),
                2 => Some(10),
                3 => Some(20),
                4 => Some(35),
                5 => Some(50),
                6 => Some(75),
                7 => Some(100),
                _ => None,
            }
        };
        Some(Sample {
            percent,
            charging: matches!(status, 0x21 | 0x22 | 0x24 | 0x25 | 0x26),
            approximate: true,
            ..Sample::default()
        })
    }
    fn battery(&mut self) -> Option<Sample> {
        if let Some(b) = self.feature(0x1004, 1, &[])
            && b.len() >= 3
        {
            let coarse = self
                .feature(0x1004, 0, &[])
                .and_then(|b| b.get(1).copied())
                .is_some_and(|v| v & 2 == 0);
            let p = if coarse {
                match b[1] {
                    v if v & 8 != 0 => 100,
                    v if v & 4 != 0 => 50,
                    v if v & 2 != 0 => 20,
                    _ => 5,
                }
            } else {
                b[0]
            };
            return Some(Sample {
                approximate: coarse,
                ..Sample::percent(p, matches!(b[2], 1..=3))?
            });
        }
        if let Some(b) = self.feature(0x1000, 0, &[])
            && b.len() >= 3
        {
            let p = if b[2] == 3 {
                Some(100)
            } else {
                (1..=100).contains(&b[0]).then_some(b[0])
            };
            return Some(Sample {
                percent: p,
                charging: matches!(b[2], 1..=4),
                ..Sample::default()
            });
        }
        for id in [0x1001, 0x1f20] {
            if let Some(b) = self.feature(id, 0, &[])
                && b.len() >= 3
            {
                if id == 0x1f20 && b[2] & 1 == 0 {
                    continue;
                }
                let mv = u16::from_be_bytes([b[0], b[1]]);
                return Some(Sample {
                    approximate: true,
                    ..Sample::percent(
                        if id == 0x1f20 && b[2] == 7 {
                            100
                        } else {
                            voltage(mv)
                        },
                        if id == 0x1f20 {
                            b[2] & 2 != 0
                        } else {
                            b[2] & 0x80 != 0
                        },
                    )?
                });
            }
        }
        None
    }
    fn name(&mut self) -> Option<String> {
        let length = usize::from(*self.feature(5, 0, &[])?.first()?).min(128);
        let mut text = Vec::with_capacity(length);
        while text.len() < length {
            let block = self.feature(5, 1, &[text.len() as u8])?;
            let remaining = length - text.len();
            let slice: &[u8] = &block[..block.len().min(remaining)];
            let count = slice.iter().position(|b| *b == 0).unwrap_or(slice.len());
            if count == 0 {
                break;
            }
            text.extend_from_slice(&slice[..count]);
        }
        let name = String::from_utf8_lossy(&text).trim().to_owned();
        (!name.is_empty()).then_some(name)
    }
}
fn voltage(mv: u16) -> u8 {
    const POINTS: &[(u16, u8)] = &[
        (3500, 0),
        (3579, 2),
        (3646, 5),
        (3671, 10),
        (3717, 20),
        (3751, 30),
        (3778, 40),
        (3811, 50),
        (3859, 60),
        (3922, 70),
        (3989, 80),
        (4067, 90),
        (4186, 100),
    ];
    for points in POINTS.windows(2) {
        let (low, lp) = points[0];
        let (high, hp) = points[1];
        if mv <= high {
            let distance = mv.saturating_sub(low);
            return (u32::from(lp)
                + (u32::from(distance) * u32::from(hp - lp) + u32::from(high - low) / 2)
                    / u32::from(high - low)) as u8;
        }
    }
    100
}
pub(super) fn query(infos: &[Interface], publish: &impl Fn(Vec<Reading>)) {
    let Some(long) = infos
        .iter()
        .find(|i| i.page >= 0xff00 && i.usage == 2 && i.input_len >= 20 && i.output_len >= 20)
    else {
        return;
    };
    let Ok(t) = Transport::open_collection(long) else {
        return;
    };
    let mut channels = vec![(long, t)];
    if let Some(short) = infos.iter().find(|i| i.page >= 0xff00 && i.usage == 1)
        && let Ok(t) = Transport::open_collection(short)
    {
        channels.push((short, t));
    }
    let receiver = (0xc500..=0xc5ff).contains(&long.pid)
        || long.product.to_ascii_lowercase().contains("receiver");
    let slots: &[u8] = if receiver {
        &[1, 2, 3, 4, 5, 6]
    } else {
        &[0xff]
    };
    for number in slots {
        let mut slot = Slot {
            channels: &channels,
            number: *number,
            end: Instant::now() + Duration::from_secs(3),
            indices: HashMap::new(),
        };
        let modern = match slot.request(0, 1, &[0, 0, 0x5a]) {
            Some(Reply::Payload(b)) if b.first().is_some_and(|v| *v >= 2) => true,
            Some(Reply::Fault(1)) => false,
            _ => continue,
        };
        let sample = if modern {
            slot.battery()
        } else {
            slot.legacy()
        };
        let Some(sample) = sample else {
            continue;
        };
        let fallback = if !receiver && !long.product.is_empty() {
            long.product.clone()
        } else {
            format!("Logitech Device {number}")
        };
        let mut value = reading(long, &format!("slot:{number}"), &fallback, sample);
        publish(vec![value.clone()]);
        if modern && let Some(name) = slot.name() {
            value.name = name;
            publish(vec![value]);
        }
    }
}

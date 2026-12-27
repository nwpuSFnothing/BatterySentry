//! Receiver adapters: protocol facts, packet codecs, and bounded Windows I/O.
mod events;
mod hidpp;
mod packets;

use crate::catalog::{Catalog, Model, Table};
use crate::{
    hid::{Interface, Transport},
    model::{BatteryValue, Detail, Reading},
};
use std::{
    io,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Sample {
    percent: Option<u8>,
    charging: bool,
    stale: bool,
    approximate: bool,
}
impl Sample {
    fn percent(percent: u8, charging: bool) -> Option<Self> {
        (percent <= 100).then_some(Self {
            percent: Some(percent),
            charging,
            ..Self::default()
        })
    }
    fn value(self) -> Option<BatteryValue> {
        match (self.percent, self.charging) {
            (Some(n), true) => Some(BatteryValue::PercentCharging(n)),
            (Some(n), false) => Some(BatteryValue::Percent(n)),
            (None, true) => Some(BatteryValue::Charging),
            (None, false) => None,
        }
    }
}
#[derive(Clone, Copy, Debug)]
enum Kind {
    BitMouse,
    Compx,
    Keyboard,
    Endgame,
    Vaxee,
    Inphic,
    Mchose,
    Ajazz,
    F83,
    Nordic,
    Realtek,
    Gmouse,
    Lingbao,
    Nzxt,
    Asus,
    Steel,
    Razer,
    Rapoo,
}
#[derive(Clone, Copy, Debug)]
struct Adapter<'a> {
    kind: Kind,
    model: Option<&'a Model>,
    name: &'a str,
}
pub fn path_number(path: &str, marker: &str) -> Option<u8> {
    let path = path.to_ascii_lowercase();
    let start = path.find(marker)? + marker.len();
    u8::from_str_radix(path.get(start..start + 2)?, 16).ok()
}
/// Preserve the physical instance; remove only collection routing suffixes.
pub fn key(info: &Interface) -> String {
    let path = info.path.to_ascii_lowercase();
    let mut segments: Vec<String> = path.split('#').map(str::to_owned).collect();
    if let Some(hardware) = segments.get_mut(1) {
        *hardware = hardware
            .split('&')
            .filter(|part| !part.starts_with("mi_") && !part.starts_with("col"))
            .collect::<Vec<_>>()
            .join("&");
    }
    if let Some(instance) = segments.get_mut(2)
        && let Some((prefix, suffix)) = instance.rsplit_once('&')
        && suffix.len() == 4
        && suffix.bytes().all(|c| c.is_ascii_hexdigit())
    {
        *instance = prefix.to_owned();
    }
    segments.join("#")
}
fn routed(info: &Interface, model: &Model) -> bool {
    [("interface", "&mi_"), ("collection", "&col")]
        .into_iter()
        .all(|(field, marker)| {
            let expected = model.number(field);
            expected < 0 || path_number(&info.path, marker).map(i32::from).unwrap_or(0) == expected
        })
}
fn adapter<'a>(i: &Interface, catalog: &'a Catalog) -> Option<Adapter<'a>> {
    use Kind::*;
    if let Some(model) = catalog.profile(i.vid, i.pid) {
        let kind = match model.table {
            Table::Razer => Razer,
            Table::Asus => Asus,
            Table::Steel => Steel,
            Table::F83 => F83,
            Table::Compx | Table::CompxFf04 => Compx,
            Table::Keyboard => Keyboard,
            Table::Ajazz => Ajazz,
            Table::Inphic => Inphic,
            Table::Gmouse => Gmouse,
            Table::Nordic => Nordic,
            Table::Realtek => Realtek,
            Table::Lingbao => Lingbao,
            Table::Nzxt => Nzxt,
            Table::Rapoo => Rapoo,
            Table::BitMouse => BitMouse,
            Table::Endgame => Endgame,
            Table::Vaxee => Vaxee,
            Table::Mchose => Mchose,
            Table::Omni
            | Table::Headset(_)
            | Table::Corsair(_)
            | Table::OmniReceiver
            | Table::DualSense
            | Table::DualShock4 => return None,
        };
        let accepted = routed(i, model)
            && match kind {
                Compx if model.table == Table::CompxFf04 => i.page == 0xff04,
                Compx => (i.page, i.usage, i.input_len, i.output_len) == (0xff02, 2, 17, 17),
                Keyboard => i.page == 0xff1c,
                Ajazz => {
                    i.input_len >= 32
                        && i.output_len >= 32
                        && path_number(&i.path, "&mi_") == Some(2)
                }
                Inphic => i.feature_len >= 33,
                Gmouse => i.page == 0xff01 && i.usage == 0x10 && i.output_len >= 65,
                Nordic => i.page == 0xffa0 && i.feature_len >= 32,
                Realtek => i.page == 0xff01 && i.feature_len >= 21,
                Lingbao => {
                    i.page == 0xffff
                        && i.feature_len == 65
                        && i.usage == 2
                        && path_number(&i.path, "&mi_") == Some(2)
                }
                Nzxt => i.page == 0xffca && i.usage == 1,
                Rapoo => i.page >= 0xff00,
                BitMouse => i.page == 0xff05 && i.input_len >= 10 && i.output_len >= 64,
                Endgame => i.page == 0xff01 && i.feature_len >= 17,
                Vaxee => i.page == 0xff05 && i.feature_len >= 6,
                Mchose => matches!(i.page, 0xff01 | 0xff0b),
                Razer => i.feature_len >= 90,
                Asus => i.output_len >= 64 && (model.number("family") != 2 || i.page == 0xff00),
                Steel => i.page >= 0xff00 && i.output_len > 0,
                F83 => i.feature_len >= 65 && (i.vid == 0x33e4 || i.page == 0xffff),
            };
        if accepted {
            return Some(Adapter {
                kind,
                model: Some(model),
                name: &model.name,
            });
        }
        // These collections previously fell through to a second vendor route.
        if !matches!(
            model.table,
            Table::CompxFf04 | Table::Keyboard | Table::Ajazz | Table::Gmouse
        ) {
            return None;
        }
    }
    let (kind, name) = match (i.vid, i.pid, i.page) {
        (0x373b, 0x1216, 0xff05) => return None,
        (0x373b, _, 0xff05) if i.input_len >= 10 && i.output_len >= 64 => {
            (BitMouse, "ATK / VXE Device")
        }
        (0x3367, _, 0xff01) if i.feature_len >= 17 => (Endgame, "Endgame Gear Device"),
        (0x3057, _, 0xff05) if i.feature_len >= 6 => (Vaxee, "VAXEE Device"),
        (0x249a, _, 0xff00..=0xffff) if i.feature_len >= 33 => (Inphic, "Inphic Device"),
        (0x3837, pid, 0xff01 | 0xff0b)
            if !matches!(pid, 0x1012 | 0x6045)
                && (i.product.to_ascii_lowercase().contains("mouse")
                    || i.product.contains("鼠标")) =>
        {
            (Mchose, "MCHOSE Device")
        }
        _ => return None,
    };
    Some(Adapter {
        kind,
        model: None,
        name,
    })
}
/// --list bypasses this scan-only filter.
pub fn candidate(vid: u16, _pid: u16) -> bool {
    matches!(
        vid,
        0x045e
            | 0x373b
            | 0x3554
            | 0x1532
            | 0x0b05
            | 0x1038
            | 0x046d
            | 0x3367
            | 0x3057
            | 0x248a
            | 0x249a
            | 0x3837
            | 0xa8a5
            | 0x1915
            | 0x5253
            | 0x3151
            | 0x1e71
            | 0x046a
            | 0x35bb
            | 0x24ae
            | 0x1d57
            | 0x38a6
            | 0x28de
            | 0x0ecb
            | 0x054c
            | 0x03f0
            | 0x0951
            | 0x1b1c
            | 0x320f
            | 0x3710
            | 0x3770
            | 0x260d
    )
}
pub fn supported(i: &Interface, catalog: &Catalog) -> bool {
    !i.path.to_ascii_lowercase().contains("bth")
        && (adapter(i, catalog).is_some()
            || !i.battery_features.is_empty()
            || events::matches(i)
            || packets::headset(i, catalog).is_some()
            || packets::special(i, catalog).is_some()
            || (i.vid == 0x046d && i.page >= 0xff00 && i.usage == 2))
}
fn reading(i: &Interface, slot: &str, label: &str, sample: Sample) -> Reading {
    let value = sample.value();
    Reading {
        device_key: format!("usb:{}:{slot}", key(i)).into(),
        name: label.to_owned(),
        identity: format!("{:04X}:{:04X}", i.vid, i.pid),
        value: if sample.stale { None } else { value },
        observed_at: None,
        last_known: if sample.stale { value } else { None },
        detail: if sample.stale {
            Detail::ReceiverStale
        } else if sample.approximate {
            Detail::Approximate
        } else if sample.charging {
            Detail::ReceiverCharging
        } else {
            Detail::Connected
        },
    }
}
fn exchange<T>(
    channels: &[(&Interface, Transport)],
    sender: usize,
    bytes: &[u8],
    timeout: Duration,
    decode: impl Fn(&[u8]) -> Option<T>,
) -> io::Result<Option<T>> {
    let Some((info, transport)) = channels.get(sender) else {
        return Ok(None);
    };
    for (_, t) in channels {
        for _ in 0..8 {
            if t.read(Duration::from_millis(1))?.is_none() {
                break;
            }
        }
    }
    let mut request = bytes.to_vec();
    request.resize(usize::from(info.output_len).max(bytes.len()), 0);
    transport.write_interrupt(&request)?;
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        for (_, transport) in channels {
            let remaining = end.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            if let Some(bytes) = transport.read(remaining.min(Duration::from_millis(15)))?
                && let Some(result) = decode(&bytes)
            {
                return Ok(Some(result));
            }
        }
    }
    Ok(None)
}
pub fn query(infos: &[Interface], catalog: &Catalog, publish: &impl Fn(Vec<Reading>)) {
    if infos.first().is_some_and(|i| i.vid == 0x046d) {
        hidpp::query(infos, publish);
        return;
    }
    if let Some(values) = packets::query_special(infos, catalog) {
        publish(values);
        return;
    }
    for info in infos {
        if let Some(value) = packets::query_headset(info, infos, catalog) {
            publish(vec![value]);
            return;
        }
        let Some(adapter) = adapter(info, catalog) else {
            continue;
        };
        if let Ok(Some(sample)) = packets::query(info, adapter) {
            publish(vec![reading(info, "device", adapter.name, sample)]);
            return;
        }
    }
    for i in infos.iter().filter(|i| !i.battery_features.is_empty()) {
        if let Ok(t) = Transport::open_collection(i)
            && let Ok(Some(percent)) = t.battery_percent(i)
            && let Some(sample) = Sample::percent(percent, false)
        {
            let name = if i.product.is_empty() {
                "Wireless Device"
            } else {
                &i.product
            };
            publish(vec![reading(i, "device", name, sample)]);
            break;
        }
    }
}
pub use events::{ListenerEvent, Report, Reports};

/// Generic HID fallback only uses charge usages found in this collection's descriptor.
pub fn standard_reading(i: &Interface) -> Reading {
    let percent = Transport::open_collection(i)
        .and_then(|t| t.battery_percent(i))
        .ok()
        .flatten();
    let sample = Sample {
        percent,
        ..Sample::default()
    };
    let label = if i.product.is_empty() {
        "Wireless Device"
    } else {
        &i.product
    };
    let mut value = reading(i, "device", label, sample);
    if percent.is_none() {
        value.detail = Detail::NoHidReport;
    }
    value
}

//! Receiver adapters: protocol facts, packet codecs, and bounded Windows I/O.
mod events;
mod hidpp;
mod models;
mod packets;

use crate::{
    hid::{Interface, Transport},
    model::{BatteryValue, Reading},
};
use models::{Model, Table};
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
struct Adapter {
    kind: Kind,
    model: Option<&'static Model>,
    name: &'static str,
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
fn adapter(i: &Interface) -> Option<Adapter> {
    use Kind::*;
    for (table, vendor, kind) in [
        (Table::Razer, 0x1532, Razer),
        (Table::Asus, 0x0b05, Asus),
        (Table::Steel, 0x1038, Steel),
        (Table::F83, i.vid, F83),
    ] {
        if i.vid != vendor {
            continue;
        }
        if let Some(model) = models::find(table, i.vid, i.pid) {
            let accepted = routed(i, model)
                && match kind {
                    Razer => i.feature_len >= 90,
                    Asus => i.output_len >= 64 && (model.number("family") != 2 || i.page == 0xff00),
                    Steel => i.page >= 0xff00 && i.output_len > 0,
                    F83 => i.feature_len >= 65 && (i.vid == 0x33e4 || i.page == 0xffff),
                    _ => false,
                };
            return accepted.then_some(Adapter {
                kind,
                model: Some(model),
                name: model.text("name"),
            });
        }
    }
    let (kind, name) = if models::compx(i.vid, i.pid) {
        if (i.page, i.usage, i.input_len, i.output_len) != (0xff02, 2, 17, 17) {
            return None;
        }
        (Compx, "Wireless Device")
    } else {
        match (i.vid, i.pid, i.page) {
            (0x373b, 0x1216, 0xff05) => return None,
            (0x373b, _, 0xff05) if i.input_len >= 10 && i.output_len >= 64 => {
                (BitMouse, "ATK / VXE Device")
            }
            (0x373b, 0x1119 | 0x111a, 0xff04) => (Compx, "ATK / VXE Device"),
            (0x373b, 0x1012, 0xff1c) => (Keyboard, "ATK Z87 Pro"),
            (0x320f, 0x5088, 0xff1c) => (Keyboard, "VGN Device"),
            (0x046a, 0x01e4 | 0x01e2, 0xff1c) => (Keyboard, "CHERRY PIXIU75"),
            (0x35bb, 0xd00b, 0xff1c) => (Keyboard, "HECATE G5M Pro"),
            (0x3367, _, 0xff01) if i.feature_len >= 17 => (Endgame, "Endgame Gear Device"),
            (0x3057, _, 0xff05) if i.feature_len >= 6 => (Vaxee, "VAXEE Device"),
            (0x248a, 0x5c2e | 0x5d2e | 0x5e2e, _) | (0x249a, 0x5c2f, _)
                if i.input_len >= 32
                    && i.output_len >= 32
                    && path_number(&i.path, "&mi_") == Some(2) =>
            {
                (Ajazz, "AJAZZ Device")
            }
            (0x248a, 0x5b2e | 0x5b2f, _) | (0x249a, _, 0xff00..=0xffff) if i.feature_len >= 33 => {
                (Inphic, "Inphic Device")
            }
            (0x3837, 0x4245, 0xff01) | (0xa8a5, 0x2255, 0xff01)
                if i.usage == 0x10 && i.output_len >= 65 =>
            {
                (Gmouse, "MCHOSE Device")
            }
            (0x3837, pid, 0xff01 | 0xff0b)
                if !matches!(pid, 0x1012 | 0x6045)
                    && (i.product.to_ascii_lowercase().contains("mouse")
                        || i.product.contains("鼠标")) =>
            {
                (Mchose, "MCHOSE Device")
            }
            (0x1915, 0xae1c | 0xae11, 0xffa0) if i.feature_len >= 32 => {
                (Nordic, "Ninjutso Sora V2")
            }
            (0x5253, 0x1020 | 0x0031, 0xff01) if i.feature_len >= 21 => (Realtek, "MCHOSE Device"),
            (0x3151, 0x402d, 0xffff)
                if i.feature_len == 65
                    && i.usage == 2
                    && path_number(&i.path, "&mi_") == Some(2) =>
            {
                (Lingbao, "LINGBAO M5PRO Max")
            }
            (0x1e71, 0x2101 | 0x2129, 0xffca) if i.usage == 1 => (Nzxt, "NZXT Lift Elite"),
            (0x24ae, 0x1231 | 0x4431, 0xff00..=0xffff) => (Rapoo, "Rapoo VT3 PRO"),
            _ => return None,
        }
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
    ) || models::all()
        .iter()
        .any(|m| m.table == Table::F83 && m.number("vid") == i32::from(vid))
}
pub fn supported(i: &Interface) -> bool {
    !i.path.to_ascii_lowercase().contains("bth")
        && (adapter(i).is_some()
            || !i.battery_features.is_empty()
            || events::matches(i)
            || packets::headset(i).is_some()
            || packets::special(i)
            || (i.vid == 0x046d && i.page >= 0xff00 && i.usage == 2))
}
fn reading(i: &Interface, slot: &str, label: &str, sample: Sample) -> Reading {
    let value = sample.value();
    Reading {
        device_key: format!("usb:{}:{slot}", key(i)).into(),
        name: label.to_owned(),
        identity: format!("{:04X}:{:04X}", i.vid, i.pid),
        value: if sample.stale { None } else { value },
        last_known: if sample.stale { value } else { None },
        detail: if sample.stale {
            "Cached · receiver has no current reading"
        } else if sample.approximate {
            "Receiver · approximate battery level"
        } else if sample.charging {
            "Connected via receiver · charging"
        } else {
            "Connected via 2.4 GHz"
        }
        .into(),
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
pub fn query(infos: &[Interface], publish: &impl Fn(Vec<Reading>)) {
    if infos.first().is_some_and(|i| i.vid == 0x046d) {
        hidpp::query(infos, publish);
        return;
    }
    if let Some(values) = packets::query_special(infos) {
        publish(values);
        return;
    }
    for info in infos {
        if let Some(value) = packets::query_headset(info, infos) {
            publish(vec![value]);
            return;
        }
        let Some(adapter) = adapter(info) else {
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
pub use events::{Report, Reports};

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
        value.detail = "No current HID battery report".into();
    }
    value
}

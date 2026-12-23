//! Data-only parameters for the native adapter codecs. No raw output reports.
use super::{invalid, valid_name};
use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Table {
    Razer,
    Asus,
    Omni,
    Steel,
    F83,
    Compx,
    CompxFf04,
    Keyboard,
    Ajazz,
    Inphic,
    Gmouse,
    Nordic,
    Realtek,
    Lingbao,
    Nzxt,
    Rapoo,
    BitMouse,
    Endgame,
    Vaxee,
    Mchose,
    Headset(u8),
    DualSense,
    DualShock4,
    OmniReceiver,
    Corsair(CorsairRoute),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorsairRoute {
    Padded,
    Session,
    EightFirst,
    NineFirst,
}

#[derive(Debug)]
pub struct Model {
    pub table: Table,
    pub name: String,
    fields: toml::Table,
}
impl Model {
    pub fn number(&self, field: &str) -> i32 {
        self.fields
            .get(field)
            .and_then(toml::Value::as_integer)
            .and_then(|n| n.try_into().ok())
            .unwrap_or(-1)
    }
    pub fn flag(&self, field: &str) -> bool {
        self.fields.get(field).and_then(toml::Value::as_bool) == Some(true)
    }
    pub(super) fn parse(mut fields: toml::Table) -> io::Result<(u16, u16, Self)> {
        let mut take = |k: &str| {
            fields
                .remove(k)
                .ok_or_else(|| invalid(format!("missing {k}")))
        };
        let name = take("name")?
            .as_str()
            .filter(|s| valid_name(s))
            .ok_or_else(|| invalid("invalid name"))?
            .to_owned();
        let usb = |v: toml::Value| {
            v.as_integer()
                .and_then(|n| u16::try_from(n).ok())
                .filter(|n| *n != 0)
                .ok_or_else(|| invalid("invalid USB id"))
        };
        let vid = usb(take("vid")?)?;
        let pid = usb(take("pid")?)?;
        use Table::*;
        let (table, keys): (Table, &[&str]) = match take("protocol")?.as_str() {
            Some("headset") => {
                let family = take("family")?
                    .as_integer()
                    .ok_or_else(|| invalid("missing headset family"))?;
                if !matches!(
                    (vid, family),
                    (0x1038, 0..=4) | (0x03f0, 5 | 6 | 9..=11) | (0x0951, 7) | (0x3837, 8)
                ) {
                    return Err(invalid("unsupported headset family for VID"));
                }
                (Headset(family as u8), &[])
            }
            Some("dualsense") if vid == 0x054c => (DualSense, &[]),
            Some("dualshock4") if vid == 0x054c => (DualShock4, &[]),
            Some("omni_receiver") if vid == 0x0b05 => (OmniReceiver, &[]),
            Some("corsair") if vid == 0x1b1c => (
                Corsair(
                    take("route")?
                        .try_into()
                        .map_err(|_| invalid("invalid Corsair route"))?,
                ),
                &[],
            ),
            Some("razer") if vid == 0x1532 => {
                (Razer, &["interface", "transaction", "wait_us", "charging"])
            }
            Some(p @ ("asus" | "omni")) if vid == 0x0b05 => (
                if p == "asus" { Asus } else { Omni },
                &[
                    "family",
                    "interface",
                    "report",
                    "steps",
                    "level_at",
                    "collection",
                ],
            ),
            Some("steel") if vid == 0x1038 => (Steel, &["interface", "command"]),
            Some("f83") => (
                F83,
                &["interface", "cable", "old", "strict", "clamp", "receiver"],
            ),
            Some("compx") => (Compx, &[]),
            Some("compx_ff04") => (CompxFf04, &[]),
            Some("keyboard") => (Keyboard, &[]),
            Some("ajazz") if matches!(vid, 0x248a | 0x249a) => (Ajazz, &[]),
            Some("inphic") if matches!(vid, 0x248a | 0x249a) => (Inphic, &[]),
            Some("gmouse") => (Gmouse, &[]),
            Some("nordic") => (Nordic, &[]),
            Some("realtek") => (Realtek, &[]),
            Some("lingbao") => (Lingbao, &[]),
            Some("nzxt") => (Nzxt, &[]),
            Some("rapoo") => (Rapoo, &[]),
            Some("bitmouse") => (BitMouse, &[]),
            Some("endgame") => (Endgame, &[]),
            Some("vaxee") => (Vaxee, &[]),
            Some("mchose") => (Mchose, &[]),
            _ => return Err(invalid("unknown protocol or incompatible VID")),
        };
        if keys.len() != fields.len() {
            return Err(invalid(format!(
                "unexpected or missing parameters for {name}"
            )));
        }
        for &key in keys {
            let value = fields
                .get(key)
                .ok_or_else(|| invalid(format!("missing {key} for {name}")))?;
            let valid = match (key, value.as_integer()) {
                ("interface" | "collection", Some(-1..=255))
                | ("receiver", Some(-1..=65535))
                | ("family", Some(0..=2))
                | ("level_at", Some(0..=63))
                | ("wait_us", Some(0..=400000))
                | ("command", Some(0xd2 | 0x92 | 0xaa))
                | ("transaction", Some(0xff | 0x1f | 0x3f | 0x9f))
                | ("report", Some(0 | 3 | 0xcc)) => true,
                ("charging" | "steps" | "cable" | "old" | "strict" | "clamp", _) => value.is_bool(),
                _ => false,
            };
            if !valid {
                return Err(invalid(format!("invalid {key} for {name}")));
            }
        }
        Ok((
            vid,
            pid,
            Self {
                table,
                name,
                fields,
            },
        ))
    }
}

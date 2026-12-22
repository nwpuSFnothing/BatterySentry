use crate::model::{BatteryLevel, BatteryValue, Detail, Reading};
impl Detail {
    pub fn text(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Self::Connected => "Connected via 2.4 GHz",
            Self::DirectCharging => "Receiver connected · charging",
            Self::ReceiverCharging => "Connected via receiver · charging",
            Self::LevelOnly => "Wireless receiver · battery level only",
            Self::Approximate => "Receiver · approximate battery level",
            Self::ReceiverStale => "Cached · receiver has no current reading",
            Self::Cached { seconds } => return format!("Cached · last read {seconds}s ago").into(),
            Self::NoReply => "No reply · wake the device and refresh",
            Self::NoHidReport => "No current HID battery report",
            Self::Expired => "No current reading",
            Self::Io(message) => message,
        }
        .into()
    }
}

impl BatteryLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Empty => "Empty",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::Full => "Full",
        }
    }
}
impl Reading {
    pub fn value_text(&self) -> String {
        match self.value {
            Some(BatteryValue::Percent(n)) => format!("{n}%"),
            Some(BatteryValue::PercentCharging(n)) => format!("{n}% ⚡"),
            Some(BatteryValue::Charging) => "Charging".into(),
            Some(BatteryValue::Level(level)) => level.label().into(),
            None => match self.last_known {
                Some(BatteryValue::Percent(n)) => format!("~{n}%"),
                Some(BatteryValue::PercentCharging(n)) => format!("~{n}%"),
                Some(BatteryValue::Charging) => "~Charging".into(),
                Some(BatteryValue::Level(level)) => format!("~{}", level.label()),
                None => "--".into(),
            },
        }
    }
}

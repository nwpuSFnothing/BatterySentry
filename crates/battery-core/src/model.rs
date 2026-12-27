#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryLevel {
    Empty,
    Low,
    Medium,
    Full,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryValue {
    Percent(u8),
    PercentCharging(u8),
    Charging,
    Level(BatteryLevel),
}
impl BatteryValue {
    pub fn percent(self) -> Option<u8> {
        match self {
            Self::Percent(n) | Self::PercentCharging(n) => Some(n),
            Self::Charging | Self::Level(_) => None,
        }
    }
    pub fn charging(self) -> bool {
        matches!(self, Self::Charging | Self::PercentCharging(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceId(String);

impl DeviceId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for DeviceId {
    fn from(key: String) -> Self {
        Self(key)
    }
}

impl From<&str> for DeviceId {
    fn from(key: &str) -> Self {
        Self(key.to_owned())
    }
}

impl std::fmt::Display for DeviceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    /// Last actual battery measurement, never the time a cached value was replayed.
    pub observed_at: Option<std::time::Instant>,
    pub device_key: DeviceId,
    pub last_known: Option<BatteryValue>,
    pub name: String,
    pub identity: String,
    pub value: Option<BatteryValue>,
    pub detail: Detail,
}

impl Reading {
    pub const TTL: std::time::Duration = std::time::Duration::from_secs(1800);

    /// The observation is still valid at exactly TTL.
    pub fn valid_through(&self) -> Option<std::time::Instant> {
        self.observed_at.map(|at| at + Self::TTL)
    }

    pub fn expire(&mut self, now: std::time::Instant) -> bool {
        if self.valid_through().is_none_or(|end| now <= end) {
            return false;
        }
        self.observed_at = None;
        self.value = None;
        self.last_known = None;
        self.detail = Detail::Expired;
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Detail {
    Connected,
    DirectCharging,
    ReceiverCharging,
    LevelOnly,
    Approximate,
    ReceiverStale,
    Cached { seconds: u64 },
    NoReply,
    NoHidReport,
    Expired,
    Io(String),
}

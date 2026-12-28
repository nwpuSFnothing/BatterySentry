//! Private host/child pipe protocol. One pair of streams per child, never reused.
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fmt,
    io::{self, Read, Write},
    num::NonZeroU64,
    time::Duration,
};

pub const VERSION: u16 = 5;

/// After this interval a caller can report an unknown outcome, not a rollback.
pub const OPERATION_TIMEOUT: Duration = Duration::from_secs(30);

/// Normal client area in logical points, never a maximized outer window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowSize {
    pub width: u32,
    pub height: u32,
}

impl WindowSize {
    pub const MIN: Self = Self {
        width: 360,
        height: 280,
    };
    pub const DEFAULT: Self = Self {
        width: 460,
        height: 444,
    };

    pub fn valid(self) -> bool {
        (Self::MIN.width..=4096).contains(&self.width)
            && (Self::MIN.height..=4096).contains(&self.height)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PackSource {
    #[default]
    Loading,
    BuiltIn,
    External(usize),
    Fallback,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReloadStatus {
    #[default]
    Idle,
    Running,
    Succeeded,
    InvalidPack,
    ReadFailed,
    Unavailable,
}

/// Identifies a committed device catalog, scoped to one host lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PackRevision(NonZeroU64);

impl PackRevision {
    /// Revision assigned to the first usable catalog, including a fallback.
    pub const FIRST: Self = Self(NonZeroU64::MIN);

    /// Returns the revision to commit after a successful catalog replacement.
    ///
    /// # Panics
    /// Panics if the revision sequence has exhausted `u64`.
    pub fn next(self) -> Self {
        Self(
            self.0
                .checked_add(1)
                .expect("catalog revision exhausted u64"),
        )
    }
}

impl fmt::Display for PackRevision {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(out)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Packs {
    pub active: PackSource,
    /// Absent until the initial catalog is ready; failed reloads leave it unchanged.
    pub revision: Option<PackRevision>,
    pub reload: ReloadStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub name: String,
    pub reading: Value,
    pub cached: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Value {
    Percent(u8),
    Charging(Option<u8>),
    Empty,
    Low,
    Medium,
    Full,
    Expired,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub devices: Vec<Device>,
    pub scanning: bool,
    pub failed: bool,
    pub interval: u32,
    pub packs: Packs,
    pub window_size: Option<WindowSize>,
    pub size_save_failed: bool,
}

/// Monotonic, nonzero request number within one front-end pipe session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(pub NonZeroU64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Operation {
    Refresh,
    ReloadPacks,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Rejected {
    Busy,
    Unavailable,
    InvalidRequest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Succeeded,
    Superseded,
    ScanFailed,
    InvalidPack,
    ReadFailed,
    Unavailable,
    Cancelled,
}

/// An accepted request receives a separate terminal reply while its session lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperationReply {
    Accepted,
    Rejected(Rejected),
    Completed(Outcome),
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Host {
    Start {
        version: u16,
        state: Snapshot,
    },
    Update(Snapshot),
    OpenSettings,
    Desktop {
        startup: Option<bool>,
        tray: bool,
    },
    Operation {
        id: RequestId,
        reply: OperationReply,
    },
    Show,
    Toggle,
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Client {
    Ready(u16),
    Applied,
    Shown,
    Closing,
    Run { id: RequestId, operation: Operation },
    SetInterval(u32),
    ReadDesktop,
    SetStartup(bool),
    SetTray(bool),
    SetWindowSize(WindowSize),
    ExitApplication,
}

pub trait Frame: Serialize + DeserializeOwned {
    const LIMIT: usize;

    fn send(&self, mut pipe: impl Write) -> io::Result<()> {
        let payload = serde_json::to_vec(self)?;
        if payload.len() > Self::LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "oversized IPC frame",
            ));
        }
        pipe.write_all(&(payload.len() as u32).to_be_bytes())?;
        pipe.write_all(&payload)?;
        pipe.flush()
    }

    fn receive(mut pipe: impl Read) -> io::Result<Self> {
        let mut header = [0; 4];
        pipe.read_exact(&mut header)?;
        let len = u32::from_be_bytes(header) as usize;
        if len == 0 || len > Self::LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid IPC length",
            ));
        }
        let mut payload = vec![0; len];
        pipe.read_exact(&mut payload)?;
        serde_json::from_slice(&payload).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }
}

impl Frame for Host {
    const LIMIT: usize = 1024 * 1024;
}
impl Frame for Client {
    const LIMIT: usize = 16 * 1024;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_delimited_and_directional() {
        let mut bytes = Vec::new();
        Host::Show.send(&mut bytes).unwrap();
        let request = Client::Run {
            id: RequestId(NonZeroU64::MIN),
            operation: Operation::Refresh,
        };
        request.send(&mut bytes).unwrap();
        assert!(Client::receive(bytes.as_slice()).is_err());
        let mut pipe = bytes.as_slice();
        assert_eq!(Host::receive(&mut pipe).unwrap(), Host::Show);
        assert_eq!(Client::receive(&mut pipe).unwrap(), request);
        assert!(pipe.is_empty());
    }

    #[test]
    fn snapshot_keeps_active_pack_revision_separate_from_reload_status() -> io::Result<()> {
        let update = Host::Update(Snapshot {
            devices: Vec::new(),
            scanning: false,
            failed: false,
            interval: 60,
            packs: Packs {
                active: PackSource::External(1),
                revision: Some(PackRevision::FIRST.next()),
                reload: ReloadStatus::InvalidPack,
            },
            window_size: None,
            size_save_failed: false,
        });
        let mut bytes = Vec::new();
        update.send(&mut bytes)?;
        assert_eq!(Host::receive(bytes.as_slice())?, update);
        Ok(())
    }

    #[test]
    fn rejects_bad_lengths_before_allocation_and_truncation() {
        for len in [0, 16385, u32::MAX] {
            assert_eq!(
                Client::receive(&len.to_be_bytes()[..]).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        assert_eq!(
            Host::receive(&[0, 0, 0, 2, b'{'][..]).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}

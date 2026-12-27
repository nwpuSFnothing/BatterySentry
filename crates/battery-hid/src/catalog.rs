//! One immutable device database per scanner. Reloads are built off to the side.
mod loader;
mod profiles;
use crate::hid::Interface;
pub(crate) use profiles::{CorsairRoute, Model, Table};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    io,
};

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    AtkNkV1,
    AulaPsdV1,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub id: String,
    pub brand: String,
    pub protocol: Protocol,
    vid: u16,
    pid: u16,
    usage_page: u16,
    usage: Option<u16>,
    input_len: u16,
    output_len: u16,
    timeout_ms: u64,
    pub attempts: u8,
    retry_delay_ms: u64,
    #[serde(skip)]
    pub atk: HashMap<(u8, u32), String>,
    #[serde(skip)]
    pub aula: HashMap<[u8; 6], String>,
}
impl Device {
    pub fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.timeout_ms)
    }
    pub fn delay(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.retry_delay_ms)
    }
    fn validate(&self) -> io::Result<()> {
        let allowed = match self.protocol {
            Protocol::AtkNkV1 => {
                self.usage_page == 0xff05 && self.input_len == 64 && self.output_len == 64
            }
            Protocol::AulaPsdV1 => {
                self.usage_page == 0xff02
                    && self.usage == Some(2)
                    && self.input_len == 20
                    && self.output_len == 20
            }
        };
        if !allowed
            || self.vid == 0
            || self.pid == 0
            || !valid_name(&self.brand)
            || self.id.is_empty()
            || self.id.len() > 80
            || !self
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            || !(1..=3).contains(&self.attempts)
            || !(10..=1000).contains(&self.timeout_ms)
            || self.retry_delay_ms > 200
        {
            return Err(invalid(format!(
                "invalid interface, id or query limits for {}",
                self.id
            )));
        }
        Ok(())
    }
}
fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 160 && !name.chars().any(char::is_control)
}
fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    receiver: String,
    name: String,
    cid: Option<u8>,
    mid: Option<Vec<u32>>,
    psd: Option<[u8; 6]>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pack {
    schema_version: u16,
    pack_version: String,
    #[serde(default)]
    devices: Vec<Device>,
    #[serde(default)]
    models: Vec<Identity>,
    #[serde(default)]
    adapters: Vec<toml::Table>,
}

#[derive(Debug, Default)]
pub struct Catalog {
    direct: HashMap<(u16, u16), Device>,
    profiles: HashMap<(u16, u16), Model>,
    omni: HashMap<u16, Model>,
    vendors: HashSet<u16>,
    files: usize,
    fallback: bool,
}
impl Catalog {
    pub fn device(&self, i: &Interface) -> Option<&Device> {
        let d = self.direct.get(&(i.vid, i.pid))?;
        (i.page == d.usage_page
            && d.usage.is_none_or(|u| u == i.usage)
            && i.input_len == d.input_len
            && i.output_len == d.output_len
            && !i.path.to_ascii_lowercase().contains("bth"))
        .then_some(d)
    }
    pub fn candidate(&self, vid: u16, pid: u16) -> bool {
        self.vendors.contains(&vid) || crate::receivers::candidate(vid, pid)
    }
    pub fn profile(&self, vid: u16, pid: u16) -> Option<&Model> {
        self.profiles.get(&(vid, pid))
    }
    pub fn omni(&self, pid: u16) -> Option<&Model> {
        self.omni.get(&pid)
    }
    /// None means a rejected external library caused startup fallback.
    pub fn external_pack_files(&self) -> Option<usize> {
        (!self.fallback).then_some(self.files)
    }
    pub fn status(&self) -> String {
        if self.fallback {
            return "Invalid pack · using built-ins".into();
        }
        if self.files == 0 {
            return "Built-in database".into();
        }
        format!("{} external files", self.files)
    }
    pub fn summary(&self) -> String {
        let identities: usize = self
            .direct
            .values()
            .map(|d| d.atk.len() + d.aula.len())
            .sum();
        format!(
            "schema=1 external_files={} receivers={} identities={identities} adapters={} omni={}",
            self.files,
            self.direct.len(),
            self.profiles.len(),
            self.omni.len()
        )
    }
}

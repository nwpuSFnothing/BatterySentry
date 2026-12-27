//! Validated receiver protocols. Names are resolved independently from battery reads.
use crate::{
    catalog::{Device, Protocol},
    hid::{Interface, Transport},
    model::{BatteryValue, Detail, Reading},
    protocol,
};
use std::{
    io, thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone)]
pub struct DeviceIdentity {
    model: Option<String>,
    code: String,
}
impl DeviceIdentity {
    fn display_name(&self, brand: &str) -> String {
        self.model
            .as_deref()
            .map_or_else(|| format!("{brand} Device"), str::to_owned)
    }
}

impl Device {
    fn identify(&self, t: &Transport) -> io::Result<Option<DeviceIdentity>> {
        if self.protocol == Protocol::AulaPsdV1 {
            return self.identify_aula(t);
        }
        for command in [0x89, 0x4a] {
            if let Some(id) = t.exchange(
                &protocol::atk_identity_request(command),
                |r| protocol::atk_identity_reply(r, command),
                self.timeout(),
            )? {
                return Ok(Some(DeviceIdentity {
                    model: self.atk.get(&(id.company, id.model)).cloned(),
                    code: format!("CID={} MID={}", id.company, id.model),
                }));
            }
        }
        Ok(None)
    }
    fn query(&self, t: &Transport) -> io::Result<Option<BatteryValue>> {
        for attempt in 0..self.attempts {
            if attempt > 0 && !self.delay().is_zero() {
                thread::sleep(self.delay());
            }
            if self.protocol == Protocol::AulaPsdV1 {
                if let Some(v) = t.exchange(
                    &protocol::aula_request(),
                    protocol::aula_reply,
                    self.timeout(),
                )? {
                    return Ok(Some(v));
                }
                continue;
            }
            if let Some(v) = t.exchange(
                &protocol::atk_request(),
                protocol::atk_reply,
                self.timeout(),
            )? {
                let charging = t
                    .exchange(
                        &protocol::atk_charging_request(),
                        protocol::atk_charging_reply,
                        self.timeout(),
                    )
                    .ok()
                    .flatten();
                return Ok(Some(match (v, charging) {
                    (BatteryValue::Percent(n), Some(true)) => BatteryValue::PercentCharging(n),
                    _ => v,
                }));
            }
        }
        Ok(None)
    }
    fn identify_aula(&self, t: &Transport) -> io::Result<Option<DeviceIdentity>> {
        Ok(t.exchange(
            &protocol::aula_identity_request(),
            protocol::aula_identity_reply,
            self.timeout(),
        )?
        .map(|psd| DeviceIdentity {
            model: self.aula.get(&psd).cloned(),
            code: format!(
                "PSD={}",
                psd.iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<Vec<_>>()
                    .join(":")
            ),
        }))
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CachedIdentity {
    identity: Option<DeviceIdentity>,
    checked: Instant,
}

pub(crate) fn scan_interface(
    driver: &Device,
    iface: &Interface,
    cached: Option<&CachedIdentity>,
    now: Instant,
    publish: impl FnOnce(Reading),
) -> (Reading, Option<CachedIdentity>) {
    let mut identity_cache = cached.cloned();
    let mut reading = Reading {
        device_key: iface.path.clone().into(),
        observed_at: None,
        last_known: None,
        name: cached.and_then(|c| c.identity.as_ref()).map_or_else(
            || format!("{} Device", driver.brand),
            |id| id.display_name(&driver.brand),
        ),
        identity: format!("{:04X}:{:04X}", iface.vid, iface.pid),
        value: None,
        detail: Detail::NoReply,
    };
    match Transport::open(iface) {
        Ok(transport) => {
            match driver.query(&transport) {
                Ok(value) => reading.value = value,
                Err(e) => reading.detail = Detail::Io(e.to_string()),
            }
            if let Some(value) = reading.value {
                reading.detail = if value.charging() {
                    Detail::DirectCharging
                } else {
                    Detail::Connected
                };
                publish(reading.clone());
                let reusable = cached.is_some_and(|c| {
                    now.saturating_duration_since(c.checked)
                        < Duration::from_secs(
                            if c.identity.as_ref().is_some_and(|id| id.model.is_some()) {
                                300
                            } else {
                                60
                            },
                        )
                });
                if !reusable {
                    identity_cache = Some(CachedIdentity {
                        // A failed optional identity refresh must not erase a previously known name.
                        identity: driver
                            .identify(&transport)
                            .ok()
                            .flatten()
                            .or_else(|| cached.and_then(|c| c.identity.clone())),
                        checked: now,
                    });
                }
            }
        }
        Err(e) => reading.detail = Detail::Io(e.to_string()),
    }
    if let Some(id) = identity_cache.as_ref().and_then(|c| c.identity.as_ref()) {
        reading.name = id.display_name(&driver.brand);
        reading.identity.push_str(&format!(" · {}", id.code));
    }
    (reading, identity_cache)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_identity_is_generic() {
        let unknown = DeviceIdentity {
            model: None,
            code: "unmapped".into(),
        };
        assert_eq!(unknown.display_name("AULA"), "AULA Device");
    }
}

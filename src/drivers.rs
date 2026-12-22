//! Validated receiver protocols. Names are resolved independently from battery reads.
use crate::{
    hid::{self, Interface, Transport},
    protocol::{self, AtkIdentity, BatteryValue},
};
use std::{
    collections::HashMap,
    io, thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    pub device_key: String,
    pub last_known: Option<BatteryValue>,
    pub name: String,
    pub identity: String,
    pub value: Option<BatteryValue>,
    pub detail: String,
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

#[derive(Debug, Clone)]
pub struct DeviceIdentity {
    model: Option<&'static str>,
    code: String,
}
impl DeviceIdentity {
    fn display_name(&self, brand: &str) -> String {
        self.model
            .map_or_else(|| format!("{brand} Device"), str::to_owned)
    }
}

pub trait DeviceDriver: Sync {
    fn brand(&self) -> &'static str;
    fn matches(&self, iface: &Interface) -> bool;
    fn identify(&self, transport: &Transport) -> io::Result<Option<DeviceIdentity>>;
    fn query(&self, transport: &Transport) -> io::Result<Option<BatteryValue>>;
}
struct Atk;
impl DeviceDriver for Atk {
    fn brand(&self) -> &'static str {
        "ATK"
    }
    fn matches(&self, i: &Interface) -> bool {
        i.vid == 0x373b
            && i.pid == 0x1216
            && i.page == 0xff05
            && i.input_len == 64
            && i.output_len == 64
    }
    fn identify(&self, t: &Transport) -> io::Result<Option<DeviceIdentity>> {
        for command in [0x89, 0x4a] {
            if let Some(id) = t.exchange(
                &protocol::atk_identity_request(command),
                |r| protocol::atk_identity_reply(r, command),
                Duration::from_millis(400),
            )? {
                return Ok(Some(DeviceIdentity {
                    model: atk_model(id),
                    code: format!("CID={} MID={}", id.company, id.model),
                }));
            }
        }
        Ok(None)
    }
    fn query(&self, t: &Transport) -> io::Result<Option<BatteryValue>> {
        for _ in 0..3 {
            if let Some(v) = t.exchange(
                &protocol::atk_request(),
                protocol::atk_reply,
                Duration::from_millis(400),
            )? {
                let charging = t
                    .exchange(
                        &protocol::atk_charging_request(),
                        protocol::atk_charging_reply,
                        Duration::from_millis(400),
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
}

// Read-only identity mapping documented by atkctl's Catalog.mouseIDs.
// Unknown IDs intentionally keep the generic brand name. No PID-only model guesses.
fn atk_model(id: AtkIdentity) -> Option<&'static str> {
    match (id.company, id.model) {
        (2, 4 | 13) => Some("ATK A9 Plus NK"),
        (2, 25) => Some("ATK U2 Plus NK"),
        (2, 5 | 21) => Some("VXE V3 NK"),
        (2, 6 | 30) => Some("VXE V3 PRO NK"),
        (2, 7) => Some("VXE V3 Plus"),
        (2, 15) => Some("VXE V3 PRO Max"),
        (2, 8) => Some("VXE R1 NK"),
        (2, 9 | 31) => Some("VXE R1 S NK"),
        (2, 17) => Some("VXE R1 PRO MAX 2.0 NK"),
        (2, 14) => Some("ATK A9 Pro Max 2.0 NK"),
        (1, 3) => Some("ATK Ghost Ultimate"),
        (8, 1) => Some("ATK ZERO +"),
        _ => None,
    }
}

struct Aula;
impl DeviceDriver for Aula {
    fn brand(&self) -> &'static str {
        "AULA"
    }
    fn matches(&self, i: &Interface) -> bool {
        i.vid == 0x3554
            && i.pid == 0xfa09
            && i.page == 0xff02
            && i.usage == 2
            && i.input_len == 20
            && i.output_len == 20
    }
    fn identify(&self, t: &Transport) -> io::Result<Option<DeviceIdentity>> {
        Ok(t.exchange(
            &protocol::aula_identity_request(),
            protocol::aula_identity_reply,
            Duration::from_secs(1),
        )?
        .map(|psd| DeviceIdentity {
            // Full wireless PSD captured locally; 0x0B uses the wired model table
            // by the user's preference. Keep the prefix and receiver match strict.
            model: aula_model(psd),
            code: format!(
                "PSD={}",
                psd.iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<Vec<_>>()
                    .join(":")
            ),
        }))
    }
    fn query(&self, t: &Transport) -> io::Result<Option<BatteryValue>> {
        for attempt in 0..3 {
            if attempt > 0 {
                thread::sleep(Duration::from_millis(200));
            }
            if let Some(v) = t.exchange(
                &protocol::aula_request(),
                protocol::aula_reply,
                Duration::from_secs(1),
            )? {
                return Ok(Some(v));
            }
        }
        Ok(None)
    }
}
pub fn registry() -> Vec<Box<dyn DeviceDriver>> {
    vec![Box::new(Atk), Box::new(Aula)]
}

fn aula_model(psd: [u8; 6]) -> Option<&'static str> {
    match psd {
        [3, 0, 0, 0, 1, 0x0b] => Some("AULA F87 Pro"),
        [3, 0, 0, 0, 1, 0x58] => Some("AULA F99 Pro"),
        _ => None,
    }
}

#[derive(Debug, Clone)]
struct CachedIdentity {
    identity: Option<DeviceIdentity>,
    checked: Instant,
}

/// The worker owns descriptor/identity caches; query threads only publish messages.
#[derive(Debug, Default)]
pub struct Scanner {
    identities: HashMap<String, CachedIdentity>,
    interfaces: Option<(Vec<Interface>, Instant)>,
    reports: crate::receivers::Reports,
    previous: HashMap<String, (Reading, Instant)>,
    xbox_receiver: bool,
    xbox_checked: Option<Instant>,
    standard_interfaces: Option<Vec<Interface>>,
}
impl Scanner {
    pub fn set_notify(&mut self, notify: impl Fn(Reading) + Send + Sync + 'static) {
        self.reports.set_notify(notify);
    }
    pub fn invalidate_identities(&mut self) {
        self.identities.clear();
        self.interfaces = None;
        self.standard_interfaces = None;
        self.xbox_checked = None;
    }
    pub fn scan(&mut self) -> io::Result<Vec<Reading>> {
        self.scan_with(|_| {})
    }
    pub fn scan_with(&mut self, mut publish: impl FnMut(Reading)) -> io::Result<Vec<Reading>> {
        let now = Instant::now();
        let interfaces = match &self.interfaces {
            Some((infos, at)) if now.saturating_duration_since(*at) < Duration::from_secs(60) => {
                infos.clone()
            }
            _ => {
                let mut infos = hid::enumerate_matching(crate::receivers::candidate)?;
                infos.sort_by(|a, b| a.path.cmp(&b.path));
                infos.dedup_by(|a, b| a.path == b.path);
                self.standard_interfaces = None;
                self.interfaces = Some((infos.clone(), now));
                infos
            }
        };
        self.identities
            .retain(|path, _| interfaces.iter().any(|i| &i.path == path));
        self.reports.sync(&interfaces)?;
        let mut values: HashMap<String, Reading> = self
            .reports
            .readings()
            .into_iter()
            .map(|r| (r.device_key.clone(), r))
            .collect();
        // Keep only attached receiver histories, and do not renew their age on cache reads.
        self.previous.retain(|_, (r, at)| {
            now.saturating_duration_since(*at) <= Duration::from_secs(1800)
                && interfaces.iter().any(|i| {
                    r.device_key == i.path
                        || r.device_key
                            .starts_with(&format!("usb:{}:", crate::receivers::key(i)))
                })
        });
        for (key, (old, _)) in &self.previous {
            if values.contains_key(key) {
                continue;
            }
            let mut cached = old.clone();
            cached.last_known = cached.value.or(cached.last_known);
            cached.value = None;
            cached.detail = "Cached · waiting for receiver".into();
            values.insert(key.clone(), cached);
        }
        enum Message {
            Value(Reading),
            Identity(String, Option<CachedIdentity>),
            Descriptors(Vec<Interface>),
        }
        let drivers = registry();
        let identities = &self.identities;
        let mut next_identities = Vec::new();
        let standard_interfaces = self.standard_interfaces.clone();
        let mut next_standard = None;
        thread::scope(|scope| -> io::Result<()> {
            let (tx, rx) = std::sync::mpsc::channel();
            let mut groups: HashMap<String, Vec<Interface>> = HashMap::new();
            for iface in &interfaces {
                if let Some(driver) = drivers.iter().find(|d| d.matches(iface)) {
                    let driver = driver.as_ref();
                    let sender = tx.clone();
                    let cached = identities.get(&iface.path);
                    thread::Builder::new()
                        .name(format!("query-{}", driver.brand()))
                        .spawn_scoped(scope, move || {
                            let (reading, identity) =
                                scan_interface(driver, iface, cached, now, |r| {
                                    let _ = sender.send(Message::Value(r));
                                });
                            let _ = sender.send(Message::Value(reading));
                            let _ = sender.send(Message::Identity(iface.path.clone(), identity));
                        })?;
                } else if crate::receivers::supported(iface) {
                    groups
                        .entry(crate::receivers::key(iface))
                        .or_default()
                        .push(iface.clone());
                }
            }
            for infos in groups.into_values() {
                let sender = tx.clone();
                thread::Builder::new()
                    .name("receiver-query".into())
                    .spawn_scoped(scope, move || {
                        crate::receivers::query(&infos, &|readings| {
                            for r in readings {
                                let _ = sender.send(Message::Value(r));
                            }
                        });
                    })?;
            }
            let generic = tx.clone();
            thread::Builder::new()
                .name("standard-hid-battery".into())
                .spawn_scoped(scope, move || {
                    let interfaces = standard_interfaces.unwrap_or_else(|| {
                        hid::enumerate_matching(|vid, pid| !crate::receivers::candidate(vid, pid))
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|i| {
                                !i.battery_features.is_empty()
                                    && !i.path.to_ascii_lowercase().contains("bth")
                            })
                            .collect()
                    });
                    for i in &interfaces {
                        let reading = crate::receivers::standard_reading(i);
                        let _ = generic.send(Message::Value(reading));
                    }
                    let _ = generic.send(Message::Descriptors(interfaces));
                })?;
            drop(tx);
            for message in rx {
                match message {
                    Message::Value(reading) => {
                        values.insert(reading.device_key.clone(), reading.clone());
                        publish(reading);
                    }
                    Message::Identity(key, identity) => next_identities.push((key, identity)),
                    Message::Descriptors(interfaces) => next_standard = Some(interfaces),
                }
            }
            Ok(())
        })?;
        self.standard_interfaces = next_standard;
        for reading in self.reports.readings() {
            values.insert(reading.device_key.clone(), reading);
        }
        for (key, identity) in next_identities {
            if let Some(identity) = identity {
                self.identities.insert(key, identity);
            }
        }
        for reading in values.values().filter(|r| r.value.is_some()) {
            self.previous
                .insert(reading.device_key.clone(), (reading.clone(), now));
        }
        if self
            .xbox_checked
            .is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(60))
        {
            self.xbox_receiver = crate::controllers::receiver_present();
            self.xbox_checked = Some(now);
        }
        if self.xbox_receiver {
            for reading in crate::controllers::read(&interfaces) {
                values.insert(reading.device_key.clone(), reading);
            }
        }
        Ok(sorted_readings(values))
    }
}

fn sorted_readings(values: HashMap<String, Reading>) -> Vec<Reading> {
    let mut readings: Vec<_> = values.into_values().collect();
    readings.sort_by(|a, b| a.device_key.cmp(&b.device_key));
    readings
}

#[cfg(test)]
mod regression {
    use super::*;
    use crate::protocol::BatteryLevel;

    fn sample(key: &str, value: Option<BatteryValue>) -> Reading {
        Reading {
            device_key: key.into(),
            name: "Same model".into(),
            identity: String::new(),
            value,
            last_known: None,
            detail: String::new(),
        }
    }

    #[test]
    fn value_text_distinguishes_live_cached_and_missing() {
        use BatteryValue::*;
        assert_eq!(sample("a", None).value_text(), "--");
        for (value, live, cached) in [
            (Percent(0), "0%", "~0%"),
            (PercentCharging(83), "83% ⚡", "~83%"),
            (Charging, "Charging", "~Charging"),
            (Level(BatteryLevel::Low), "Low", "~Low"),
        ] {
            let mut reading = sample("a", Some(value));
            assert_eq!(reading.value_text(), live);
            reading.last_known = reading.value.take();
            assert_eq!(reading.value_text(), cached);
        }
    }

    #[test]
    fn same_model_instances_sort_by_key_and_cache_without_renewing() {
        let mut rows = sorted_readings(
            [("path-b", 21), ("path-a", 84)]
                .into_iter()
                .map(|(key, n)| (key.into(), sample(key, Some(BatteryValue::Percent(n)))))
                .collect(),
        );
        assert_eq!(rows.len(), 2);
        let start = Instant::now();
        let mut cache = ReadingCache::default();
        cache.apply(&mut rows, start);
        for row in &mut rows {
            row.value = None;
        }
        for seconds in [60, 1800] {
            cache.apply(&mut rows, start + Duration::from_secs(seconds));
            assert_eq!(rows[0].value_text(), "~84%");
            assert_eq!(rows[1].value_text(), "~21%");
        }
        cache.apply(&mut rows, start + Duration::from_secs(1801));
        assert!(rows.iter().all(|row| row.value_text() == "--"));
    }
}

fn scan_interface(
    driver: &dyn DeviceDriver,
    iface: &Interface,
    cached: Option<&CachedIdentity>,
    now: Instant,
    publish: impl Fn(Reading),
) -> (Reading, Option<CachedIdentity>) {
    let mut identity_cache = cached.cloned();
    let mut reading = Reading {
        device_key: iface.path.clone(),
        last_known: None,
        name: cached.and_then(|c| c.identity.as_ref()).map_or_else(
            || format!("{} Device", driver.brand()),
            |id| id.display_name(driver.brand()),
        ),
        identity: format!("{:04X}:{:04X}", iface.vid, iface.pid),
        value: None,
        detail: String::new(),
    };
    match Transport::open(iface) {
        Ok(transport) => {
            match driver.query(&transport) {
                Ok(value) => reading.value = value,
                Err(e) => reading.detail = e.to_string(),
            }
            if let Some(value) = reading.value {
                reading.detail = if value.charging() {
                    "Receiver connected · charging"
                } else {
                    "Connected via 2.4 GHz"
                }
                .into();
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
            } else if reading.detail.is_empty() {
                reading.detail = "No reply · wake the device and refresh".into();
            }
        }
        Err(e) => reading.detail = e.to_string(),
    }
    if let Some(id) = identity_cache.as_ref().and_then(|c| c.identity.as_ref()) {
        reading.name = id.display_name(driver.brand());
        reading.identity.push_str(&format!(" · {}", id.code));
    }
    (reading, identity_cache)
}

pub fn scan() -> io::Result<Vec<Reading>> {
    Scanner::default().scan()
}

#[derive(Debug, Default)]
pub struct ReadingCache(HashMap<String, (BatteryValue, Instant)>);
impl ReadingCache {
    pub fn apply(&mut self, readings: &mut [Reading], now: Instant) {
        self.0
            .retain(|key, _| readings.iter().any(|r| &r.device_key == key));
        for reading in readings {
            self.update(reading, now);
        }
    }
    pub fn update(&mut self, reading: &mut Reading, now: Instant) {
        if let Some(value) = reading.value {
            self.0.insert(reading.device_key.clone(), (value, now));
            reading.last_known = None;
        } else if let Some(&(value, time)) = self.0.get(&reading.device_key) {
            let age = now.saturating_duration_since(time);
            reading.last_known = if age <= Duration::from_secs(1800) {
                Some(value)
            } else {
                None
            };
            if reading.last_known.is_some() {
                reading.detail = format!("Cached · last read {}s ago", age.as_secs());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_identity_is_generic_and_cache_isolated() {
        assert_eq!(
            atk_model(AtkIdentity {
                company: 2,
                model: 4
            }),
            Some("ATK A9 Plus NK")
        );
        assert_eq!(aula_model([3, 0, 0, 0, 1, 0x0b]), Some("AULA F87 Pro"));
        assert_eq!(aula_model([3, 0, 0, 0, 2, 0x0b]), None);
        let unknown = DeviceIdentity {
            model: None,
            code: "unmapped".into(),
        };
        assert_eq!(unknown.display_name("AULA"), "AULA Device");
        assert_eq!(
            atk_model(AtkIdentity {
                company: 2,
                model: 13
            }),
            Some("ATK A9 Plus NK")
        );
        assert_eq!(
            atk_model(AtkIdentity {
                company: 2,
                model: 0xffff
            }),
            None
        );
        let now = Instant::now();
        let mut cache = ReadingCache::default();
        let mut readings = vec![Reading {
            device_key: "a".into(),
            last_known: None,
            name: "ATK Device".into(),
            identity: String::new(),
            value: Some(BatteryValue::Percent(83)),
            detail: String::new(),
        }];
        cache.apply(&mut readings, now);
        readings[0].value = None;
        cache.apply(&mut readings, now + Duration::from_secs(60));
        assert_eq!(readings[0].value_text(), "~83%");
        cache.apply(&mut readings, now + Duration::from_secs(1801));
        assert_eq!(readings[0].value_text(), "--");
        readings[0].device_key = "b".into();
        cache.apply(&mut readings, now + Duration::from_secs(60));
        assert_eq!(readings[0].value_text(), "--");
    }
}

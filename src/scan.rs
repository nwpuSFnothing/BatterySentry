use crate::{
    drivers::{CachedIdentity, registry, scan_interface},
    hid::{self, Interface},
    model::{DeviceId, Reading},
};
use std::{
    collections::HashMap,
    io, thread,
    time::{Duration, Instant},
};
mod planner;
mod store;
/// The worker owns descriptor/identity caches; query threads only publish messages.
#[derive(Debug, Default)]
pub struct Scanner {
    identities: HashMap<String, CachedIdentity>,
    interfaces: Option<(Vec<Interface>, Instant)>,
    reports: crate::receivers::Reports,
    store: store::DeviceStore,
    previous: HashMap<DeviceId, (Reading, Instant)>,
    xbox_receiver: bool,
    xbox_checked: Option<Instant>,
    standard_interfaces: Option<Vec<Interface>>,
}
impl Scanner {
    fn discover(&mut self, now: Instant) -> io::Result<Vec<Interface>> {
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
        Ok(interfaces)
    }
    fn execute(
        &mut self,
        interfaces: &[Interface],
        now: Instant,
        values: &mut HashMap<DeviceId, Reading>,
        publish: &mut impl FnMut(Reading),
    ) -> io::Result<()> {
        enum Message {
            Value(Reading, Instant),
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
            let plan = planner::plan(interfaces, &drivers);
            for (iface, driver) in plan.direct {
                let sender = tx.clone();
                let cached = identities.get(&iface.path);
                thread::Builder::new()
                    .name(format!("query-{}", driver.brand()))
                    .spawn_scoped(scope, move || {
                        let (reading, identity) = scan_interface(driver, iface, cached, now, |r| {
                            let _ = sender.send(Message::Value(r, Instant::now()));
                        });
                        let _ = sender.send(Message::Value(reading, Instant::now()));
                        let _ = sender.send(Message::Identity(iface.path.clone(), identity));
                    })?;
            }
            for infos in plan.groups.into_values() {
                let sender = tx.clone();
                thread::Builder::new()
                    .name("receiver-query".into())
                    .spawn_scoped(scope, move || {
                        crate::receivers::query(&infos, &|readings| {
                            for r in readings {
                                let _ = sender.send(Message::Value(r, Instant::now()));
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
                        let _ = generic.send(Message::Value(reading, Instant::now()));
                    }
                    let _ = generic.send(Message::Descriptors(interfaces));
                })?;
            drop(tx);
            for message in rx {
                match message {
                    Message::Value(reading, at) => {
                        if !self.store.active(&reading, at) {
                            continue;
                        }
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
        for (key, identity) in next_identities {
            if let Some(identity) = identity {
                self.identities.insert(key, identity);
            }
        }
        Ok(())
    }

    pub fn pending(&mut self) -> Vec<Reading> {
        self.reports
            .pending()
            .filter_map(|report| self.store.accept(&self.reports.paths, report))
            .collect()
    }
    pub fn set_notify(&mut self, notify: impl Fn() + Send + Sync + 'static) {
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
        let interfaces = self.discover(now)?;
        self.identities
            .retain(|path, _| interfaces.iter().any(|i| &i.path == path));
        self.reports.sync(&interfaces)?;
        self.store.retain_connections(&self.reports.paths);
        let mut values = HashMap::new();
        // Keep only attached receiver histories, and do not renew their age on cache reads.
        self.previous.retain(|_, (r, at)| {
            now.saturating_duration_since(*at) <= Duration::from_secs(1800)
                && interfaces.iter().any(|i| {
                    r.device_key.as_str() == i.path
                        || r.device_key
                            .as_str()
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
        self.execute(&interfaces, now, &mut values, &mut publish)?;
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
        // Only the worker publishes snapshots and deltas. Reports arriving after
        // this drain wake the worker after it has published this snapshot.
        self.pending();
        self.store.overlay(&mut values);
        Ok(sorted_readings(values))
    }
}

fn sorted_readings(values: HashMap<DeviceId, Reading>) -> Vec<Reading> {
    let mut readings: Vec<_> = values.into_values().collect();
    readings.sort_by(|a, b| a.device_key.cmp(&b.device_key));
    readings
}

pub fn scan() -> io::Result<Vec<Reading>> {
    Scanner::default().scan()
}

#[cfg(test)]
mod regression {
    use super::*;
    use crate::{
        drivers::ReadingCache,
        model::{BatteryLevel, BatteryValue},
    };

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
    fn distinct_slots_survive_grouping_with_original_keys() {
        let rows = sorted_readings(
            ["usb:r:slot:2", "usb:r:slot:1", "usb:r:slot:2"]
                .into_iter()
                .map(|key| (DeviceId::from(key.to_owned()), sample(key, None)))
                .collect(),
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].device_key.to_string(), "usb:r:slot:1");
        assert_eq!(rows[1].device_key, DeviceId::from("usb:r:slot:2"));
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

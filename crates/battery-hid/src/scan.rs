use crate::{
    catalog::Catalog,
    drivers::{CachedIdentity, scan_interface},
    hid::{self, Interface},
    model::{DeviceId, Reading},
};
use std::{
    collections::HashMap,
    io,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};
mod planner;
mod standard;
mod store;

/// Distinguishes active query progress from listener updates delivered during a scan.
#[derive(Debug)]
pub enum ScanReading {
    /// A measurement or state change from the current active query.
    Active(Reading),
    /// A measurement or state change from the current listener connection.
    Passive(Reading),
}

/// The worker owns descriptor/identity caches; query threads only publish messages.
#[derive(Debug, Default)]
pub struct Scanner {
    catalog: Catalog,
    shutdown: Option<hid::Shutdown>,
    identities: HashMap<String, CachedIdentity>,
    interfaces: Option<(Vec<Interface>, Instant)>,
    reports: crate::receivers::Reports,
    store: store::DeviceStore,
    xbox_receiver: bool,
    xbox_checked: Option<Instant>,
    standard_interfaces: Option<standard::Groups>,
}
impl Scanner {
    pub fn new() -> Self {
        Self {
            catalog: Catalog::startup(),
            ..Self::default()
        }
    }
    pub fn with_shutdown(shutdown: hid::Shutdown) -> Self {
        Self {
            shutdown: Some(shutdown),
            ..Self::new()
        }
    }
    pub fn external_pack_files(&self) -> Option<usize> {
        self.catalog.external_pack_files()
    }
    pub fn pack_status(&self) -> String {
        self.catalog.status()
    }

    /// Called only between scans, after all scoped query threads have joined.
    pub fn reload(&mut self, root: &std::path::Path) -> io::Result<()> {
        let replacement = Catalog::load(root)?;
        self.catalog = replacement;
        self.invalidate_connections();
        Ok(())
    }

    fn discover(&mut self, now: Instant) -> io::Result<Vec<Interface>> {
        let interfaces = match &self.interfaces {
            Some((infos, at)) if now.saturating_duration_since(*at) < Duration::from_secs(60) => {
                infos.clone()
            }
            _ => {
                let mut infos = hid::enumerate_matching(self.shutdown.as_ref(), |vid, pid| {
                    self.catalog.candidate(vid, pid)
                })?;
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
        publish: &mut impl FnMut(ScanReading),
        read_standard: impl Fn(&Interface) -> Reading + Send + Sync,
    ) -> io::Result<()> {
        enum Message {
            Value(Reading, Instant),
            Identity(String, Option<CachedIdentity>),
            Descriptors(standard::Groups),
            Reports,
        }
        let catalog = &self.catalog;
        let identities = &self.identities;
        let mut next_identities = Vec::new();
        let shutdown = self.shutdown.as_ref();
        // Move the cached descriptors into this scan instead of cloning every path.
        let mut next_standard = self.standard_interfaces.take();
        thread::scope(|scope| -> io::Result<()> {
            let (tx, rx) = mpsc::channel();
            let tx = Arc::new(tx);
            let plan = planner::plan(interfaces, catalog);
            for (iface, driver) in plan.direct {
                let sender = tx.clone();
                let cached = identities.get(&iface.path);
                thread::Builder::new()
                    .name(format!("query-{}", driver.brand))
                    .spawn_scoped(scope, move || {
                        let mut observed = None;
                        let (reading, identity) = scan_interface(driver, iface, cached, now, |r| {
                            let at = Instant::now();
                            observed = Some(at);
                            let _ = sender.send(Message::Value(r, at));
                        });
                        // Optional name lookup is not a second battery observation.
                        let _ = sender.send(Message::Value(
                            reading,
                            observed.unwrap_or_else(Instant::now),
                        ));
                        let _ = sender.send(Message::Identity(iface.path.clone(), identity));
                    })?;
            }
            for infos in plan.groups.into_values() {
                let sender = tx.clone();
                thread::Builder::new()
                    .name("receiver-query".into())
                    .spawn_scoped(scope, move || {
                        crate::receivers::query(&infos, catalog, &|readings| {
                            for r in readings {
                                let _ = sender.send(Message::Value(r, Instant::now()));
                            }
                        });
                    })?;
            }
            if !next_standard
                .as_ref()
                .is_some_and(standard::Groups::is_empty)
            {
                let standard_interfaces = next_standard.take();
                let generic = tx.clone();
                thread::Builder::new()
                    .name("standard-hid-battery".into())
                    .spawn_scoped(scope, move || {
                        let interfaces = match standard_interfaces
                            .map_or_else(|| discover_standard(catalog, shutdown), Ok)
                        {
                            Ok(interfaces) => interfaces,
                            Err(error) => {
                                // Do not cache a failed discovery as an empty descriptor list.
                                eprintln!("Standard HID discovery failed: {error}");
                                return;
                            }
                        };
                        interfaces.query(shutdown, |i| {
                            let reading = read_standard(i);
                            let _ = generic.send(Message::Value(reading, Instant::now()));
                        });
                        let _ = generic.send(Message::Descriptors(interfaces));
                    })?;
            }
            // Register only after all fallible spawns. The listener must never
            // keep a scan alive, or strand reports in a failed scan's inbox.
            let inbox = Arc::downgrade(&tx);
            self.reports.wake_during_scan(move || {
                inbox
                    .upgrade()
                    .is_some_and(|tx| tx.send(Message::Reports).is_ok())
            });
            // Cover reports queued just before the idle-to-scan handover.
            for row in drain_reports(&mut self.reports, &mut self.store) {
                publish(ScanReading::Passive(row));
            }
            drop(tx);
            for message in rx {
                match message {
                    Message::Value(mut reading, at) => {
                        if !self.store.active(&mut reading, at) {
                            continue;
                        }
                        values.insert(reading.device_key.clone(), reading.clone());
                        publish(ScanReading::Active(reading));
                    }
                    Message::Reports => {
                        for row in drain_reports(&mut self.reports, &mut self.store) {
                            // Final overlay supplies the current passive value. Never
                            // revive an earlier active value if the listener is lost.
                            values.remove(&row.device_key);
                            publish(ScanReading::Passive(row));
                        }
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
        drain_reports(&mut self.reports, &mut self.store)
    }
    pub fn set_notify(&mut self, notify: impl Fn() + Send + Sync + 'static) {
        self.reports.set_notify(notify);
    }
    /// A topology change, resume or new catalog invalidates the entire discovery.
    /// Old scoped queries have joined; asynchronous listeners are fenced by ID.
    pub fn invalidate_connections(&mut self) {
        self.reports.invalidate();
        self.store = store::DeviceStore::default();
        self.identities.clear();
        self.interfaces = None;
        self.standard_interfaces = None;
        self.xbox_checked = None;
    }
    pub fn scan(&mut self) -> io::Result<Vec<Reading>> {
        self.scan_with(|_| {})
    }
    pub fn scan_with(&mut self, mut publish: impl FnMut(Reading)) -> io::Result<Vec<Reading>> {
        self.scan_with_origin(|update| match update {
            ScanReading::Active(row) | ScanReading::Passive(row) => publish(row),
        })
    }

    /// Runs a scan, reporting query progress and listener events with their origin.
    ///
    /// # Errors
    /// Returns an error if discovery, worker setup or shutdown interrupts the scan.
    pub fn scan_with_origin(
        &mut self,
        mut publish: impl FnMut(ScanReading),
    ) -> io::Result<Vec<Reading>> {
        let now = Instant::now();
        hid::Shutdown::check(self.shutdown.as_ref())?;
        let interfaces = self.discover(now)?;
        hid::Shutdown::check(self.shutdown.as_ref())?;
        self.identities
            .retain(|path, _| interfaces.iter().any(|i| &i.path == path));
        self.reports.sync(&interfaces)?;
        self.store.retain_connections(&self.reports.paths);
        let mut values = HashMap::new();
        self.execute(
            &interfaces,
            now,
            &mut values,
            &mut publish,
            crate::receivers::standard_reading,
        )?;
        hid::Shutdown::check(self.shutdown.as_ref())?;
        if self
            .xbox_checked
            .is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(60))
        {
            self.xbox_receiver = crate::controllers::receiver_present();
            self.xbox_checked = Some(now);
        }
        if self.xbox_receiver {
            for mut reading in crate::controllers::read(&interfaces) {
                reading.observed_at = reading.value.map(|_| Instant::now());
                values.insert(reading.device_key.clone(), reading);
            }
        }
        // Only the worker publishes snapshots and deltas. Reports arriving after
        // this drain wake the worker after it has published this snapshot.
        for row in self.pending() {
            values.remove(&row.device_key);
        }
        self.store.overlay(&mut values, &interfaces, Instant::now());
        Ok(sorted_readings(values))
    }
}

fn drain_reports(
    reports: &mut crate::receivers::Reports,
    store: &mut store::DeviceStore,
) -> Vec<Reading> {
    use crate::receivers::ListenerEvent;
    let mut rows = Vec::new();
    for event in reports.take_events() {
        match event {
            ListenerEvent::Packet(report) => rows.extend(store.accept(&reports.paths, report)),
            ListenerEvent::Lost { path, generation } => {
                store.disconnect(&mut reports.paths, &path, generation, &mut rows);
            }
        }
    }
    rows
}

fn discover_standard(
    catalog: &Catalog,
    shutdown: Option<&hid::Shutdown>,
) -> io::Result<standard::Groups> {
    let mut interfaces =
        hid::enumerate_matching(shutdown, |vid, pid| !catalog.candidate(vid, pid))?;
    interfaces
        .retain(|i| !i.battery_features.is_empty() && !i.path.to_ascii_lowercase().contains("bth"));
    Ok(standard::Groups::new(interfaces))
}

fn sorted_readings(values: HashMap<DeviceId, Reading>) -> Vec<Reading> {
    let mut readings: Vec<_> = values.into_values().collect();
    readings.sort_by(|a, b| a.device_key.cmp(&b.device_key));
    readings
}

pub fn scan() -> io::Result<Vec<Reading>> {
    Scanner::new().scan()
}

#[cfg(test)]
mod regression {
    use super::*;
    use crate::model::{BatteryLevel, BatteryValue};

    fn sample(key: &str, value: Option<BatteryValue>) -> Reading {
        Reading {
            device_key: key.into(),
            name: "Same model".into(),
            identity: String::new(),
            value,
            observed_at: None,
            last_known: None,
            detail: crate::model::Detail::NoReply,
        }
    }

    #[test]
    fn live_reload_replaces_valid_data_but_rolls_back_invalid_edits() {
        use std::fs;
        let root = std::env::temp_dir().join(format!(
            "BatterySentry-packs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("custom");
        fs::create_dir_all(&dir).unwrap();
        let pack = dir.join("models.toml");
        let iface = Interface {
            path: "usb".into(),
            vid: 0x373b,
            pid: 0x1216,
            page: 0xff05,
            usage: 1,
            input_len: 64,
            output_len: 64,
            feature_len: 0,
            product: String::new(),
            shutdown: None,
            battery_features: vec![],
        };
        let mut scanner = Scanner::default();
        scanner.reload(&root).unwrap();
        let name = |s: &Scanner| s.catalog.device(&iface).unwrap().atk[&(2, 4)].clone();
        assert_eq!(name(&scanner), "ATK A9 Plus NK");
        let data = "schema_version=1\npack_version='test'\n[[models]]\nreceiver='atk-nk-receiver'\ncid=2\nmid=[4]\nname='Local model'";
        fs::write(&pack, data).unwrap();
        scanner.interfaces = Some((vec![iface.clone()], Instant::now()));
        scanner.reload(&root).unwrap();
        assert_eq!(name(&scanner), "Local model");
        assert_eq!(scanner.external_pack_files(), Some(1));
        assert!(scanner.interfaces.is_none());
        scanner.interfaces = Some((vec![iface.clone()], Instant::now()));
        scanner.reports.paths.insert("usb".into(), 5);
        fs::write(&pack, "[[models]").unwrap();
        assert!(scanner.reload(&root).is_err());
        assert_eq!(scanner.external_pack_files(), Some(1));
        assert_eq!(name(&scanner), "Local model");
        assert!(scanner.interfaces.is_some());
        assert_eq!(scanner.reports.paths.get("usb"), Some(&5));
        fs::remove_file(pack).unwrap();
        scanner.reload(&root).unwrap();
        assert!(scanner.reports.paths.is_empty());
        assert_eq!(name(&scanner), "ATK A9 Plus NK");
        assert_eq!(scanner.external_pack_files(), Some(0));
        fs::remove_dir(dir).unwrap();
        fs::remove_dir(root).unwrap();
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
    fn shutdown_prevents_discovery_and_publication() {
        let signal = hid::Shutdown::new().unwrap();
        let mut scanner = Scanner {
            shutdown: Some(signal.clone()),
            ..Scanner::default()
        };
        signal.request().unwrap();
        let err = scanner
            .scan_with(|_| panic!("published after shutdown"))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(scanner.interfaces.is_none());
    }
    #[test]
    fn same_path_reenumeration_drops_history_before_the_first_query() {
        let mut scanner = Scanner::default();
        let now = Instant::now();
        let mut live = sample("same-path", Some(BatteryValue::Percent(75)));
        assert!(scanner.store.active(&mut live, now));
        let mut missing = sample("same-path", None);
        assert!(scanner.store.active(&mut missing, now));
        assert_eq!(missing.value_text(), "~75%");
        scanner.invalidate_connections();
        let mut replacement = sample("same-path", None);
        assert!(scanner.store.active(&mut replacement, now));
        assert_eq!(replacement.value_text(), "--");
        assert_eq!(replacement.observed_at, None);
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
        let mut cache = store::DeviceStore::default();
        for row in &mut rows {
            cache.active(row, start);
        }
        for row in &mut rows {
            row.value = None;
        }
        for seconds in [60, 1800] {
            for row in &mut rows {
                cache.active(row, start + Duration::from_secs(seconds));
            }
            assert_eq!(rows[0].value_text(), "~84%");
            assert_eq!(rows[1].value_text(), "~21%");
        }
        for row in &mut rows {
            cache.active(row, start + Duration::from_secs(1801));
        }
        assert!(rows.iter().all(|row| row.value_text() == "--"));
    }
}

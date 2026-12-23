use crate::{
    model::{Detail, DeviceId, Reading},
    receivers::Report,
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
const TTL: Duration = Duration::from_secs(1800);

/// Owned by the scanner. Neither the HID reader nor the window writes this state.
#[derive(Debug, Default)]
pub(super) struct DeviceStore {
    passive: HashMap<DeviceId, Report>,
    history: HashMap<DeviceId, (Reading, Instant)>,
}
impl DeviceStore {
    pub fn clear_active(&mut self) {
        self.history.clear();
    }
    pub fn retain_connections(&mut self, paths: &HashMap<String, u64>) {
        self.passive
            .retain(|_, r| paths.get(&r.path) == Some(&r.generation));
    }
    pub fn accept(&mut self, paths: &HashMap<String, u64>, report: Report) -> Option<Reading> {
        let id = &report.row.device_key;
        if paths.get(&report.path) != Some(&report.generation)
            || self.passive.get(id).is_some_and(|r| r.at > report.at)
            || self.history.get(id).is_some_and(|(_, at)| *at > report.at)
        {
            return None;
        }
        let row = report.row.clone();
        self.history.remove(id);
        self.passive.insert(id.clone(), report);
        Some(row)
    }
    pub fn active(&mut self, row: &mut Reading, at: Instant) -> bool {
        let id = &row.device_key;
        // Multiple collections can publish the same key. Equal timestamps are
        // allowed because a later identity lookup enriches the original sample.
        if self
            .history
            .get(id)
            .is_some_and(|(_, observed)| *observed > at)
            || self
                .passive
                .get(id)
                .is_some_and(|r| r.at > at || row.value.is_none())
        {
            return false;
        }
        if row.value.is_some() {
            row.last_known = None;
            self.history.insert(id.clone(), (row.clone(), at));
            self.passive.remove(id);
        } else if let Some((last, observed)) = self.history.get(id) {
            let age = at.saturating_duration_since(*observed);
            row.last_known = last.value.filter(|_| age <= TTL);
            if row.last_known.is_some() {
                row.detail = Detail::Cached {
                    seconds: age.as_secs(),
                };
            }
        }
        true
    }
    pub fn overlay(
        &mut self,
        values: &mut HashMap<DeviceId, Reading>,
        interfaces: &[crate::hid::Interface],
        now: Instant,
    ) {
        self.history.retain(|id, (old, at)| {
            let age = now.saturating_duration_since(*at);
            if age > TTL {
                if let Some(row) = values.get_mut(id)
                    && row.value.is_none()
                {
                    row.last_known = None;
                    row.detail = Detail::Expired;
                }
                return false;
            }
            if values.contains_key(id) {
                return true;
            }
            if !interfaces.iter().any(|i| {
                id.as_str() == i.path
                    || id
                        .as_str()
                        .starts_with(&format!("usb:{}:", crate::receivers::key(i)))
            }) {
                return false;
            }
            let mut cached = old.clone();
            cached.last_known = cached.value.take();
            cached.detail = Detail::Cached {
                seconds: age.as_secs(),
            };
            values.insert(id.clone(), cached);
            true
        });
        for (id, r) in &self.passive {
            values.insert(id.clone(), r.row.clone());
        }
    }
}
#[cfg(test)]
mod ordering {
    use super::*;
    use crate::model::BatteryValue;
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };

    fn sample(n: u8) -> Reading {
        Reading {
            device_key: "usb:test:device".into(),
            name: "fixture".into(),
            identity: String::new(),
            value: Some(BatteryValue::Percent(n)),
            last_known: None,
            detail: Detail::Connected,
        }
    }
    #[test]
    fn removed_active_history_cannot_leak_to_another_instance_or_reconnect() {
        let now = Instant::now();
        let mut store = DeviceStore::default();
        store.active(&mut sample(83), now);
        let mut missing = sample(0);
        missing.value = None;
        let mut other = missing.clone();
        other.device_key = "other".into();
        store.active(&mut other, now);
        assert_eq!(other.value_text(), "--");
        store.overlay(&mut HashMap::new(), &[], now);
        store.active(&mut missing, now);
        assert_eq!(missing.value_text(), "--");
    }
    fn report(generation: u64, at: Instant, n: u8) -> Report {
        Report {
            path: "path".into(),
            generation,
            at,
            row: sample(n),
        }
    }
    #[test]
    fn queued_removal_rejects_old_report_even_after_reconnect() {
        let mut store = DeviceStore::default();
        let (tx, rx) = mpsc::channel();
        let now = Instant::now();
        let mut paths = HashMap::from([("path".into(), 1)]);
        store.accept(&paths, report(1, now, 80));
        tx.send(report(1, now, 79)).unwrap();
        paths.clear();
        store.retain_connections(&paths);
        assert!(store.passive.is_empty());
        paths.insert("path".into(), 2);
        assert!(store.accept(&paths, rx.recv().unwrap()).is_none());
        assert_eq!(store.accept(&paths, report(2, now, 81)), Some(sample(81)));
    }
    #[test]
    fn reordered_active_results_do_not_replace_a_newer_observation() {
        let mut store = DeviceStore::default();
        let old = Instant::now();
        let new = old + Duration::from_millis(1);
        assert!(store.active(&mut sample(79), new));
        assert!(!store.active(&mut sample(80), old));
        let mut named = sample(79);
        named.name = "resolved".into();
        assert!(store.active(&mut named, new));
        let mut missing = sample(0);
        missing.value = None;
        assert!(store.active(&mut missing, new + Duration::from_secs(1)));
        assert_eq!(missing.value_text(), "~79%");
    }

    #[test]
    fn newer_notification_survives_old_snapshot() {
        let mut store = DeviceStore::default();
        let old = Instant::now();
        let new = old + Duration::from_millis(1);
        let paths = HashMap::from([("path".into(), 1)]);
        let mut snapshot = HashMap::from([(sample(80).device_key, sample(80))]);
        assert_eq!(store.accept(&paths, report(1, new, 79)), Some(sample(79)));
        assert!(store.accept(&paths, report(1, old, 80)).is_none());
        assert!(!store.active(&mut sample(80), old));
        store.overlay(&mut snapshot, &[], new);
        assert_eq!(snapshot[&sample(80).device_key], sample(79));
    }
}

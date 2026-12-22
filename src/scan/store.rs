use crate::{
    model::{DeviceId, Reading},
    receivers::Report,
};
use std::{collections::HashMap, time::Instant};

/// Owned by the scanner. Neither the HID reader nor the window writes this state.
#[derive(Debug, Default)]
pub(super) struct DeviceStore {
    passive: HashMap<DeviceId, Report>,
    active_at: HashMap<DeviceId, Instant>,
}
impl DeviceStore {
    pub fn retain_connections(&mut self, paths: &HashMap<String, u64>) {
        self.passive
            .retain(|_, r| paths.get(&r.path) == Some(&r.generation));
    }
    pub fn accept(&mut self, paths: &HashMap<String, u64>, report: Report) -> Option<Reading> {
        let id = &report.row.device_key;
        if paths.get(&report.path) != Some(&report.generation)
            || self.passive.get(id).is_some_and(|r| r.at > report.at)
            || self.active_at.get(id).is_some_and(|at| *at > report.at)
        {
            return None;
        }
        let row = report.row.clone();
        self.passive.insert(id.clone(), report);
        Some(row)
    }
    pub fn active(&mut self, row: &Reading, at: Instant) -> bool {
        let id = &row.device_key;
        if self
            .passive
            .get(id)
            .is_some_and(|r| r.at > at || row.value.is_none())
        {
            return false;
        }
        if row.value.is_some() {
            self.active_at.insert(id.clone(), at);
            self.passive.remove(id);
        }
        true
    }
    pub fn overlay(&mut self, values: &mut HashMap<DeviceId, Reading>) {
        self.active_at.retain(|id, _| values.contains_key(id));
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
            detail: String::new(),
        }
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
    fn newer_notification_survives_old_snapshot() {
        let mut store = DeviceStore::default();
        let old = Instant::now();
        let new = old + Duration::from_millis(1);
        let paths = HashMap::from([("path".into(), 1)]);
        let mut snapshot = HashMap::from([(sample(80).device_key, sample(80))]);
        assert_eq!(store.accept(&paths, report(1, new, 79)), Some(sample(79)));
        assert!(store.accept(&paths, report(1, old, 80)).is_none());
        assert!(!store.active(&sample(80), old));
        store.overlay(&mut snapshot);
        assert_eq!(snapshot[&sample(80).device_key], sample(79));
    }
}

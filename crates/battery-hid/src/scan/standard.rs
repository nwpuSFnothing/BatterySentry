//! Standard HID collections on one receiver share a device key. Only independent
//! receivers may overlap; retain enumeration order within each receiver.
use crate::{
    hid::{Interface, Shutdown},
    receivers,
};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

#[derive(Debug)]
pub(super) struct Groups(Vec<Vec<Interface>>);

impl Groups {
    pub fn new(interfaces: Vec<Interface>) -> Self {
        let mut indices = HashMap::new();
        let mut groups: Vec<Vec<Interface>> = Vec::new();
        for iface in interfaces {
            let index = *indices.entry(receivers::key(&iface)).or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
            groups[index].push(iface);
        }
        Self(groups)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Reuse the discovery thread and, only for multiple receivers, borrow one
    /// helper for this scan. Neither lane waits for the other to publish a row.
    pub fn query(&self, shutdown: Option<&Shutdown>, read: impl Fn(&Interface) + Sync) {
        let next = AtomicUsize::new(0);
        let run = || {
            while let Some(group) = self.0.get(next.fetch_add(1, Ordering::Relaxed)) {
                for iface in group {
                    if shutdown.is_some_and(Shutdown::requested) {
                        return;
                    }
                    read(iface);
                }
            }
        };
        if self.0.len() < 2 {
            run();
            return;
        }
        thread::scope(|scope| {
            if let Err(e) = thread::Builder::new()
                .name("standard-hid-helper".into())
                .spawn_scoped(scope, run)
            {
                // The discovery thread can still drain the entire queue.
                eprintln!("Standard HID helper unavailable: {e}");
            }
            run();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{Mutex, mpsc},
        time::Duration,
    };

    fn iface(instance: &str, mi: u8) -> Interface {
        Interface {
            path: format!("hid#vid_0001&mi_{mi}#{instance}&000{mi}"),
            vid: 1,
            pid: 1,
            page: 0,
            usage: 0,
            input_len: 0,
            output_len: 0,
            feature_len: 8,
            product: instance.into(),
            shutdown: None,
            battery_features: Vec::new(),
        }
    }

    #[test]
    fn blocked_receiver_does_not_hold_up_other_groups_or_reorder_its_collections() {
        let groups = Groups::new(vec![
            iface("slow", 1),
            iface("a", 1),
            iface("slow", 2),
            iface("b", 1),
        ]);
        let (sent, received) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let wait = Mutex::new(wait);
        let timeout = Duration::from_secs(3);
        thread::scope(|scope| {
            let scan = scope.spawn(|| {
                groups.query(None, |i| {
                    if i.path == iface("slow", 1).path {
                        wait.lock().unwrap().recv_timeout(timeout).unwrap();
                    }
                    sent.send((i.path.clone(), thread::current().id())).unwrap();
                });
            });
            let first = received.recv_timeout(timeout).unwrap();
            let second = received.recv_timeout(timeout).unwrap();
            assert_eq!(first.0, iface("a", 1).path);
            assert_eq!(second.0, iface("b", 1).path);
            assert_eq!(first.1, second.1);
            assert!(!scan.is_finished());
            release.send(()).unwrap();
            scan.join().unwrap();
            let remaining: Vec<_> = received.try_iter().collect();
            assert_eq!(remaining.len(), 2);
            assert_eq!(remaining[0].0, iface("slow", 1).path);
            assert_eq!(remaining[1].0, iface("slow", 2).path);
            assert_eq!(remaining[0].1, remaining[1].1);
            assert_ne!(remaining[0].1, first.1);
        });
    }

    #[test]
    fn scanner_publishes_healthy_rows_before_a_slow_query_returns_and_reuses_groups() {
        use crate::{
            ScanReading, Scanner,
            model::{BatteryValue, Detail, Reading},
        };
        use std::time::Instant;
        let mut scanner = Scanner {
            standard_interfaces: Some(Groups::new(vec![iface("slow", 1), iface("fast", 1)])),
            ..Scanner::default()
        };
        for percent in [61, 60] {
            let (release, wait) = mpsc::channel();
            let wait = Mutex::new(wait);
            let mut published = Vec::new();
            let mut values = HashMap::new();
            scanner
                .execute(
                    &[],
                    Instant::now(),
                    &mut values,
                    &mut |update| {
                        let ScanReading::Active(row) = update else {
                            panic!("expected active query progress");
                        };
                        if row.name == "fast" {
                            assert_eq!(row.value, Some(BatteryValue::Percent(percent)));
                            release.send(()).unwrap();
                        }
                        published.push(row.name);
                    },
                    |i| {
                        let slow = i.product == "slow";
                        if slow {
                            wait.lock()
                                .unwrap()
                                .recv_timeout(Duration::from_secs(3))
                                .unwrap();
                        }
                        Reading {
                            device_key: i.path.clone().into(),
                            name: i.product.clone(),
                            identity: String::new(),
                            value: (!slow).then_some(BatteryValue::Percent(percent)),
                            detail: if slow {
                                Detail::NoHidReport
                            } else {
                                Detail::Connected
                            },
                            observed_at: None,
                            last_known: None,
                        }
                    },
                )
                .unwrap();
            assert_eq!(published, ["fast", "slow"]);
            assert_eq!(values.len(), 2);
            assert!(scanner.standard_interfaces.is_some());
        }
    }

    #[test]
    fn passive_reports_wake_a_blocked_scan_then_return_to_the_idle_worker() {
        use crate::{
            ScanReading, Scanner,
            model::{BatteryValue, Detail, Reading},
            receivers::{ListenerEvent, Report},
        };
        use std::time::Instant;
        let mut scanner = Scanner {
            standard_interfaces: Some(Groups::new(vec![iface("blocked", 1)])),
            ..Scanner::default()
        };
        let (idle, wakes) = mpsc::channel();
        scanner.set_notify(move || idle.send(()).unwrap());
        scanner.reports.paths.insert("path".into(), 2);
        let deliver = scanner.reports.listener_channel();
        let row = |n: Option<u8>| Reading {
            device_key: "same".into(),
            name: "receiver".into(),
            identity: String::new(),
            value: n.map(BatteryValue::Percent),
            observed_at: n.map(|_| Instant::now()),
            last_known: None,
            detail: if n.is_some() {
                Detail::Connected
            } else {
                Detail::NoReply
            },
        };
        let report = |generation, n| {
            deliver(ListenerEvent::Packet(Report {
                path: "path".into(),
                generation,
                at: Instant::now(),
                row: row(Some(n)),
            }))
        };
        // The first report is queued before execute installs the scan wake.
        report(2, 70);
        wakes.try_recv().unwrap();
        let (ack, rx) = mpsc::channel();
        let rx = Mutex::new(rx);
        let wait = || {
            rx.lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
        };
        let mut values = HashMap::new();
        let mut published = Vec::new();
        scanner
            .execute(
                &[],
                Instant::now(),
                &mut values,
                &mut |update| {
                    let ScanReading::Passive(reading) = update else {
                        panic!("both prequeued and mid-scan listener updates stay passive");
                    };
                    published.push(reading.value_text());
                    ack.send(()).unwrap();
                },
                |_| {
                    wait();
                    report(1, 5); // stale generation
                    report(2, 69);
                    wait(); // cannot finish until the scanner publishes the new reading
                    row(None)
                },
            )
            .unwrap();
        assert_eq!(published, ["70%", "69%"]);
        assert!(wakes.try_recv().is_err());
        scanner.store.overlay(&mut values, &[], Instant::now());
        assert_eq!(values[&row(None).device_key].value_text(), "69%");
        report(2, 68);
        report(2, 67);
        assert_eq!(wakes.try_iter().count(), 1);
        let idle_rows = scanner.pending();
        assert_eq!(idle_rows.len(), 1);
        assert_eq!(idle_rows[0].value_text(), "67%");
        assert!(scanner.pending().is_empty());

        // A lost listener must also wake the next scan. Seed an older row as if
        // another collection had already contributed it to this snapshot.
        report(2, 66);
        wakes.try_recv().unwrap();
        let mut updates = Vec::new();
        scanner
            .execute(
                &[],
                Instant::now(),
                &mut values,
                &mut |update| {
                    let (origin, reading) = match update {
                        ScanReading::Active(row) => ("active", row),
                        ScanReading::Passive(row) => ("passive", row),
                    };
                    updates.push((origin, reading.value_text()));
                    ack.send(()).unwrap();
                },
                |_| {
                    wait();
                    deliver(ListenerEvent::Lost {
                        path: "path".into(),
                        generation: 2,
                    });
                    wait();
                    let mut other = row(Some(32));
                    other.device_key = "other".into();
                    other
                },
            )
            .unwrap();
        let updates: Vec<_> = updates
            .iter()
            .map(|(source, text)| (*source, text.as_str()))
            .collect();
        assert_eq!(
            updates,
            [("passive", "66%"), ("passive", "--"), ("active", "32%")]
        );
        scanner.store.overlay(&mut values, &[], Instant::now());
        assert!(!values.contains_key(&row(None).device_key));
        assert!(wakes.try_recv().is_err());
    }

    #[test]
    fn one_receiver_reuses_caller_and_stops_between_collections() {
        let groups = Groups::new(vec![iface("same", 1), iface("same", 2)]);
        let caller = thread::current().id();
        let stop = Shutdown::new().unwrap();
        groups.query(Some(&stop), |i| {
            assert_eq!(thread::current().id(), caller);
            assert_eq!(i.path, iface("same", 1).path);
            stop.request().unwrap();
        });
        assert!(stop.requested());
    }
}

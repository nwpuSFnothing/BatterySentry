use super::worker::{Event, ScanId, Source};
use crate::model::Reading;
use battery_ipc::Outcome;
use std::io;

const LIMIT: usize = 32;

pub(super) struct Batch {
    /// A superseded scan still releases the refresh queue, without replacing data.
    pub result: Option<io::Result<Vec<Reading>>>,
    pub complete: Option<Outcome>,
}

/// Each enqueue already posts a wakeup, so the next batch has its own message.
pub(super) fn drain(
    current: &[Reading],
    source: Option<Source>,
    mut active: Option<ScanId>,
    events: impl Iterator<Item = Event>,
) -> Option<Batch> {
    let mut result: Option<io::Result<Vec<Reading>>> = None;
    let mut complete = None;
    let mut needs_sort = false;
    for event in events.take(LIMIT) {
        let row = match event {
            Event::Finished(scan, snapshot) if active == Some(scan.id) => {
                active = None;
                // Even a superseded source finishes its own scan, not anyone else's.
                complete = Some(if source == Some(scan.source) {
                    let outcome = if snapshot.is_ok() {
                        Outcome::Succeeded
                    } else {
                        Outcome::ScanFailed
                    };
                    result = Some(snapshot);
                    needs_sort = false;
                    outcome
                } else {
                    Outcome::Superseded
                });
                continue;
            }
            Event::Active(scan, row) if active == Some(scan.id) && source == Some(scan.source) => {
                row
            }
            Event::Passive(origin, row) if source == Some(origin) => row,
            _ => continue,
        };
        let mut rows = result
            .take()
            .unwrap_or_else(|| Ok(current.to_vec()))
            .unwrap_or_default();
        if let Some(prev) = rows.iter_mut().find(|r| r.device_key == row.device_key) {
            *prev = row;
        } else {
            rows.push(row);
            needs_sort = true;
        }
        result = Some(Ok(rows));
    }
    if complete.is_none() && result.is_none() {
        return None;
    }
    if needs_sort && let Some(Ok(rows)) = &mut result {
        rows.sort_by(|a, b| a.device_key.cmp(&b.device_key));
    }
    Some(Batch { result, complete })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::worker::Scan,
        model::{BatteryValue, Detail},
    };
    use battery_ipc::PackRevision;
    use std::sync::mpsc;

    fn row(key: &str, n: u8) -> Reading {
        Reading {
            device_key: key.into(),
            name: key.into(),
            identity: String::new(),
            value: Some(BatteryValue::Percent(n)),
            observed_at: None,
            last_known: None,
            detail: Detail::Connected,
        }
    }

    fn scan(id: u64, generation: u64, packs: PackRevision) -> Scan {
        Scan {
            id: ScanId(id),
            source: Source { generation, packs },
        }
    }
    #[test]
    fn deadlines_advance_without_a_scan_or_panel_and_catch_up_after_sleep() {
        use super::super::expire_rows;
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let gap = Duration::from_secs(60);
        let end = start + Reading::TTL;
        let mut rows = [row("a", 80), row("b", 25)];
        rows[0].observed_at = Some(start);
        rows[0].last_known = rows[0].value.take();
        rows[1].observed_at = Some(start + gap);
        assert_eq!(expire_rows(&mut rows, end), (false, Some(Duration::ZERO)));
        assert_eq!(rows[0].value_text(), "~80%");
        let tick = Duration::from_millis(1);
        assert_eq!(expire_rows(&mut rows, end + tick), (true, Some(gap - tick)));
        assert_eq!(rows[0].detail, Detail::Expired);
        assert_eq!(rows[0].value_text(), "--");
        assert_eq!(rows[1].value_text(), "25%");
        let resumed = end + Reading::TTL;
        assert_eq!(expire_rows(&mut rows, resumed), (true, None));
        assert_eq!(rows[1].value_text(), "--");
        assert_eq!(expire_rows(&mut rows, resumed), (false, None));
    }
    #[test]
    fn old_generation_cannot_replace_a_reconnected_device_or_stall_refresh() {
        use battery_core::refresh::{RefreshState, Request};
        let current = [row("same-path", 81)];
        let active = scan(1, 7, PackRevision::FIRST);
        let source = Some(Source {
            generation: 8,
            ..active.source
        });
        let stale = || Event::Active(active, row("same-path", 12));
        assert!(drain(&current, source, Some(active.id), [stale()].into_iter()).is_none());
        for end in [
            Ok(vec![row("same-path", 11)]),
            Err(io::Error::other("removed")),
        ] {
            let mut state = RefreshState::RescanQueued;
            let events = [stale(), Event::Finished(active, end)];
            let batch = drain(&current, source, Some(active.id), events.into_iter()).unwrap();
            assert!(batch.result.is_none());
            assert_eq!(batch.complete, Some(Outcome::Superseded));
            assert!(state.finish());
            assert!(state.request(|r| r == Request::Rescan));
        }
    }

    #[test]
    fn previous_scan_cannot_update_or_finish_the_next_in_the_same_generation() {
        let old = scan(1, 7, PackRevision::FIRST);
        let current = scan(2, 7, PackRevision::FIRST);
        let events = [
            Event::Finished(old, Err(io::Error::other("late failure"))),
            Event::Active(current, row("a", 81)),
            Event::Active(old, row("a", 12)),
        ];
        let batch = drain(
            &[],
            Some(current.source),
            Some(current.id),
            events.into_iter(),
        )
        .unwrap();
        assert_eq!(batch.complete, None);
        assert_eq!(batch.result.unwrap().unwrap()[0].value_text(), "81%");
    }

    #[test]
    fn old_catalog_results_are_fenced_independently_of_the_connection_generation() {
        let old = scan(1, 7, PackRevision::FIRST);
        let current = Source {
            packs: PackRevision::FIRST.next(),
            ..old.source
        };
        let events = [
            Event::Passive(current, row("a", 80)),
            Event::Passive(old.source, row("a", 9)),
            Event::Active(old, row("a", 10)),
            Event::Finished(old, Ok(vec![row("a", 11)])),
        ];
        let batch = drain(&[], Some(current), Some(old.id), events.into_iter()).unwrap();
        assert_eq!(batch.complete, Some(Outcome::Superseded));
        assert_eq!(batch.result.unwrap().unwrap()[0].value_text(), "80%");
    }

    #[test]
    fn after_completion_only_listener_updates_can_change_the_snapshot() {
        let scan = scan(7, 1, PackRevision::FIRST);
        let events = [
            Event::Finished(scan, Ok(vec![row("a", 80)])),
            Event::Finished(scan, Err(io::Error::other("duplicate completion"))),
            Event::Active(scan, row("a", 12)),
            Event::Passive(scan.source, row("a", 79)),
        ];
        let batch = drain(&[], Some(scan.source), Some(scan.id), events.into_iter()).unwrap();
        assert_eq!(batch.complete, Some(Outcome::Succeeded));
        assert_eq!(batch.result.unwrap().unwrap()[0].value_text(), "79%");
    }
    #[test]
    fn later_passive_data_does_not_hide_an_active_scan_failure() {
        let scan = scan(1, 1, PackRevision::FIRST);
        let events = [
            Event::Finished(scan, Err(io::Error::other("scan failed"))),
            Event::Passive(scan.source, row("a", 80)),
        ];
        let batch = drain(&[], Some(scan.source), Some(scan.id), events.into_iter()).unwrap();
        assert_eq!(batch.complete, Some(Outcome::ScanFailed));
        assert_eq!(batch.result.unwrap().unwrap()[0].value_text(), "80%");
    }

    #[test]
    fn overflow_keeps_completion_and_orders_the_next_batch() {
        let (tx, rx) = mpsc::channel();
        let scan = scan(1, 1, PackRevision::FIRST);
        for _ in 0..LIMIT - 1 {
            tx.send(Event::Active(scan, row("old", 10))).unwrap();
        }
        tx.send(Event::Finished(scan, Ok(vec![row("b", 80)])))
            .unwrap();
        tx.send(Event::Passive(scan.source, row("b", 79))).unwrap();
        tx.send(Event::Passive(scan.source, row("a", 50))).unwrap();
        let first = drain(&[], Some(scan.source), Some(scan.id), rx.try_iter()).unwrap();
        assert_eq!(first.complete, Some(Outcome::Succeeded));
        let rows = first.result.unwrap().unwrap();
        assert_eq!(rows.len(), 1);
        let anchor = rows[0].device_key.clone();
        let next = drain(&rows, Some(scan.source), None, rx.try_iter()).unwrap();
        assert_eq!(next.complete, None);
        let rows = next.result.unwrap().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].device_key, anchor);
        assert_eq!(rows[1].value_text(), "79%");
        assert!(drain(&rows, Some(scan.source), None, rx.try_iter()).is_none());
    }
}

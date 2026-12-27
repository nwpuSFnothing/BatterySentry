use super::worker::ScanResult;
use crate::model::Reading;
use std::io;

const LIMIT: usize = 32;

pub(super) struct Batch {
    pub result: io::Result<Vec<Reading>>,
    pub complete: bool,
}

/// Each enqueue already posts a wakeup, so the next batch has its own message.
pub(super) fn drain(
    current: &[Reading],
    events: impl Iterator<Item = io::Result<ScanResult>>,
) -> Option<Batch> {
    let mut result: Option<io::Result<Vec<Reading>>> = None;
    let mut complete = false;
    let mut needs_sort = false;
    for event in events.take(LIMIT) {
        match event {
            Err(e) => {
                complete = true;
                result = Some(Err(e));
                needs_sort = false;
            }
            Ok(snapshot) if snapshot.complete => {
                complete = true;
                result = Some(Ok(snapshot.values));
                needs_sort = false;
            }
            Ok(delta) => {
                let mut rows = result
                    .take()
                    .unwrap_or_else(|| Ok(current.to_vec()))
                    .unwrap_or_default();
                for row in delta.values {
                    if let Some(prev) = rows.iter_mut().find(|r| r.device_key == row.device_key) {
                        *prev = row;
                    } else {
                        rows.push(row);
                        needs_sort = true;
                    }
                }
                result = Some(Ok(rows));
            }
        }
    }
    let mut result = result?;
    if needs_sort && let Ok(rows) = &mut result {
        rows.sort_by(|a, b| a.device_key.cmp(&b.device_key));
    }
    Some(Batch { result, complete })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BatteryValue, Detail};
    use std::sync::mpsc;
    fn event(key: &str, n: u8, complete: bool) -> ScanResult {
        ScanResult {
            complete,
            values: vec![Reading {
                device_key: key.into(),
                name: key.into(),
                identity: String::new(),
                value: Some(BatteryValue::Percent(n)),
                observed_at: None,
                last_known: None,
                detail: Detail::Connected,
            }],
        }
    }
    #[test]
    fn deadlines_advance_without_a_scan_or_panel_and_catch_up_after_sleep() {
        use super::super::expire_rows;
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let gap = Duration::from_secs(60);
        let end = start + Reading::TTL;
        let mut rows = event("a", 80, false).values;
        rows.extend(event("b", 25, false).values);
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
    fn overflow_keeps_completion_and_orders_the_next_batch() {
        let (tx, rx) = mpsc::channel();
        for _ in 0..LIMIT - 2 {
            tx.send(Ok(event("old", 10, false))).unwrap();
        }
        tx.send(Err(io::Error::other("offline"))).unwrap();
        tx.send(Ok(event("b", 80, true))).unwrap();
        tx.send(Ok(event("b", 79, false))).unwrap();
        tx.send(Ok(event("a", 50, false))).unwrap();
        let first = drain(&[], rx.try_iter()).unwrap();
        assert!(first.complete);
        let rows = first.result.unwrap();
        assert_eq!(rows.len(), 1);
        let anchor = rows[0].device_key.clone();
        let next = drain(&rows, rx.try_iter()).unwrap();
        assert!(!next.complete);
        let rows = next.result.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].device_key, anchor);
        assert_eq!(rows[1].value_text(), "79%");
        assert!(drain(&rows, rx.try_iter()).is_none());
    }
}

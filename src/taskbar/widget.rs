//! Direct2D/DirectWrite content for the layered taskbar window.
use super::{
    renderer::{Bounds, Canvas},
    theme::*,
};
use crate::model::Reading;

/// Only the two visible rows and overflow count contribute to the widget's pixels.
pub fn content_changed(previous: &[Reading], next: &[Reading]) -> bool {
    previous.len() != next.len()
        || previous.iter().zip(next).take(2).any(|(a, b)| {
            a.name != b.name
                || a.value != b.value
                || (a.value.is_none() && a.last_known != b.last_known)
        })
}

pub fn paint_widget(c: &Canvas<'_>, readings: &[Reading], theme: Theme) {
    let half = c.height() / 2;
    let font = FONT_WIDGET.min(half - 2).max(8);
    let mut rows: Vec<_> = readings
        .iter()
        .take(2)
        .map(|r| (r.name.clone(), r.value_text(), theme.ink(r.value)))
        .collect();
    if readings.len() > 2
        && let Some(last) = rows.last_mut()
    {
        last.0 = format!("{} (+{})", last.0, readings.len() - 2);
    }
    if rows.is_empty() {
        rows.push(("BatterySentry".into(), "--".into(), theme.muted));
    }
    let pad = 2;
    let gap = 4;
    let value_width = rows
        .iter()
        .map(|(_, v, _)| c.text_width(v, font, WEIGHT_BOLD as i32))
        .max()
        .unwrap_or(0)
        .max(20);
    let name_width = rows
        .iter()
        .map(|(n, _, _)| c.text_width(n, font, WEIGHT_BOLD as i32))
        .max()
        .unwrap_or(0)
        .min((c.width() - 2 * pad - gap - value_width).max(1));
    let name_x = (c.width() - pad - value_width - gap - name_width).max(pad);
    let value_x = name_x + name_width + gap;
    for (row, (name, value, ink)) in rows.iter().enumerate() {
        let y = row as i32 * half;
        c.text(
            name,
            name_x,
            y,
            name_width,
            half,
            font,
            WEIGHT_BOLD,
            theme.text,
        );
        c.right(
            value,
            Bounds {
                x: value_x,
                y,
                w: value_width,
                h: half,
            },
            font,
            WEIGHT_BOLD,
            *ink,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BatteryValue, Detail};

    fn sample() -> Reading {
        Reading {
            device_key: "receiver:1".into(),
            name: "Mouse".into(),
            identity: String::new(),
            value: Some(BatteryValue::Percent(42)),
            observed_at: None,
            last_known: None,
            detail: Detail::Connected,
        }
    }

    #[test]
    fn taskbar_tracks_charging_cache_and_loss_without_a_panel() {
        let live = sample();
        let mut charging = live.clone();
        charging.value = Some(BatteryValue::PercentCharging(42));
        let mut cached = charging.clone();
        cached.last_known = cached.value.take();
        cached.detail = Detail::Cached { seconds: 2 };
        let mut expired = cached.clone();
        expired.last_known = None;
        expired.detail = Detail::Expired;
        assert_eq!(cached.value_text(), "~42%");
        assert_eq!(expired.value_text(), "--");
        for pair in [live, charging, cached, expired].windows(2) {
            assert!(content_changed(&pair[..1], &pair[1..]));
        }
    }

    #[test]
    fn only_visible_rows_and_overflow_count_trigger_repaint() {
        let before = [sample(), sample(), sample()];
        let mut after = before.clone();
        after[2].value = None;
        assert!(!content_changed(&before, &after));
        assert!(content_changed(&before, &after[..2]));
        after[1].name = "Keyboard".into();
        assert!(content_changed(&before, &after));
    }
}

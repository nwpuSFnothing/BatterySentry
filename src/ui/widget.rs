//! Direct2D/DirectWrite drawing presented through the color-keyed Explorer child DC.
pub use super::renderer::WidgetRenderer;
use super::{devices::reading_status, renderer::Canvas};
use crate::{model::Reading, theme::*, ui::types::Bounds};

/// Only the two visible rows and overflow count contribute to the widget's pixels.
pub fn content_changed(previous: &[Reading], next: &[Reading]) -> bool {
    previous.len() != next.len()
        || previous.iter().zip(next).take(2).any(|(a, b)| {
            a.name != b.name
                || a.value != b.value
                || (a.value.is_none() && a.last_known != b.last_known)
        })
}

pub fn paint_widget(c: &Canvas<'_>, readings: &[Reading], theme: Theme, key: u32) {
    c.clear(key);
    let half = c.height() / 2;
    let font = FONT_WIDGET.min(half - 2).max(8);
    let mut rows: Vec<_> = readings
        .iter()
        .take(2)
        .map(|r| (r.name.clone(), r.value_text(), reading_status(r, theme).1))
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

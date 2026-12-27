//! Persist only a settled change to the normal client area, in logical units.
use battery_ipc::WindowSize;
use std::time::{Duration, Instant};
use winit::dpi::PhysicalSize;

const DEBOUNCE: Duration = Duration::from_millis(350);

pub fn logical(size: PhysicalSize<u32>, scale: f64) -> WindowSize {
    let size = size.to_logical::<u32>(scale);
    WindowSize {
        width: size.width,
        height: size.height,
    }
}

pub fn initial(saved: Option<WindowSize>, screen: Option<WindowSize>) -> WindowSize {
    let mut size = saved.filter(|s| s.valid()).unwrap_or(WindowSize::DEFAULT);
    // winit reports the full monitor, not the Explorer work area. Reserve space
    // for the title, taskbar and borders instead of restoring edge-to-edge.
    if let Some(bounds) = screen {
        size.width = size
            .width
            .min(bounds.width.saturating_sub(64).max(WindowSize::MIN.width));
        size.height = size.height.min(
            bounds
                .height
                .saturating_sub(100)
                .max(WindowSize::MIN.height),
        );
    }
    size
}

#[derive(Default)]
pub struct Geometry {
    baseline: Option<WindowSize>,
    pending: Option<(WindowSize, Instant)>,
}

impl Geometry {
    pub fn reset_scale(&mut self) {
        self.baseline = None;
    }

    pub fn observe(&mut self, normal: Option<WindowSize>, now: Instant) {
        let Some(size) = normal.filter(|size| size.valid()) else {
            return;
        };
        let Some(previous) = self.baseline else {
            self.baseline = Some(size);
            return;
        };
        if size == previous {
            self.pending = None;
        } else if self.pending.map(|p| p.0) != Some(size) {
            self.pending = Some((size, now + DEBOUNCE));
        }
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.pending.map(|p| p.1)
    }

    pub fn flush(&mut self) -> Option<WindowSize> {
        let (size, _) = self.pending.take()?;
        self.baseline = Some(size);
        Some(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_clamps_and_uses_logical_units() {
        let screen = logical(PhysicalSize::new(1920, 1080), 1.5);
        let size = initial(
            Some(WindowSize {
                width: 3200,
                height: 2400,
            }),
            Some(screen),
        );
        assert_eq!(
            size,
            WindowSize {
                width: 1216,
                height: 620
            }
        );
        assert_eq!(
            initial(
                Some(WindowSize {
                    width: 0,
                    height: 0
                }),
                None
            ),
            WindowSize::DEFAULT
        );
    }

    #[test]
    fn resize_burst_saves_once_and_ignores_non_normal_and_dpi_events() {
        let mut g = Geometry::default();
        let now = Instant::now();
        let first = WindowSize::DEFAULT;
        let second = WindowSize {
            width: 640,
            ..first
        };
        let last = WindowSize {
            height: 600,
            ..second
        };
        g.observe(Some(first), now);
        g.observe(Some(second), now);
        g.observe(Some(first), now);
        assert_eq!(g.flush(), None);
        g.observe(Some(second), now);
        g.observe(Some(last), now + DEBOUNCE);
        g.observe(None, now + DEBOUNCE);
        assert_eq!(g.deadline(), Some(now + DEBOUNCE * 2));
        assert_eq!(g.flush(), Some(last));
        g.observe(Some(last), now);
        g.reset_scale();
        g.observe(Some(WindowSize { width: 641, ..last }), now);
        assert_eq!(g.flush(), None);
    }
}

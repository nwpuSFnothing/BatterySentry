use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::RECT;
pub const REALIGN_DELAY_MS: u32 = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub left: i32,
    pub right: i32,
}

/// A candidate must remain unchanged before a safe widget is moved toward the right.
#[derive(Debug, Default)]
pub struct Alignment {
    pending: Option<(Span, Instant)>,
}
impl Alignment {
    pub fn reset(&mut self) {
        self.pending = None;
    }

    pub fn delay(&mut self, target: Span, now: Instant) -> u32 {
        let since = match self.pending {
            Some((previous, since)) if previous == target => since,
            _ => {
                self.pending = Some((target, now));
                now
            }
        };
        Duration::from_millis(u64::from(REALIGN_DELAY_MS))
            .saturating_sub(now.saturating_duration_since(since))
            .as_millis() as u32
    }
}

/// Right-align inside the current free region, without crossing another taskbar item.
pub fn right_aligned(bar: &RECT, current: RECT, occupied: &[Span]) -> Option<RECT> {
    if !is_free(&current, bar, occupied) {
        return None;
    }
    let right = occupied
        .iter()
        .filter(|s| s.left >= current.right)
        .map(|s| s.left)
        .min()
        .unwrap_or(bar.right)
        .min(bar.right);
    let aligned = RECT {
        left: right - (current.right - current.left),
        right,
        ..current
    };
    is_free(&aligned, bar, occupied).then_some(RECT {
        left: aligned.left - bar.left,
        right: aligned.right - bar.left,
        top: aligned.top - bar.top,
        bottom: aligned.bottom - bar.top,
    })
}

pub(super) fn popup_near_bar(popup: &RECT, bar: &RECT) -> bool {
    let height = bar.bottom - bar.top;
    popup.right > popup.left
        && popup.right - popup.left < bar.right - bar.left
        && popup.bottom - popup.top > height
        && popup.left < bar.right
        && popup.right > bar.left
        && popup.bottom >= bar.top - height * 2
        && popup.top <= bar.bottom + height * 2
}

/// Menus and foreground popups keep their temporary geometry out of realignment.
/// Chooses the rightmost sufficiently wide gap. Occupied spans include padding.
pub fn rightmost_gap(
    bar: Span,
    occupied: &[Span],
    preferred: i32,
    minimum: i32,
    pad: i32,
) -> Option<Span> {
    let mut spans: Vec<_> = occupied
        .iter()
        .map(|s| Span {
            left: (s.left - pad).max(bar.left),
            right: (s.right + pad).min(bar.right),
        })
        .filter(|s| s.right > s.left)
        .collect();
    spans.sort_by_key(|s| s.left);
    let mut gaps = Vec::new();
    let mut cursor = bar.left + pad;
    for s in spans {
        if s.left > cursor {
            gaps.push(Span {
                left: cursor,
                right: s.left,
            });
        }
        cursor = cursor.max(s.right);
    }
    if cursor < bar.right - pad {
        gaps.push(Span {
            left: cursor,
            right: bar.right - pad,
        });
    }
    gaps.into_iter()
        .rev()
        .find(|g| g.right - g.left >= minimum)
        .map(|g| Span {
            left: (g.right - preferred).max(g.left),
            right: g.right,
        })
}

pub(super) fn intersects(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}
pub fn is_free(rect: &RECT, bar: &RECT, occupied: &[Span]) -> bool {
    rect.left >= bar.left
        && rect.right <= bar.right
        && rect.top >= bar.top
        && rect.bottom <= bar.bottom
        && rect.right > rect.left
        && rect.bottom > rect.top
        && !occupied
            .iter()
            .any(|s| s.left < rect.right && s.right > rect.left)
}

/// Keep a safe existing slot; validate a new slot against the latest physical bounds.
pub fn stable_placement(
    bar: &RECT,
    desired: RECT,
    current: Option<RECT>,
    occupied: &[Span],
    minimum: i32,
) -> Option<RECT> {
    if desired.right - desired.left < minimum
        || desired.top < 0
        || desired.bottom > bar.bottom - bar.top
        || desired.bottom <= desired.top
    {
        return None;
    }
    let absolute = RECT {
        left: desired.left + bar.left,
        right: desired.right + bar.left,
        top: desired.top + bar.top,
        bottom: desired.bottom + bar.top,
    };
    if let Some(current) = current {
        let anchored = RECT {
            left: current.left,
            right: current.right,
            ..absolute
        };
        if current.right - current.left >= minimum && is_free(&anchored, bar, occupied) {
            return Some(RECT {
                left: current.left - bar.left,
                right: current.right - bar.left,
                ..desired
            });
        }
    }
    if is_free(&absolute, bar, occupied) {
        return Some(desired);
    }
    let gap = rightmost_gap(
        Span {
            left: bar.left,
            right: bar.right,
        },
        occupied,
        desired.right - desired.left,
        minimum,
        0,
    )?;
    Some(RECT {
        left: gap.left - bar.left,
        right: gap.right - bar.left,
        ..desired
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn popup_updates_keep_safe_slot_and_recheck_litemonitor() {
        let bar = RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 48,
        };
        let desired = RECT {
            left: 920,
            top: 3,
            right: 1120,
            bottom: 45,
        };
        let current = RECT {
            left: 800,
            top: 3,
            right: 1000,
            bottom: 45,
        };
        let transient = [
            Span {
                left: 0,
                right: 200,
            },
            Span {
                left: 1120,
                right: 1280,
            },
        ];
        let kept = stable_placement(&bar, desired, Some(current), &transient, 150).unwrap();
        assert_eq!((kept.left, kept.right), (800, 1000));

        let mut occupied = transient.to_vec();
        occupied.push(Span {
            left: 1000,
            right: 1120,
        });
        let checked = stable_placement(&bar, desired, None, &occupied, 150).unwrap();
        assert_eq!((checked.left, checked.right), (800, 1000));

        occupied[2].left = 900;
        let moved = stable_placement(&bar, desired, Some(current), &occupied, 150).unwrap();
        assert_eq!((moved.left, moved.right), (700, 900));
        assert!(
            stable_placement(
                &bar,
                desired,
                Some(current),
                &[Span {
                    left: 0,
                    right: 1280
                }],
                150
            )
            .is_none()
        );

        let shifted = RECT {
            left: -1280,
            right: 0,
            ..bar
        };
        let current = RECT {
            left: -480,
            right: -280,
            ..current
        };
        let occupied = [
            Span {
                left: -280,
                right: -160,
            },
            Span {
                left: -160,
                right: 0,
            },
        ];
        let kept = stable_placement(&shifted, desired, Some(current), &occupied, 150).unwrap();
        assert_eq!((kept.left, kept.right), (800, 1000));
    }
    #[test]
    fn places_left_of_litemonitor_and_tray() {
        let occupied = [
            Span {
                left: 0,
                right: 200,
            },
            Span {
                left: 650,
                right: 1120,
            },
            Span {
                left: 1600,
                right: 1740,
            },
            Span {
                left: 1740,
                right: 1920,
            },
        ];
        assert_eq!(
            rightmost_gap(
                Span {
                    left: 0,
                    right: 1920
                },
                &occupied,
                230,
                150,
                6
            ),
            Some(Span {
                left: 1364,
                right: 1594
            })
        );
    }
    #[test]
    fn chooses_next_gap_and_never_overlaps_when_crowded() {
        let b = Span {
            left: -1920,
            right: 0,
        };
        let occupied = [
            Span {
                left: -500,
                right: 0,
            },
            Span {
                left: -1800,
                right: -650,
            },
        ];
        assert_eq!(rightmost_gap(b, &occupied, 230, 150, 6), None);
        assert_eq!(
            rightmost_gap(
                Span {
                    left: 0,
                    right: 1000
                },
                &[Span {
                    left: 400,
                    right: 1000
                }],
                230,
                150,
                6
            ),
            Some(Span {
                left: 164,
                right: 394
            })
        );
    }
}

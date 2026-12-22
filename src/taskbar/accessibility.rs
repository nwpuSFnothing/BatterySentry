use super::*;
pub(super) fn refine(
    automation: Option<&IUIAutomation>,
    bar: HWND,
    bounds: RECT,
    occupied: &mut Vec<Span>,
) -> bool {
    // SAFETY: Called on the COM owner thread when automation is present. Only owned
    // cached rectangle data is returned; no interface crosses the thread boundary.
    unsafe {
        let mut uia_ok = false;
        let mut cached_spans = Vec::new();
        if let Some(automation) = automation
            && let Ok(root) = automation.ElementFromHandle(windows::Win32::Foundation::HWND(bar))
            && let Ok(condition) = automation.CreateTrueCondition()
            && let Ok(cache) = automation.CreateCacheRequest()
            && [
                UIA_ProcessIdPropertyId,
                UIA_ControlTypePropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_BoundingRectanglePropertyId,
            ]
            .into_iter()
            .all(|property| cache.AddProperty(property).is_ok())
            && let Ok(elements) = root.FindAllBuildCache(TreeScope_Descendants, &condition, &cache)
            && let Ok(count) = elements.Length()
        {
            let started = Instant::now();
            let mut complete = count <= 512;
            for i in 0..count.min(512) {
                if started.elapsed() >= Duration::from_millis(700) {
                    complete = false;
                    break;
                }
                let Ok(e) = elements.GetElement(i) else {
                    continue;
                };
                if e.CachedProcessId().ok() == Some(std::process::id() as i32)
                    || e.CachedIsOffscreen().map(|v| v.as_bool()).unwrap_or(true)
                {
                    continue;
                }
                let kind = e.CachedControlType().map(|v| v.0).unwrap_or(0);
                // Buttons, images, list/menu/tab items and text; exclude large
                // containers and blank XAML hosts so their gaps remain usable.
                if !matches!(kind, 50000 | 50006 | 50007 | 50011 | 50019 | 50020 | 50023) {
                    continue;
                }
                if let Ok(r) = e.CachedBoundingRectangle() {
                    let r = RECT {
                        left: r.left,
                        top: r.top,
                        right: r.right,
                        bottom: r.bottom,
                    };
                    if intersects(&bounds, &r) && r.right > r.left {
                        cached_spans.push(Span {
                            left: r.left,
                            right: r.right,
                        });
                    }
                }
            }
            uia_ok = complete && !cached_spans.is_empty();
            if uia_ok {
                occupied.extend(cached_spans);
            }
        }
        uia_ok
    }
}

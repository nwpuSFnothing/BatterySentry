use super::*;

// Timer IDs are local to the widget HWND, not the hidden host.
const CLICK_TIMER: usize = 1;

#[derive(Default, PartialEq)]
enum Click {
    #[default]
    Idle,
    Pressed,
    Waiting,
}

#[derive(Debug, PartialEq)]
enum Action {
    None,
    Defer,
    Refresh,
    Toggle,
}

impl Click {
    fn handle(&mut self, message: u32) -> Action {
        // Windows sends DOWN, UP, DBLCLK, UP. The final UP has no matching
        // ordinary DOWN and must not schedule another refresh.
        let (next, action) = match message {
            WM_LBUTTONDOWN => (Self::Pressed, Action::None),
            WM_LBUTTONUP if *self == Self::Pressed => (Self::Waiting, Action::Defer),
            WM_LBUTTONDBLCLK => (Self::Idle, Action::Toggle),
            WM_TIMER if *self == Self::Waiting => (Self::Idle, Action::Refresh),
            _ => return Action::None,
        };
        *self = next;
        action
    }
}

pub(super) struct WidgetState {
    click: Click,
    pub(super) renderer: WidgetRenderer,
    pub(super) window: HWND,
    pub(super) parent: HWND,
    light: bool,
    pub(super) tracker: Option<taskbar::Tracker>,
    pub(super) busy: bool,
    pub(super) again: bool,
    pub(super) retry_pending: bool,
    pub(super) failures: u8,
    pub(super) intentionally_hidden: bool,
    pub(super) alignment: taskbar::Alignment,
    pub(super) dpi: u32,
    pub(super) status: String,
}
impl Default for WidgetState {
    fn default() -> Self {
        Self {
            click: Click::Idle,
            renderer: WidgetRenderer::default(),
            window: ptr::null_mut(),
            parent: ptr::null_mut(),
            light: false,
            tracker: None,
            busy: false,
            again: false,
            retry_pending: false,
            failures: 0,
            intentionally_hidden: false,
            alignment: taskbar::Alignment::default(),
            dpi: 96,
            status: "Waiting for taskbar".into(),
        }
    }
}
impl App {
    pub(super) fn widget_click(&mut self, msg: u32, wp: usize) {
        if msg == WM_TIMER && wp != CLICK_TIMER {
            return;
        }
        let hwnd = self.widget.window;
        // SAFETY: called only for the live widget HWND on the UI thread. The
        // timer posts messages to this window and has no callback or payload.
        unsafe {
            if matches!(msg, WM_LBUTTONDBLCLK | WM_TIMER | WM_LBUTTONDOWN) {
                KillTimer(hwnd, CLICK_TIMER);
            }
            match self.widget.click.handle(msg) {
                Action::None => {}
                Action::Defer => {
                    if SetTimer(hwnd, CLICK_TIMER, GetDoubleClickTime(), None) == 0 {
                        self.widget.click = Click::Idle;
                        self.refresh();
                    }
                }
                Action::Refresh => self.refresh(),
                Action::Toggle => {
                    if !self.panel.is_null()
                        && IsWindowVisible(self.panel) != 0
                        && IsIconic(self.panel) == 0
                    {
                        self.hide_panel();
                    } else {
                        self.open_panel();
                    }
                }
            }
        }
    }
    pub(super) fn layout_failed(&mut self) {
        self.widget.alignment.reset();
        // SAFETY: the host and this one-shot alignment timer belong to the UI thread.
        unsafe { KillTimer(self.host, 7) };
        if !self.widget.retry_pending {
            // Allow native discovery and UIA refinement to finish the same attempt.
            // Repeated window events must not postpone the retry deadline.
            // SAFETY: this UI thread owns the live host and its retry timer.
            unsafe { SetTimer(self.host, 4, 3000, None) };
            self.widget.retry_pending = true;
        }
        self.invalidate();
    }
    pub(super) fn request_layout(&mut self) {
        if self.widget.busy {
            self.widget.again = true;
            return;
        }
        if !self.widget.busy
            && let Some(tracker) = &self.widget.tracker
        {
            self.widget.busy = true;
            tracker.request();
        }
    }
    pub(super) fn destroy_widget(&mut self) {
        self.widget.click = Click::Idle;
        self.widget.alignment.reset();
        // SAFETY: handle is owned by this UI thread. Explorer may already have
        // destroyed the child, so validate it before any destruction attempt.
        unsafe {
            if !self.widget.window.is_null() && IsWindow(self.widget.window) != 0 {
                KillTimer(self.widget.window, CLICK_TIMER);
                DestroyWindow(self.widget.window);
            }
        }
        self.widget.window = ptr::null_mut();
    }
    pub(super) fn invalidate_widget(&self) {
        // SAFETY: invalidation only; no pointer payload and no borrowed buffers.
        unsafe {
            if !self.widget.window.is_null() {
                InvalidateRect(self.widget.window, ptr::null(), 0);
            }
        }
    }
    pub(super) fn apply_layout(&mut self) {
        let layout = self
            .widget
            .tracker
            .as_ref()
            .and_then(|t| t.results.try_recv().ok());
        let Some(layout) = layout else {
            return;
        };
        if !self
            .widget
            .tracker
            .as_ref()
            .is_some_and(|t| t.is_current(layout.generation))
        {
            return;
        }
        self.widget.busy = false;
        if self.widget.again {
            self.widget.again = false;
            self.request_layout();
        }
        self.widget.intentionally_hidden = layout.intentionally_hidden;
        if self.widget.intentionally_hidden {
            self.widget.failures = 0;
        }
        let status_changed = self.widget.status != layout.reason;
        self.widget.status = layout.reason;
        let dpi_changed = self.widget.dpi != layout.dpi;
        self.widget.dpi = layout.dpi;
        // SAFETY: all HWND/GDI mutations run on the owning UI thread. Like
        // LiteMonitor, attach the non-activating window to Explorer and preserve
        // its style bits when converting WS_POPUP to WS_CHILD.
        unsafe {
            let parent = layout.parent as HWND;
            let mut bar = RECT::default();
            let mut occupied = layout.occupied;
            if !parent.is_null() && !self.widget.intentionally_hidden {
                match taskbar::current_occupied(parent) {
                    Ok((bounds, live)) => {
                        bar = bounds;
                        occupied.extend(live);
                    }
                    Err(error) => {
                        self.widget.status = error.to_string();
                        self.layout_failed();
                        return;
                    }
                }
            }
            let mut current = RECT::default();
            let current_slot = if !dpi_changed
                && self.widget.parent == parent
                && IsWindow(self.widget.window) != 0
                && IsWindowVisible(self.widget.window) != 0
                && GetWindowRect(self.widget.window, &mut current) != 0
            {
                Some(current)
            } else {
                None
            };
            let mut desired = layout.rect.filter(|_| !parent.is_null());
            if desired.is_none()
                && layout.provisional
                && let Some(current) = current_slot.filter(|r| taskbar::is_free(r, &bar, &occupied))
            {
                // Keep an already verified slot while UIA refines conservative native bounds.
                desired = Some(RECT {
                    left: current.left - bar.left,
                    right: current.right - bar.left,
                    top: current.top - bar.top,
                    bottom: current.bottom - bar.top,
                });
            }
            let mut placement = desired.and_then(|r| {
                taskbar::stable_placement(
                    &bar,
                    r,
                    current_slot,
                    &occupied,
                    scale(150, self.widget.dpi),
                )
            });
            if let (Some(r), Some(current)) = (placement, current_slot) {
                let kept = r.left + bar.left == current.left && r.right + bar.left == current.right;
                if !kept || taskbar::popup_active(parent) {
                    self.widget.alignment.reset();
                    KillTimer(self.host, 7);
                } else if !layout.provisional {
                    let anchored = RECT {
                        top: r.top + bar.top,
                        bottom: r.bottom + bar.top,
                        ..current
                    };
                    if let Some(target) = taskbar::right_aligned(&bar, anchored, &occupied) {
                        if target.left == r.left && target.right == r.right {
                            self.widget.alignment.reset();
                            KillTimer(self.host, 7);
                        } else {
                            let delay = self.widget.alignment.delay(
                                taskbar::Span {
                                    left: target.left,
                                    right: target.right,
                                },
                                Instant::now(),
                            );
                            if delay == 0 {
                                placement = Some(RECT {
                                    left: target.left,
                                    right: target.right,
                                    ..r
                                });
                                self.widget.alignment.reset();
                                KillTimer(self.host, 7);
                            } else {
                                // One recheck after the remaining quiet period; no render loop.
                                SetTimer(self.host, 7, delay, None);
                            }
                        }
                    }
                }
            } else {
                self.widget.alignment.reset();
                KillTimer(self.host, 7);
            }
            let Some(r) = placement else {
                if !self.widget.window.is_null() && IsWindowVisible(self.widget.window) != 0 {
                    ShowWindow(self.widget.window, SW_HIDE);
                }
                self.layout_failed();
                return;
            };
            let mut created = false;
            if IsWindow(self.widget.window) == 0 || self.widget.parent != parent {
                self.destroy_widget();
                self.widget.window = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                    wide(taskbar::WIDGET_CLASS).as_ptr(),
                    wide("BatterySentry Taskbar 0.2.3").as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    GetModuleHandleW(ptr::null()),
                    self.context.cast(),
                );
                if self.widget.window.is_null() {
                    self.widget.status = error("Create taskbar display").to_string();
                    self.layout_failed();
                    return;
                }
                let style = GetWindowLongPtrW(self.widget.window, GWL_STYLE) as u32;
                SetWindowLongPtrW(
                    self.widget.window,
                    GWL_STYLE,
                    ((style & !WS_POPUP) | WS_CHILD | WS_CLIPSIBLINGS) as isize,
                );
                SetParent(self.widget.window, parent);
                if GetParent(self.widget.window) != parent {
                    // Preserve a usable non-activating fallback if Windows blocks
                    // cross-process parenting (e.g. mixed integrity/DPI contexts).
                    SetWindowLongPtrW(self.widget.window, GWL_STYLE, style as isize);
                }
                if std::env::var_os("BATTERYSENTRY_LAYOUT_DEBUG").is_some() {
                    eprintln!("attached={}", GetParent(self.widget.window) == parent);
                }
                self.widget.parent = parent;
                created = true;
            }
            let light = light_taskbar();
            let theme_changed = light != self.widget.light;
            self.widget.light = light;
            let child = GetParent(self.widget.window) == parent
                && GetWindowLongPtrW(self.widget.window, GWL_STYLE) as u32 & WS_CHILD != 0;
            let desired = RECT {
                left: r.left + bar.left,
                top: r.top + bar.top,
                right: r.right + bar.left,
                bottom: r.bottom + bar.top,
            };
            let mut current = RECT::default();
            GetWindowRect(self.widget.window, &mut current);
            let moved = (current.left, current.top, current.right, current.bottom)
                != (desired.left, desired.top, desired.right, desired.bottom);
            let hidden = IsWindowVisible(self.widget.window) == 0;
            let covered = child && taskbar::occluded_by_sibling(self.widget.window, parent);
            let position_changed = created || moved || hidden;
            if (created || moved || hidden || covered)
                && SetWindowPos(
                    self.widget.window,
                    if child { HWND_TOP } else { HWND_TOPMOST },
                    if child { r.left } else { desired.left },
                    if child { r.top } else { desired.top },
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOACTIVATE
                        | if position_changed {
                            0
                        } else {
                            SWP_NOMOVE | SWP_NOSIZE
                        },
                ) == 0
            {
                self.widget.status = error("Position taskbar display").to_string();
                self.destroy_widget();
                self.layout_failed();
                return;
            }
            if IsWindowVisible(self.widget.window) == 0 {
                ShowWindow(self.widget.window, SW_SHOWNOACTIVATE);
            }
            KillTimer(self.host, 4);
            self.widget.retry_pending = false;
            self.widget.failures = 0;
            if created || moved || dpi_changed || theme_changed {
                self.invalidate_widget();
            }
            if status_changed {
                self.invalidate();
            }
        }
    }
    pub(super) fn paint_widget(&mut self, hwnd: HWND) {
        let readings = &self.readings;
        let theme = if light_taskbar() {
            Theme::LIGHT
        } else {
            Theme::DARK
        };
        if let Err(error) = self.widget.renderer.paint(hwnd, self.widget.dpi, |c| {
            ui::widget::paint_widget(c, readings, theme);
        }) {
            self.widget.status = error.to_string();
            self.destroy_widget();
            self.layout_failed();
        }
    }
}
fn light_taskbar() -> bool {
    use windows_sys::Win32::System::Registry::*;
    // SAFETY: read-only registry access into a four-byte DWORD output buffer.
    unsafe {
        let mut value = 0u32;
        let mut len = 4;
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").as_ptr(),
            wide("SystemUsesLightTheme").as_ptr(),
            RRF_RT_REG_DWORD,
            ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut len,
        ) == 0
            && value != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_click_toggles_once_without_refreshing() {
        let mut click = Click::default();
        for _ in 0..2 {
            assert_eq!(click.handle(WM_LBUTTONDOWN), Action::None);
            assert_eq!(click.handle(WM_LBUTTONUP), Action::Defer);
            assert_eq!(click.handle(WM_LBUTTONDBLCLK), Action::Toggle);
            assert_eq!(click.handle(WM_LBUTTONUP), Action::None);
            assert_eq!(click.handle(WM_TIMER), Action::None);
        }
    }

    #[test]
    fn single_click_refreshes_only_once_after_timeout() {
        let mut click = Click::default();
        assert_eq!(click.handle(WM_LBUTTONDOWN), Action::None);
        assert_eq!(click.handle(WM_LBUTTONUP), Action::Defer);
        assert_eq!(click.handle(WM_TIMER), Action::Refresh);
        assert_eq!(click.handle(WM_TIMER), Action::None);
    }
}

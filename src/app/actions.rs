use super::*;
impl App {
    pub(super) fn activate_control(&mut self, control: Control) {
        match control {
            Control::Close => self.hide_panel(),
            Control::Minimize => {
                // SAFETY: live panel HWND; minimizing does not stop the worker.
                unsafe {
                    ShowWindow(self.panel, SW_MINIMIZE);
                }
            }
            Control::Startup => match startup::toggle() {
                Ok(enabled) => {
                    self.startup = enabled;
                    self.ui.startup_unavailable = false;
                    self.animate();
                }
                Err(e) => {
                    self.sync_startup();
                    show_error(&format!("Could not change Launch at sign-in.\n{e}"));
                }
            },
            Control::Tray => {
                let next = Config {
                    show_tray_icon: !self.cfg.show_tray_icon,
                    ..self.cfg
                };
                let Some(tray) = self.tray.as_mut() else {
                    return;
                };
                if next.show_tray_icon {
                    if let Err(e) = tray.show() {
                        show_error(&e.to_string());
                        return;
                    }
                } else {
                    tray.hide();
                }
                if let Err(e) = next.save_if_changed(&mut self.saved_cfg) {
                    if self.cfg.show_tray_icon {
                        let _ = tray.show();
                    } else {
                        tray.hide();
                    }
                    show_error(&e.to_string());
                    return;
                }
                self.cfg = next;
                self.ui.tray_target = next.show_tray_icon;
                self.animate();
            }
            Control::Option(index) => {
                if let Some(interval) = INTERVALS.get(index) {
                    let next = Config {
                        interval: *interval,
                        ..self.cfg
                    };
                    if let Err(e) = next.save_if_changed(&mut self.saved_cfg) {
                        show_error(&e.to_string());
                        return;
                    }
                    self.cfg = next;
                    // SAFETY: replaces the existing host refresh timer.
                    unsafe {
                        SetTimer(self.host, 1, *interval * 1000, None);
                    }

                    self.ui.focused = Some(Control::Option(index));
                }
            }
            Control::ReloadPacks => {
                self.reload_packs();
            }
            Control::Refresh => {
                if !self.refresh_state.busy() {
                    self.refresh();
                }
            }
            Control::Exit => {
                // SAFETY: asynchronous exit message, with no pointer payload.
                unsafe {
                    PostMessageW(self.host, WM_EXIT, 0, 0);
                }
            }
            Control::Settings => self.show_page(Page::Settings),
            Control::Back => self.show_page(Page::Devices),
            Control::Scrollbar => {}
        }
        self.invalidate();
    }
    pub(super) fn sync_tray(&mut self) {
        if let Some(icon) = &mut self.tray {
            if self.cfg.show_tray_icon {
                if let Err(e) = icon.show() {
                    self.scan_error = e.to_string();
                }
            } else {
                icon.hide();
            }
        }
    }
    pub(super) fn pointer_move(&mut self, x: i32, y: i32) {
        self.ui.drag_scrollbar(y, self.readings.len());
        if self.ui.drag_offset.is_some() {
            self.invalidate();
        }
        let hovered = self.ui.hit(x, y, self.readings.len());
        if self.ui.hovered != hovered {
            self.ui.hovered = hovered;
            self.animate();
        }
        // SAFETY: request a leave notification for this live panel window.
        unsafe {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.panel,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut track);
        }
    }
    pub(super) fn pointer_down(&mut self, x: i32, y: i32) {
        let control = self.ui.hit(x, y, self.readings.len());
        self.ui.pressed = control;
        self.ui.focused = control;
        if control == Some(Control::Scrollbar)
            && let Some(thumb) = self.ui.thumb(self.readings.len())
        {
            if thumb.contains(x, y) {
                self.ui.drag_offset = Some(y - thumb.y);
            } else {
                let step = if y < thumb.y {
                    -self.ui.list_height()
                } else {
                    self.ui.list_height()
                };
                self.ui
                    .set_scroll(self.ui.scroll_offset() + step, self.readings.len());
            }
        }
        // SAFETY: capture pairs with release on button-up/cancel.
        unsafe {
            if control.is_some() {
                SetCapture(self.panel);
            }
        }
        self.invalidate();
    }
    pub(super) fn pointer_up(&mut self, x: i32, y: i32) {
        let pressed = self.ui.pressed.take();
        self.ui.drag_offset = None;
        // SAFETY: release after taking interaction state, safe during message re-entry.
        unsafe {
            ReleaseCapture();
        }
        if let Some(control) = pressed
            && self.ui.hit(x, y, self.readings.len()) == Some(control)
        {
            self.activate_control(control);
        }
        self.invalidate();
    }
    pub(super) fn key(&mut self, key: usize) {
        match key as u16 {
            VK_ESCAPE => {
                if self.ui.page == Page::Settings {
                    self.show_page(Page::Devices);
                    self.invalidate();
                } else {
                    self.hide_panel();
                }
            }
            VK_TAB => {
                let controls = self.ui.controls();
                let current = controls.iter().position(|c| Some(*c) == self.ui.focused);
                // SAFETY: reads current modifier state, no pointer arguments.
                let backwards = unsafe { GetKeyState(VK_SHIFT as i32) < 0 };
                let next = current.map_or(if backwards { controls.len() - 1 } else { 0 }, |i| {
                    if backwards {
                        (i + controls.len() - 1) % controls.len()
                    } else {
                        (i + 1) % controls.len()
                    }
                });
                let control = controls[next];
                self.ui.focused = Some(control);
                self.ui.ensure_visible(control, self.readings.len());
                self.invalidate();
            }
            VK_RETURN | VK_SPACE => {
                if let Some(control) = self.ui.focused {
                    self.activate_control(control);
                }
            }
            VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT
                if self.ui.page == Page::Settings
                    && matches!(self.ui.focused, Some(Control::Option(_))) =>
            {
                let Some(Control::Option(index)) = self.ui.focused else {
                    return;
                };
                let step = match key as u16 {
                    VK_UP => -3,
                    VK_DOWN => 3,
                    VK_LEFT => -1,
                    _ => 1,
                };
                let control = Control::Option((index as i32 + step).rem_euclid(6) as usize);
                self.ui.focused = Some(control);
                self.ui.ensure_visible(control, self.readings.len());
                self.invalidate();
            }
            VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT | VK_HOME | VK_END => {
                let offset = self.ui.scroll_offset();
                let next = match key as u16 {
                    VK_UP => offset - 48,
                    VK_DOWN => offset + 48,
                    VK_PRIOR => offset - self.ui.list_height(),
                    VK_NEXT => offset + self.ui.list_height(),
                    VK_HOME => 0,
                    _ => self.ui.max_scroll(self.readings.len()),
                };
                self.ui.set_scroll(next, self.readings.len());
                self.invalidate();
            }
            82 => self.refresh(),
            _ => {}
        }
    }
}

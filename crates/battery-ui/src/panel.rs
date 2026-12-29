//! The panel can only display snapshots and emit intents. Fixtures are preview-only.
use crate::{
    fluent::Palette,
    operations::{Requests, Status},
};
use battery_ipc::{
    Client, Operation, Outcome, PackSource, Rejected, ReloadStatus, Snapshot, Value,
};
use egui::{Align, Button, Color32, Frame, Label, Layout, RichText, Ui, vec2};
use std::time::Instant;

pub struct Panel {
    pub live: Option<Snapshot>,
    pub action: Option<Client>,
    pub(super) requests: Requests,
    chinese: bool,
    sample: usize,
    settings: bool,
    desktop: Option<(Option<bool>, bool)>,
    seconds: u32,
}

impl Panel {
    pub fn new(chinese: bool) -> Self {
        Self {
            live: None,
            action: None,
            requests: Requests::default(),
            chinese,
            sample: 0,
            settings: false,
            desktop: None,
            seconds: 60,
        }
    }

    pub fn open_settings(&mut self) {
        self.settings = true;
        if self.live.is_some() {
            self.desktop = None;
            self.action = Some(Client::ReadDesktop);
        }
    }

    pub fn set_desktop(&mut self, startup: Option<bool>, tray: bool) {
        self.desktop = Some((startup, tray));
    }

    pub fn next_sample(&mut self) {
        self.sample = (self.sample + 1) % 3;
    }

    fn text<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        if self.chinese { zh } else { en }
    }

    pub fn show(&mut self, ui: &mut Ui) -> bool {
        let mut close = false;
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            if self.settings {
                self.settings = false;
            } else {
                close = true;
            }
        }
        let palette = Palette::for_theme(ui.ctx().theme());
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(palette.canvas).inner_margin(16))
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("BatterySentry").size(13.0).strong());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let label = if self.settings {
                            self.text("返回", "Back")
                        } else {
                            self.text("设置", "Settings")
                        };
                        if ui
                            .add(Button::new(label).min_size(vec2(64.0, 0.0)))
                            .clicked()
                        {
                            if self.settings {
                                self.settings = false;
                            } else {
                                self.open_settings();
                            }
                        }
                    });
                });
                ui.horizontal(|ui| {
                    let title = if self.settings {
                        self.text("设置", "Settings")
                    } else {
                        self.text("设备电量", "Device battery")
                    };
                    ui.heading(RichText::new(title).size(24.0));
                    if !self.settings {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            self.refresh_button(ui, palette);
                        });
                    }
                });
                if !self.settings {
                    self.device_status(ui, palette);
                    self.operation_feedback(ui, Operation::Refresh, palette);
                }
                egui::ScrollArea::vertical()
                    .id_salt(self.settings)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.settings {
                            self.preferences(ui, palette);
                        } else {
                            self.device_list(ui, palette);
                        }
                    });
            });
        close
    }

    fn refresh_button(&mut self, ui: &mut Ui, palette: Palette) {
        let operation = Operation::Refresh;
        if let Some(state) = &self.live {
            let enabled = !state.scanning && !self.requests.status(operation).pending();
            if palette
                .primary(ui, self.text("刷新电量", "Refresh"), enabled)
                .clicked()
            {
                self.action = Some(self.requests.start(operation, Instant::now()));
            }
        } else if palette
            .primary(ui, self.text("切换示例", "Change sample"), true)
            .clicked()
        {
            self.next_sample();
        }
    }

    fn device_status(&self, ui: &mut Ui, palette: Palette) {
        let (label, color) = match &self.live {
            None => (
                self.text("预览 · 示例数据，未连接设备", "Preview · Sample data only"),
                palette.muted,
            ),
            Some(s) if s.scanning => (
                self.text("正在刷新设备…", "Reading devices…"),
                palette.muted,
            ),
            Some(s) if s.failed => (
                self.text("读取失败，请重试", "Scan failed. Please retry."),
                palette.danger,
            ),
            Some(_) => (
                self.text(
                    "关闭窗口后，任务栏继续显示电量",
                    "Closing this window keeps the taskbar active.",
                ),
                palette.muted,
            ),
        };
        ui.colored_label(color, label);
    }

    fn device_list(&self, ui: &mut Ui, palette: Palette) {
        group(ui, palette, |ui| match &self.live {
            Some(state) if state.devices.is_empty() => {
                let label = if state.scanning {
                    self.text("正在查找设备", "Looking for devices")
                } else if state.failed {
                    self.text("没有可显示的读数", "No readings to display")
                } else {
                    self.text("未发现支持的设备", "No supported devices found")
                };
                ui.label(label);
            }
            Some(state) => {
                for (index, device) in state.devices.iter().enumerate() {
                    if index != 0 {
                        ui.separator();
                    }
                    let reading = self.reading(device.reading, device.cached, palette);
                    device_row(ui, &device.name, reading, palette);
                }
            }
            None => self.preview_devices(ui, palette),
        });
    }

    fn reading(&self, value: Value, cached: bool, palette: Palette) -> Reading {
        let (label, percent, color) = match value {
            Value::Percent(n) if n <= 30 => {
                let low = self.text("电量低", "Low");
                (format!("{low} · {n}%"), Some(n), palette.warning)
            }
            Value::Percent(n) => (format!("{n}%"), Some(n), palette.accent),
            Value::Charging(n) => {
                let charging = self.text("充电中", "Charging");
                let label = n.map_or_else(|| charging.to_owned(), |p| format!("{charging} · {p}%"));
                (label, n, palette.success)
            }
            Value::Empty => (self.text("电量极低", "Empty").into(), None, palette.warning),
            Value::Low => (self.text("电量低", "Low").into(), None, palette.warning),
            Value::Medium => (self.text("电量中等", "Medium").into(), None, palette.accent),
            Value::Full => (self.text("电量充足", "Full").into(), None, palette.accent),
            Value::Expired => (
                self.text("读数已过期", "Expired").into(),
                None,
                palette.muted,
            ),
            Value::Unknown => (
                self.text("暂无读数", "No reading").into(),
                None,
                palette.muted,
            ),
        };
        if cached {
            let cached = self.text("缓存", "Cached");
            Reading {
                label: format!("{cached} · {label}"),
                percent: None,
                color: palette.muted,
            }
        } else {
            Reading {
                label,
                percent,
                color,
            }
        }
    }

    fn operation_feedback(&self, ui: &mut Ui, operation: Operation, palette: Palette) {
        let Palette {
            muted,
            warning,
            success,
            ..
        } = palette;
        let (text, color) = match self.requests.status(operation) {
            Status::Idle => return,
            Status::Pending {
                accepted: false, ..
            } => (self.text("正在提交请求…", "Sending request…"), muted),
            Status::Pending { accepted: true, .. } => (
                self.text("已受理，等待完成…", "Accepted. Waiting for completion…"),
                muted,
            ),
            Status::Rejected(Rejected::Busy) => (
                self.text(
                    "后台正忙，本次请求未受理",
                    "Host busy. Request not accepted.",
                ),
                warning,
            ),
            Status::Rejected(Rejected::InvalidRequest) => {
                (self.text("请求编号无效", "Invalid request ID."), warning)
            }
            Status::Rejected(Rejected::Unavailable) | Status::Completed(Outcome::Unavailable) => (
                self.text("后台设备线程不可用", "Device worker unavailable."),
                warning,
            ),
            Status::Completed(Outcome::Succeeded) => (
                self.text("本次请求已完成", "Your request completed."),
                success,
            ),
            Status::Completed(Outcome::Superseded) => (
                self.text(
                    "连接或设备包已变化，本轮刷新作废",
                    "Refresh superseded by a connection or catalog change.",
                ),
                warning,
            ),
            Status::Completed(Outcome::ScanFailed) => {
                (self.text("本次刷新失败", "Your refresh failed."), warning)
            }
            Status::Completed(Outcome::InvalidPack) => (
                self.text(
                    "本次校验失败，原版本仍生效",
                    "Validation failed. Previous revision retained.",
                ),
                warning,
            ),
            Status::Completed(Outcome::ReadFailed) => (
                self.text(
                    "本次读取失败，原版本仍生效",
                    "Read failed. Previous revision retained.",
                ),
                warning,
            ),
            Status::Completed(Outcome::Cancelled) => (
                self.text(
                    "应用正在退出，本次请求未确认完成",
                    "Host is exiting. Completion not confirmed.",
                ),
                warning,
            ),
            Status::Unknown => (
                self.text(
                    "等待超时，结果未知；请先检查当前状态",
                    "Timed out. Outcome unknown; check the current status before retrying.",
                ),
                warning,
            ),
        };
        ui.colored_label(color, text);
    }

    fn preview_devices(&self, ui: &mut Ui, palette: Palette) {
        let sample = [84, 52, 9][self.sample];
        for (index, (name, value, cached)) in [
            (
                self.text("无线鼠标", "Wireless mouse"),
                Value::Percent(sample),
                false,
            ),
            (
                self.text("机械键盘", "Keyboard"),
                Value::Charging(Some(36)),
                false,
            ),
            (self.text("无线耳机", "Headset"), Value::Percent(65), true),
            (self.text("游戏手柄", "Controller"), Value::Low, false),
            (self.text("接收器", "Receiver"), Value::Expired, false),
        ]
        .into_iter()
        .enumerate()
        {
            if index != 0 {
                ui.separator();
            }
            device_row(ui, name, self.reading(value, cached, palette), palette);
        }
    }

    fn preferences(&mut self, ui: &mut Ui, palette: Palette) {
        section(ui, self.text("设备刷新", "Device refresh"));
        group(ui, palette, |ui| {
            ui.label(self.text("刷新间隔（秒）", "Refresh interval (seconds)"));
            ui.horizontal_wrapped(|ui| {
                for n in [30, 60, 120, 300, 600, 1800] {
                    if let Some(state) = &self.live {
                        if ui
                            .selectable_label(state.interval == n, n.to_string())
                            .clicked()
                            && state.interval != n
                        {
                            self.action = Some(Client::SetInterval(n));
                        }
                    } else {
                        ui.selectable_value(&mut self.seconds, n, n.to_string());
                    }
                }
            });
        });
        if self.live.is_none() {
            ui.label(
                RichText::new(self.text(
                    "仅用于预览，设置不会保存。",
                    "Preview only. Changes are not saved.",
                ))
                .weak(),
            );
            return;
        }

        section(ui, self.text("Windows 集成", "Windows integration"));
        group(ui, palette, |ui| self.desktop_preferences(ui));
        section(ui, self.text("设备包", "Device packs"));
        group(ui, palette, |ui| self.pack_preferences(ui, palette));
        section(ui, self.text("后台监控", "Background monitoring"));
        group(ui, palette, |ui| {
            ui.label(
                RichText::new(self.text(
                    "关闭窗口不会停止任务栏监控。",
                    "Closing the window does not stop taskbar monitoring.",
                ))
                .weak(),
            );
            let label = self.text(
                "退出 BatterySentry（停止监控）",
                "Exit BatterySentry and stop monitoring",
            );
            if ui
                .button(RichText::new(label).color(palette.danger))
                .clicked()
            {
                self.action = Some(Client::ExitApplication);
            }
        });
    }

    fn desktop_preferences(&mut self, ui: &mut Ui) {
        if let Some((startup, mut tray)) = self.desktop {
            if let Some(mut enabled) = startup {
                if ui
                    .checkbox(&mut enabled, self.text("登录时启动", "Launch at sign-in"))
                    .changed()
                {
                    self.action = Some(Client::SetStartup(enabled));
                    self.desktop = None;
                }
                if !enabled {
                    ui.label(RichText::new(self.text(
                        "开启后从此位置启动；若已有旧版自启任务，将更新其路径。",
                        "Launch this copy at sign-in. An existing BatterySentry task will be updated to this location.",
                    )).weak());
                }
            } else {
                ui.label(
                    RichText::new(self.text("无法读取登录启动状态", "Sign-in status unavailable"))
                        .weak(),
                );
            }
            ui.separator();
            if ui
                .checkbox(&mut tray, self.text("显示托盘图标", "Show tray icon"))
                .changed()
            {
                self.action = Some(Client::SetTray(tray));
                self.desktop = None;
            }
        } else {
            ui.label(RichText::new(self.text("正在读取设置…", "Reading settings…")).weak());
        }
    }

    fn pack_preferences(&mut self, ui: &mut Ui, palette: Palette) {
        let Some(state) = &self.live else { return };
        let description = match state.packs.active {
            PackSource::Loading => self.text("正在载入…", "Loading…").to_owned(),
            PackSource::BuiltIn => self.text("内置设备库", "Built-in database").to_owned(),
            PackSource::Fallback => self
                .text(
                    "外部设备包无效，正在使用内置库",
                    "Invalid packs. Using built-ins.",
                )
                .to_owned(),
            PackSource::External(n) => {
                if self.chinese {
                    format!("已加载 {n} 个外部文件")
                } else {
                    format!("{n} external files loaded")
                }
            }
        };
        ui.label(description);
        if let Some(revision) = state.packs.revision {
            let label = self.text("生效版本", "Active revision");
            ui.label(RichText::new(format!("{label}: #{revision}")).weak());
        }
        let busy = state.packs.reload == ReloadStatus::Running;
        let label = if busy {
            self.text("正在重载…", "Reloading…")
        } else {
            self.text("重载设备包", "Reload device packs")
        };
        let operation = Operation::ReloadPacks;
        let reload_clicked = ui
            .add_enabled(
                !busy
                    && state.packs.active != PackSource::Loading
                    && !self.requests.status(operation).pending(),
                egui::Button::new(label),
            )
            .clicked();
        let outcome = match state.packs.reload {
            ReloadStatus::Idle | ReloadStatus::Running => None,
            ReloadStatus::Succeeded => Some((
                self.text("设备包已更新", "Device packs updated"),
                palette.success,
            )),
            ReloadStatus::InvalidPack => Some((
                self.text(
                    "校验失败，已保留原设备库",
                    "Validation failed. Previous database retained.",
                ),
                palette.warning,
            )),
            ReloadStatus::ReadFailed => Some((
                self.text(
                    "读取失败，已保留原设备库",
                    "Read failed. Previous database retained.",
                ),
                palette.warning,
            )),
            ReloadStatus::Unavailable => Some((
                self.text("设备读取线程不可用", "Device worker unavailable"),
                palette.warning,
            )),
        };
        if let Some((message, color)) = outcome {
            ui.colored_label(color, message);
        }
        if state.size_save_failed {
            ui.colored_label(
                palette.warning,
                self.text("窗口尺寸保存失败", "Window size could not be saved"),
            );
        }
        if reload_clicked {
            self.action = Some(self.requests.start(operation, Instant::now()));
        }
        self.operation_feedback(ui, operation, palette);
    }
}

struct Reading {
    label: String,
    percent: Option<u8>,
    color: Color32,
}

fn section(ui: &mut Ui, title: &str) {
    ui.heading(RichText::new(title).size(16.0));
}

fn group(ui: &mut Ui, palette: Palette, body: impl FnOnce(&mut Ui)) {
    palette.surface().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 5.0;
        body(ui);
    });
}

fn device_row(ui: &mut Ui, name: &str, reading: Reading, palette: Palette) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 22.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.label(RichText::new(reading.label).color(reading.color).strong());
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                // Elide long names without pushing the reading out of the row.
                ui.add(Label::new(RichText::new(name).strong()).truncate());
            });
        },
    );
    if let Some(percent) = reading.percent {
        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 3.0), egui::Sense::hover());
        if ui.is_rect_visible(rect) {
            ui.painter().rect_filled(rect, 2, palette.border);
            if percent != 0 {
                let mut fill = rect;
                fill.set_width(rect.width() * f32::from(percent.min(100)) / 100.0);
                ui.painter().rect_filled(fill, 2, reading.color);
            }
        }
    }
}

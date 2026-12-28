//! The panel can only display snapshots and emit intents. Fixtures are preview-only.
use crate::operations::{Requests, Status};
use battery_ipc::{
    Client, Operation, Outcome, PackSource, Rejected, ReloadStatus, Snapshot, Value,
};
use egui::{Color32, Frame, Layout, RichText, Ui};
use std::time::Instant;

const INK: Color32 = Color32::from_rgb(28, 44, 64);
const MUTED: Color32 = Color32::from_rgb(80, 99, 120);
const ACCENT: Color32 = Color32::from_rgb(0, 119, 104);
const LOW: Color32 = Color32::from_rgb(181, 75, 26);
const PAPER: Color32 = Color32::from_rgb(241, 245, 249);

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
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(PAPER).inner_margin(18))
            .show_inside(ui, |ui| {
                ui.visuals_mut().override_text_color = Some(INK);
                ui.spacing_mut().item_spacing.y = 9.0;
                ui.horizontal(|ui| {
                    ui.label(RichText::new("BatterySentry").size(23.0).strong());
                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = if self.settings {
                            self.text("返回", "Back")
                        } else {
                            self.text("设置", "Settings")
                        };
                        let button = egui::Button::new(RichText::new(label).size(14.0))
                            .fill(Color32::WHITE)
                            .corner_radius(7);
                        if ui.add_sized([68.0, 28.0], button).clicked() {
                            if self.settings {
                                self.settings = false;
                            } else {
                                self.open_settings();
                            }
                        }
                    });
                });
                let status = match &self.live {
                    None => self.text(
                        "CPU 绘制预览 · 示例数据，未连接设备",
                        "CPU preview · Sample data only",
                    ),
                    Some(s) if s.scanning => self.text("正在刷新设备…", "Reading devices…"),
                    Some(s) if s.failed => {
                        self.text("读取失败，请重试", "Scan failed. Please retry.")
                    }
                    Some(_) => self.text(
                        "关闭窗口后，任务栏继续显示电量",
                        "Closing this window keeps the taskbar active.",
                    ),
                };
                ui.label(RichText::new(status).color(MUTED));
                ui.add_space(3.0);
                egui::ScrollArea::vertical()
                    .id_salt(self.settings)
                    .show(ui, |ui| {
                        if self.settings {
                            self.preferences(ui);
                        } else if self.live.is_some() {
                            self.live_devices(ui);
                        } else {
                            self.devices(ui);
                        }
                    });
            });
        close
    }

    fn live_devices(&mut self, ui: &mut Ui) {
        let Some(state) = &self.live else { return };
        if state.devices.is_empty() && !state.scanning && !state.failed {
            ui.label(self.text("未发现支持的设备", "No supported devices found"));
        }
        for device in &state.devices {
            let (label, percent, ink) = match device.reading {
                Value::Percent(n) => (format!("{n}%"), Some(n), if n <= 30 { LOW } else { ACCENT }),
                Value::Charging(n) => {
                    let charging = self.text("充电中", "Charging");
                    (
                        n.map_or_else(|| charging.to_owned(), |p| format!("{charging} · {p}%")),
                        n,
                        ACCENT,
                    )
                }
                Value::Empty => (self.text("电量极低", "Empty").into(), None, LOW),
                Value::Low => (self.text("电量低", "Low").into(), None, LOW),
                Value::Medium => (self.text("电量中等", "Medium").into(), None, ACCENT),
                Value::Full => (self.text("电量充足", "Full").into(), None, ACCENT),
                Value::Expired => (self.text("读数已过期", "Expired").into(), None, MUTED),
                Value::Unknown => (self.text("暂无读数", "No reading").into(), None, MUTED),
            };
            if device.cached {
                let cached = self.text("缓存", "Cached");
                card(
                    ui,
                    &device.name,
                    &format!("{cached} · {label}"),
                    None,
                    MUTED,
                );
            } else {
                card(ui, &device.name, &label, percent, ink);
            }
        }
        let label = self.text("刷新电量", "Refresh");
        let operation = Operation::Refresh;
        if ui
            .add_enabled(
                !state.scanning && !self.requests.status(operation).pending(),
                egui::Button::new(label).min_size(egui::vec2(ui.available_width(), 36.0)),
            )
            .clicked()
        {
            self.action = Some(self.requests.start(operation, Instant::now()));
        }
        self.operation_feedback(ui, operation);
    }

    fn operation_feedback(&self, ui: &mut Ui, operation: Operation) {
        let (text, color) = match self.requests.status(operation) {
            Status::Idle => return,
            Status::Pending {
                accepted: false, ..
            } => (self.text("正在提交请求…", "Sending request…"), MUTED),
            Status::Pending { accepted: true, .. } => (
                self.text("已受理，等待完成…", "Accepted. Waiting for completion…"),
                MUTED,
            ),
            Status::Rejected(Rejected::Busy) => (
                self.text(
                    "后台正忙，本次请求未受理",
                    "Host busy. Request not accepted.",
                ),
                LOW,
            ),
            Status::Rejected(Rejected::InvalidRequest) => {
                (self.text("请求编号无效", "Invalid request ID."), LOW)
            }
            Status::Rejected(Rejected::Unavailable) | Status::Completed(Outcome::Unavailable) => (
                self.text("后台设备线程不可用", "Device worker unavailable."),
                LOW,
            ),
            Status::Completed(Outcome::Succeeded) => (
                self.text("本次请求已完成", "Your request completed."),
                ACCENT,
            ),
            Status::Completed(Outcome::Superseded) => (
                self.text(
                    "连接或设备包已变化，本轮刷新作废",
                    "Refresh superseded by a connection or catalog change.",
                ),
                LOW,
            ),
            Status::Completed(Outcome::ScanFailed) => {
                (self.text("本次刷新失败", "Your refresh failed."), LOW)
            }
            Status::Completed(Outcome::InvalidPack) => (
                self.text(
                    "本次校验失败，原版本仍生效",
                    "Validation failed. Previous revision retained.",
                ),
                LOW,
            ),
            Status::Completed(Outcome::ReadFailed) => (
                self.text(
                    "本次读取失败，原版本仍生效",
                    "Read failed. Previous revision retained.",
                ),
                LOW,
            ),
            Status::Completed(Outcome::Cancelled) => (
                self.text(
                    "应用正在退出，本次请求未确认完成",
                    "Host is exiting. Completion not confirmed.",
                ),
                LOW,
            ),
            Status::Unknown => (
                self.text(
                    "等待超时，结果未知；请先检查当前状态",
                    "Timed out. Outcome unknown; check the current status before retrying.",
                ),
                LOW,
            ),
        };
        ui.colored_label(color, text);
    }

    fn devices(&mut self, ui: &mut Ui) {
        let percent = [84, 52, 9][self.sample];
        card(
            ui,
            self.text("无线鼠标", "Wireless mouse"),
            &format!("{percent}%"),
            Some(percent),
            if percent <= 10 { LOW } else { ACCENT },
        );
        card(
            ui,
            self.text("机械键盘", "Keyboard"),
            self.text("充电中 · 36%", "Charging · 36%"),
            Some(36),
            ACCENT,
        );
        card(
            ui,
            self.text("无线耳机", "Headset"),
            self.text("缓存 · 65%", "Cached · 65%"),
            None,
            MUTED,
        );
        card(
            ui,
            self.text("游戏手柄", "Controller"),
            self.text("电量低", "Low"),
            None,
            LOW,
        );
        card(
            ui,
            self.text("接收器", "Receiver"),
            self.text("暂无读数", "No reading"),
            None,
            MUTED,
        );
        ui.add_space(3.0);
        let label = RichText::new(self.text("切换示例读数", "Change sample"))
            .color(Color32::WHITE)
            .size(15.0);
        if ui
            .add_sized(
                [ui.available_width(), 36.0],
                egui::Button::new(label).fill(ACCENT).corner_radius(8),
            )
            .clicked()
        {
            self.next_sample();
            ui.ctx().request_repaint();
        }
    }

    fn preferences(&mut self, ui: &mut Ui) {
        ui.label(
            RichText::new(self.text("刷新间隔（秒）", "Refresh interval (seconds)")).size(17.0),
        );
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
        if let Some(state) = &self.live {
            ui.separator();
            ui.label(RichText::new(self.text("Windows 集成", "Windows integration")).size(17.0));
            if let Some((startup, mut tray)) = self.desktop {
                if let Some(mut enabled) = startup {
                    if ui
                        .checkbox(&mut enabled, self.text("登录时启动", "Launch at sign-in"))
                        .changed()
                    {
                        self.action = Some(Client::SetStartup(enabled));
                        self.desktop = None;
                    }
                } else {
                    ui.colored_label(
                        MUTED,
                        self.text("无法读取登录启动状态", "Sign-in status unavailable"),
                    );
                }
                if ui
                    .checkbox(&mut tray, self.text("显示托盘图标", "Show tray icon"))
                    .changed()
                {
                    self.action = Some(Client::SetTray(tray));
                    self.desktop = None;
                }
            } else {
                ui.colored_label(MUTED, self.text("正在读取设置…", "Reading settings…"));
            }
            ui.separator();
            ui.label(RichText::new(self.text("设备包", "Device packs")).size(17.0));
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
            ui.label(RichText::new(description).color(MUTED));
            if let Some(revision) = state.packs.revision {
                let label = self.text("生效版本", "Active revision");
                ui.label(RichText::new(format!("{label}: #{revision}")).color(MUTED));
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
                ReloadStatus::Succeeded => {
                    Some((self.text("设备包已更新", "Device packs updated"), ACCENT))
                }
                ReloadStatus::InvalidPack => Some((
                    self.text(
                        "校验失败，已保留原设备库",
                        "Validation failed. Previous database retained.",
                    ),
                    LOW,
                )),
                ReloadStatus::ReadFailed => Some((
                    self.text(
                        "读取失败，已保留原设备库",
                        "Read failed. Previous database retained.",
                    ),
                    LOW,
                )),
                ReloadStatus::Unavailable => Some((
                    self.text("设备读取线程不可用", "Device worker unavailable"),
                    LOW,
                )),
            };
            if let Some((message, color)) = outcome {
                ui.colored_label(color, message);
            }
            if state.size_save_failed {
                ui.colored_label(
                    LOW,
                    self.text("窗口尺寸保存失败", "Window size could not be saved"),
                );
            }
            if reload_clicked {
                self.action = Some(self.requests.start(operation, Instant::now()));
            }
            self.operation_feedback(ui, operation);
            ui.separator();
            if ui
                .button(
                    RichText::new(self.text(
                        "退出 BatterySentry（停止监控）",
                        "Exit BatterySentry and stop monitoring",
                    ))
                    .color(LOW),
                )
                .clicked()
            {
                self.action = Some(Client::ExitApplication);
            }
            return;
        }
        ui.label(
            RichText::new(self.text(
                "仅用于预览，设置不会保存。",
                "Preview only. Changes are not saved.",
            ))
            .color(MUTED),
        );
    }
}

fn card(ui: &mut Ui, name: &str, label: &str, percent: Option<u8>, ink: Color32) {
    Frame::NONE
        .fill(Color32::WHITE)
        .corner_radius(10)
        .inner_margin(13)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(name).size(16.0));
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(label).color(ink).size(16.0).strong());
                });
            });
            if let Some(n) = percent {
                ui.visuals_mut().extreme_bg_color = Color32::from_rgb(223, 232, 239);
                ui.add(
                    egui::ProgressBar::new(f32::from(n) / 100.0)
                        .desired_height(6.0)
                        .fill(ink),
                );
            }
        });
}

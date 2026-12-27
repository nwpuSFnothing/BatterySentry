//! Native taskbar typography and colors. No main-window layout state.
use crate::model::{BatteryLevel, BatteryValue};

pub const FONT_FAMILY: &str = "Segoe UI";
pub const FONT_WIDGET: i32 = 16;
pub const WEIGHT_BOLD: u32 = 700;

const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

#[derive(Clone, Copy)]
pub struct Theme {
    pub text: u32,
    pub muted: u32,
    accent: u32,
    success: u32,
    warning: u32,
    danger: u32,
}

impl Theme {
    pub const LIGHT: Self = Self {
        text: rgb(30, 41, 59),
        muted: rgb(71, 85, 105),
        accent: rgb(37, 99, 235),
        success: rgb(20, 123, 82),
        warning: rgb(157, 97, 12),
        danger: rgb(190, 55, 61),
    };
    pub const DARK: Self = Self {
        text: rgb(235, 240, 247),
        muted: rgb(165, 179, 196),
        accent: rgb(139, 176, 255),
        success: rgb(94, 223, 165),
        warning: rgb(244, 197, 103),
        danger: rgb(249, 115, 123),
    };
    pub fn ink(self, value: Option<BatteryValue>) -> u32 {
        match value {
            Some(BatteryValue::Percent(0..=10) | BatteryValue::Level(BatteryLevel::Empty)) => {
                self.danger
            }
            Some(BatteryValue::Percent(11..=30) | BatteryValue::Level(BatteryLevel::Low)) => {
                self.warning
            }
            Some(BatteryValue::Level(_) | BatteryValue::Percent(_)) => self.success,
            Some(BatteryValue::Charging | BatteryValue::PercentCharging(_)) => self.accent,
            None => self.muted,
        }
    }
}

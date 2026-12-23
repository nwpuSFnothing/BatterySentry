#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
impl Bounds {
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Devices,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Close,
    Minimize,
    Startup,
    Tray,
    Refresh,
    Exit,
    Scrollbar,
    Settings,
    Back,
    ReloadPacks,
    Option(usize),
}
impl Control {
    pub const COUNT: usize = 10 + crate::config::INTERVALS.len();
    pub fn in_content(self) -> bool {
        matches!(
            self,
            Self::Startup | Self::Tray | Self::Option(_) | Self::ReloadPacks
        )
    }
    pub fn index(self) -> usize {
        match self {
            Self::Close => 0,
            Self::Minimize => 1,
            Self::Startup => 2,
            Self::Tray => 3,
            Self::Refresh => 4,
            Self::Exit => 5,
            Self::Scrollbar => 6,
            Self::Settings => 7,
            Self::Back => 8,
            Self::ReloadPacks => 9,
            Self::Option(i) => 10 + i,
        }
    }
}

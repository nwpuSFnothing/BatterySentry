//! Read-only protocol facts. No probing or operating-system calls belong here.
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Table {
    Razer,
    Asus,
    Omni,
    Steel,
    F83,
}

#[derive(Debug)]
pub struct Model {
    pub table: Table,
    fields: Vec<(&'static str, &'static str)>,
}

impl Model {
    pub fn text(&self, field: &str) -> &'static str {
        self.fields
            .iter()
            .find(|(key, _)| *key == field)
            .map_or("", |(_, value)| *value)
    }

    pub fn number(&self, field: &str) -> i32 {
        number(self.text(field)).unwrap_or(-1)
    }

    pub fn flag(&self, field: &str) -> bool {
        self.text(field) == "true"
    }
}

pub fn number(text: &str) -> Option<i32> {
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => i32::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

pub fn all() -> &'static [Model] {
    static MODELS: OnceLock<Vec<Model>> = OnceLock::new();
    MODELS.get_or_init(|| {
        [
            (Table::Razer, include_str!("../../protocols/razer.csv")),
            (Table::Asus, include_str!("../../protocols/asus.csv")),
            (Table::Omni, include_str!("../../protocols/omni.csv")),
            (Table::Steel, include_str!("../../protocols/steel.csv")),
            (Table::F83, include_str!("../../protocols/f83.csv")),
        ]
        .into_iter()
        .flat_map(|(table, data)| {
            let mut lines = data.lines();
            let keys: Vec<_> = lines.next().unwrap_or_default().split(',').collect();
            lines.map(move |line| Model {
                table,
                fields: keys.iter().copied().zip(line.split(',')).collect(),
            })
        })
        .collect()
    })
}

pub fn find(table: Table, vid: u16, pid: u16) -> Option<&'static Model> {
    all().iter().find(|model| {
        model.table == table
            && model.number("pid") == i32::from(pid)
            && (table != Table::F83 || model.number("vid") == i32::from(vid))
    })
}

pub fn compx(vid: u16, pid: u16) -> bool {
    include_str!("../../protocols/compx.csv")
        .lines()
        .skip(1)
        .any(|line| {
            let mut parts = line.split(',').filter_map(number);
            parts.next() == Some(i32::from(vid)) && parts.next() == Some(i32::from(pid))
        })
}

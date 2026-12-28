//! Windows device discovery, receiver protocols and battery scanning.
use battery_core::{model, protocol};

pub mod catalog;
mod controllers;
mod drivers;
mod hid;
mod receivers;
mod scan;
pub mod win;

pub use hid::{Shutdown, enumerate};
pub use scan::{ScanReading, Scanner, scan};

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod app;
use battery_core::model;
use battery_hid::catalog;
mod cli;
mod config;
mod startup;
mod taskbar;
mod tray;
mod win;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if cli::handle(&args) {
        return;
    }
    if let Err(e) = app::run(&args) {
        if !args.iter().any(|arg| arg == "--background") {
            app::show_error(&e.to_string());
        }
        std::process::exit(1);
    }
}

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod app;
mod catalog;
mod cli;
mod config;
mod controllers;
mod drivers;
mod hid;
mod model;
mod panel;
mod presentation;
mod protocol;
mod receivers;
mod scan;
mod startup;
mod taskbar;
mod theme;
mod tray;
mod ui;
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

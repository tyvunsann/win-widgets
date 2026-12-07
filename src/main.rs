// Hide the console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod claude;
mod config;
mod media;
mod weather;

use eframe::egui;

use app::{Children, Widget};

/// With no arguments this is the main process: it shows the weather widget
/// and starts the other widgets as separate processes (`--widget media`,
/// `--widget claude`). Each widget is its own process so every window can be
/// transparent.
fn main() -> eframe::Result<()> {
    let cfg = &config::CONFIG;

    let args: Vec<String> = std::env::args().collect();
    let child_widget = match args.as_slice() {
        [_, flag, key] if flag == "--widget" => Widget::from_key(key),
        _ => None,
    };
    let (widget, children) = match child_widget {
        Some(w) => {
            app::exit_with_parent();
            (w, None)
        }
        None => (Widget::Weather, Some(Children::spawn())),
    };

    let level = if cfg.start_on_top {
        egui::WindowLevel::AlwaysOnTop
    } else {
        egui::WindowLevel::AlwaysOnBottom
    };

    let viewport = egui::ViewportBuilder::default()
        .with_title(widget.title())
        .with_inner_size(app::widget_size(widget, app::saved_scale(widget)))
        .with_position(app::saved_position(widget))
        .with_decorations(false) // no title bar
        .with_transparent(true) // rounded cards over the wallpaper
        .with_resizable(false)
        .with_taskbar(false) // don't show in the taskbar
        .with_window_level(level);

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        widget.title(),
        options,
        Box::new(move |cc| Ok(Box::new(app::DeskApp::new(cc, widget, children)))),
    )
}

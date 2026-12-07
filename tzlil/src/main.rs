// No console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backend;
mod config;
mod demo;
mod media;
mod model;
mod oauth;
mod queue;
mod spot;
mod ui;
mod webapi;

use std::sync::Arc;

use eframe::egui;

fn main() -> eframe::Result {
    let paths = config::Paths::new();
    config::FileLogger::install(&paths);
    // Panics land in the log file too (there is no console to print them to).
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("panic: {info}");
        default_hook(info);
    }));
    log::info!("Tzlil {} starting", env!("CARGO_PKG_VERSION"));

    let settings = config::Settings::load(&paths);
    // Two worker threads are plenty: network requests and image decoding.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("tzlil-worker")
        .enable_all()
        .build()
        .expect("could not start the async runtime");
    let handle = runtime.handle().clone();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(config::APP_NAME)
            .with_app_id("tzlil")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([780.0, 500.0])
            .with_icon(Arc::new(icon())),
        ..Default::default()
    };
    let result = eframe::run_native(
        config::APP_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(ui::App::new(cc, &handle, paths, settings)))),
    );
    // Don't wait for stuck network calls on the way out.
    runtime.shutdown_timeout(std::time::Duration::from_millis(300));
    result
}

/// The window icon, drawn in code: a teal disc with three sound bars.
fn icon() -> egui::IconData {
    const N: u32 = 64;
    let mut rgba = vec![0u8; (N * N * 4) as usize];
    let bars: [(f32, f32); 3] = [(20.0, 14.0), (32.0, 24.0), (44.0, 9.0)]; // (centre x, half height)
    for y in 0..N {
        for x in 0..N {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let dist = ((fx - 32.0).powi(2) + (fy - 32.0).powi(2)).sqrt();
            // Soft edge for the disc.
            let alpha = (31.0 - dist).clamp(0.0, 1.0);
            let on_bar = bars
                .iter()
                .any(|(cx, half)| (fx - cx).abs() <= 3.5 && (fy - 32.0).abs() <= *half);
            let (r, g, b) = if on_bar { (15, 17, 19) } else { (45, 212, 191) };
            let i = ((y * N + x) * 4) as usize;
            rgba[i..i + 4].copy_from_slice(&[r, g, b, (alpha * 255.0) as u8]);
        }
    }
    egui::IconData {
        rgba,
        width: N,
        height: N,
    }
}

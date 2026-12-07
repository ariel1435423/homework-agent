// No console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backend;
mod config;
mod feed;
mod library;
mod live;
mod media;
mod model;
mod mpv;
mod screens;
mod sponsor;
mod tools;
mod ui;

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
    log::info!("Mabat {} starting", env!("CARGO_PKG_VERSION"));

    let settings = config::Settings::load(&paths);
    // Two worker threads are plenty: network requests and thumbnail decoding.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("mabat-worker")
        .enable_all()
        .build()
        .expect("could not start the async runtime");
    let handle = runtime.handle().clone();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(config::APP_NAME)
            .with_app_id("mabat")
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
    // Don't wait for stuck network calls on the way out. Dropping the runtime
    // also drops the player, which closes its window.
    runtime.shutdown_timeout(std::time::Duration::from_millis(300));
    result
}

/// The window icon, drawn in code: an amber disc with a "play" triangle.
fn icon() -> egui::IconData {
    const N: u32 = 64;
    let mut rgba = vec![0u8; (N * N * 4) as usize];
    // Triangle corners.
    let (a, b, c) = ((25.0f32, 18.0f32), (25.0f32, 46.0f32), (48.0f32, 32.0f32));
    let side = |p: (f32, f32), q: (f32, f32), x: f32, y: f32| (q.0 - p.0) * (y - p.1) - (q.1 - p.1) * (x - p.0);
    for y in 0..N {
        for x in 0..N {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let dist = ((fx - 32.0).powi(2) + (fy - 32.0).powi(2)).sqrt();
            // Soft edge for the disc.
            let alpha = (31.0 - dist).clamp(0.0, 1.0);
            let (s1, s2, s3) = (side(a, b, fx, fy), side(b, c, fx, fy), side(c, a, fx, fy));
            let inside = (s1 <= 0.0 && s2 <= 0.0 && s3 <= 0.0) || (s1 >= 0.0 && s2 >= 0.0 && s3 >= 0.0);
            let (r, g, bl) = if inside { (15, 17, 19) } else { (251, 191, 36) };
            let i = ((y * N + x) * 4) as usize;
            rgba[i..i + 4].copy_from_slice(&[r, g, bl, (alpha * 255.0) as u8]);
        }
    }
    egui::IconData {
        rgba,
        width: N,
        height: N,
    }
}

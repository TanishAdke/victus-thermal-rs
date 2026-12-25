#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adlx;
mod config;
mod controller;
mod mock;
mod powercfg;
mod ryzenadj;
mod startup;
mod telemetry;
mod tray;
mod ui;
mod win_hooks;
mod worker;

use config::AppConfig;
use std::path::PathBuf;
use tracing_appender::rolling;
use tracing_subscriber::EnvFilter;

fn init_logging() -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let log_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("logs")))
        .unwrap_or_else(|| PathBuf::from("logs"));
    let _ = std::fs::create_dir_all(&log_dir);

    let file_appender = rolling::daily(log_dir, "thermal-controller.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(non_blocking)
        .try_init();

    Some(guard)
}

fn main() -> eframe::Result<()> {
    let _log_guard = init_logging();

    let _instance_guard = match win_hooks::SingleInstanceGuard::acquire() {
        Ok(g) => g,
        Err(msg) => {
            tracing::warn!("{msg}");
            return Ok(());
        }
    };
    win_hooks::install_shutdown_handler();

    let config_path = AppConfig::config_path();
    let config = AppConfig::load_from(&config_path);
    let cli_mock = std::env::args().any(|a| a == "--mock");

    let mut worker_config = config.clone();
    if cli_mock {
        worker_config.mock_mode = true;
    }

    let worker = worker::spawn_worker(worker_config);
    let tray = match tray::AppTray::new() {
        Ok(t) => Some(t),
        Err(e) => {
            tracing::warn!("System tray unavailable: {e}");
            None
        }
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("HP Victus Thermal Controller")
            .with_inner_size([940.0, 650.0])
            .with_min_inner_size([720.0, 520.0]),
        ..Default::default()
    };

    eframe::run_native(
        "HP Victus Thermal Controller",
        options,
        Box::new(move |cc| {
            Ok(Box::new(ui::ThermalApp::new(
                cc,
                config,
                config_path,
                worker,
                tray,
                cli_mock,
            )))
        }),
    )
}

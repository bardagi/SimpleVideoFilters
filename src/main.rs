#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod engine;
mod filters;
mod state;
mod ui;
mod winlist;

use anyhow::{Context, Result};
use eframe::egui;
use windows::{
    Win32::UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
    },
    core::{HSTRING, w},
};

use crate::{engine::Engine, state::Shared, ui::panel::Panel};

fn run() -> Result<()> {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        .context("Enabling per-monitor DPI awareness")?;

    let (prefs, config_error) = match config::load() {
        Ok(prefs) => (prefs, None),
        Err(error) => {
            log::warn!("Loading settings: {error:#}");
            (
                Default::default(),
                Some(format!("Could not load settings. {error:#}")),
            )
        }
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([620.0, 820.0])
            .with_min_inner_size([345.0, 410.0])
            .with_clamp_size_to_monitor_size(true),
        ..Default::default()
    };
    eframe::run_native(
        "WindowFilter",
        options,
        Box::new(move |creation| {
            let shared = Shared::new(prefs);
            let engine = Engine::start(shared.clone(), creation.egui_ctx.clone())?;
            Ok(Box::new(Panel::new(shared, engine, config_error)))
        }),
    )
    .map_err(|error| anyhow::anyhow!("{error}"))
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    if let Err(error) = run() {
        log::error!("{error:#}");
        unsafe {
            MessageBoxW(
                None,
                &HSTRING::from(format!("{error:#}")),
                w!("WindowFilter"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

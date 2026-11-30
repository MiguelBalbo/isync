//! iSync — sincroniza músicas com iPods (Classic, Video, nano 1G–4G, mini…)
//! com uma janela de arrastar-e-soltar e um ícone na barra de menus.

mod cd;
mod config;
mod ipod;
mod media;
mod sync;
mod tray;
mod ui;

use eframe::egui;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

/// Shared between the egui window and the native menu-bar item.
#[derive(Clone, Default)]
pub struct Bridge {
    pub ctx: Arc<Mutex<Option<egui::Context>>>,
    pub open_settings: Arc<AtomicBool>,
}

fn main() -> eframe::Result {
    env_logger::init();
    let engine = sync::Engine::start(config::Settings::load());
    let bridge = Bridge::default();
    // `iSync arquivo.mp3 pasta/ …` sincroniza esses itens ao abrir.
    let args: Vec<std::path::PathBuf> = std::env::args_os()
        .skip(1)
        .map(std::path::PathBuf::from)
        .filter(|p| p.exists())
        .collect();
    engine.sync_files(args);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("iSync")
            .with_inner_size([860.0, 620.0])
            .with_min_inner_size([720.0, 520.0])
            .with_drag_and_drop(true)
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/app-icon-512.png"))
                    .expect("ícone embutido inválido"),
            ),
        ..Default::default()
    };
    eframe::run_native(
        "iSync",
        options,
        Box::new(move |cc| {
            tray::install(engine.clone(), bridge.clone());
            Ok(Box::new(ui::App::new(cc, engine, bridge)))
        }),
    )
}

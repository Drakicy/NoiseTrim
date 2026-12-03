#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod gui;
mod startup;
mod tray;
mod updates;

use std::sync::Arc;

use eframe::{egui, icon_data};
use gui::NoiseTrim;

const APP_NAME: &str = "NoiseTrim";
const APP_ID: &str = "noisetrim";
const WINDOW_WIDTH: f32 = 784.0;
const WINDOW_HEIGHT: f32 = 600.0;

fn main() -> eframe::Result<()> {
    if updates::handle_startup().map_err(|error| eframe::Error::AppCreation(error.into()))? {
        return Ok(());
    }

    #[cfg(target_os = "linux")]
    if let Err(error) = noisetrim::audio::prepare_pulse_client() {
        eprintln!("Prepare the local audio server connection: {error:#}");
    }

    // Use the previous settings file on upgrades until a NoiseTrim file exists.
    let previous_settings = eframe::storage_dir("mic-cleaner")
        .map(|dir| dir.join("app.ron"))
        .filter(|file| file.is_file());
    let has_settings = eframe::storage_dir(APP_ID).is_some_and(|dir| dir.join("app.ron").is_file());
    let icon = Arc::new(
        icon_data::from_png_bytes(include_bytes!("../assets/noisetrim.png"))
            .expect("Decode the bundled NoiseTrim icon"),
    );

    eframe::run_native(
        APP_NAME,
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_app_id(APP_ID)
                .with_icon(Arc::clone(&icon))
                .with_inner_size([WINDOW_WIDTH, WINDOW_HEIGHT])
                .with_resizable(false)
                .with_maximize_button(false),
            #[cfg(target_os = "linux")]
            event_loop_builder: Some(Box::new(tray::enable_window_hiding)),
            persistence_path: if has_settings {
                None
            } else {
                previous_settings
            },
            persist_window: false,
            ..Default::default()
        },
        Box::new(move |cc| Ok(Box::new(NoiseTrim::new(cc, &icon)))),
    )
}

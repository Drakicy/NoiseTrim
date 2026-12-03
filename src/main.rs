#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod gui;
mod reopen;
mod startup;
mod tray;
mod updates;

use std::{
    fs::{self, File, TryLockError},
    io,
    path::Path,
    sync::Arc,
};

use anyhow::Context;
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

    let data_dir = eframe::storage_dir(APP_ID)
        .context("Find the NoiseTrim data folder")
        .map_err(|error| eframe::Error::AppCreation(error.into()))?;
    let lock = claim_instance(&data_dir)
        .context("Claim the NoiseTrim instance lock")
        .map_err(|error| eframe::Error::AppCreation(error.into()))?;
    let start_in_tray = std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == startup::TRAY_ARG);
    let Some(_instance) = lock else {
        if !start_in_tray {
            let _ = reopen::show_existing(&data_dir);
        }
        return Ok(());
    };
    let reopen = match reopen::Reopen::publish(&data_dir) {
        Ok(reopen) => Some(reopen),
        Err(error) => {
            eprintln!("Prepare window activation: {error:#}");
            None
        }
    };
    if let Err(error) = startup::migrate() {
        eprintln!("Update the login startup command: {error:#}");
    }

    // Use the previous settings file on upgrades until a NoiseTrim file exists.
    let previous_settings = eframe::storage_dir("mic-cleaner")
        .map(|dir| dir.join("app.ron"))
        .filter(|file| file.is_file());
    let has_settings = data_dir.join("app.ron").is_file();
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
                .with_active(!start_in_tray)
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
        Box::new(move |cc| Ok(Box::new(NoiseTrim::new(cc, &icon, start_in_tray, reopen)))),
    )
}

fn claim_instance(data_dir: &Path) -> io::Result<Option<File>> {
    fs::create_dir_all(data_dir)?;
    // Keep the lock file in place so every launch opens the same file.
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(data_dir.join("instance.lock"))?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_instance_can_start_only_after_the_first_releases_the_lock() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let held = claim_instance(directory.path())?.expect("First instance should start");
        assert!(claim_instance(directory.path())?.is_none());
        drop(held);
        assert!(claim_instance(directory.path())?.is_some());
        Ok(())
    }
}

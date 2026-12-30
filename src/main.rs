mod app;
mod atomic_file;
mod config;
mod disc;
mod net;
mod rip;
mod settings;
mod theme;

use app::{OpenSource, Setup};
use eframe::egui::ViewportBuilder;
use std::path::PathBuf;

/// Also the name of the .desktop file and its `StartupWMClass`, so that desktops
/// find the icon.
const APP_ID: &str = "riprust";
/// Wayland takes the icon from the .desktop file, X11 needs it from the window.
const ICON: &[u8] = include_bytes!("../data/riprust.png");

fn main() -> eframe::Result {
    // `args()` would panic on a file name that is not UTF-8.
    let argument = std::env::args_os().nth(1);
    if argument
        .as_ref()
        .is_some_and(|a| a == "--version" || a == "-V")
    {
        println!("{}", app::VERSION);
        return Ok(());
    }
    let drives = disc::sg::drives();
    // A drive, or a CUE sheet. Without either, the disc in the first drive.
    let open = match argument.map(PathBuf::from) {
        Some(path) => Some(match drives.iter().find(|d| d.path == path) {
            Some(drive) => OpenSource::Drive(drive.clone()),
            None => OpenSource::Image(path),
        }),
        None => drives.first().cloned().map(OpenSource::Drive),
    };
    let state = settings::state_folder(APP_ID).join("state.toml");
    let size = settings::Stored::<config::State>::load(state.clone())
        .0
        .value
        .window;
    let window = ViewportBuilder::default()
        .with_title("riprust")
        .with_app_id(APP_ID)
        .with_icon(eframe::icon_data::from_png_bytes(ICON).unwrap_or_default())
        .with_min_inner_size([900.0, 600.0]);
    let options = eframe::NativeOptions {
        viewport: size.apply(window),
        ..Default::default()
    };
    let setup = Setup {
        config: settings::config_folder(APP_ID).join("config.toml"),
        state,
        drives,
        open,
        follow_theme: true,
    };
    eframe::run_native(
        APP_ID,
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(&cc.egui_ctx, setup)))),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_window_icon_can_be_read() {
        let icon = eframe::icon_data::from_png_bytes(super::ICON).unwrap();
        assert_eq!((icon.width, icon.height), (128, 128));
    }
}

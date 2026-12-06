mod app;
mod canvas;
mod dialogs;
mod icons;
mod i18n;
mod theme;
mod views;

use eframe::egui;

fn main() -> eframe::Result<()> {
    let _log_path = disc_core::logging::init_logger("disc-image-studio", None);

    let mut viewport = egui::ViewportBuilder::default()
        .with_app_id("disc-image-studio")
        .with_drag_and_drop(true)
        .with_title(crate::tf!(
            "DiscImageStudio Rust {} — LabelFlash / DiscT@2 & Калибровка",
            "DiscImageStudio Rust {} — LabelFlash / DiscT@2 & Calibration",
            env!("CARGO_PKG_VERSION")
        ))
        .with_inner_size([1240.0, 780.0])
        .with_min_inner_size([640.0, 520.0]);

    if let Ok(icon) =
        eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/disc-image-studio.png"))
    {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "DiscImageStudio Rust",
        options,
        Box::new(|cc| Ok(Box::new(app::StudioApp::new(cc)))),
    )
}

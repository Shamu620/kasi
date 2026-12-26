#![cfg_attr(windows, windows_subsystem = "windows")]
#![forbid(unsafe_code)]
use eframe::egui;

fn main() -> eframe::Result {
    let files: Vec<std::path::PathBuf> = std::env::args_os().skip(1).map(Into::into).collect();
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Kasi")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([520.0, 320.0])
            .with_icon(egui::IconData { rgba: include_bytes!("../assets/icon64.rgba").to_vec(), width: 64, height: 64 })
            .with_drag_and_drop(true),
        ..Default::default()
    };
    let r = eframe::run_native("Kasi", opts, Box::new(move |cc| Ok(Box::new(kasi::app::App::new(&cc.egui_ctx, files)))));
    if let Err(e) = &r {
        // Without this, a missing graphics driver would look like nothing happening at all.
        rfd::MessageDialog::new()
            .set_title("Kasi could not start")
            .set_description(format!("The window could not be opened: {e}\n\nUpdating your graphics driver usually fixes this. Kasi needs OpenGL 2.0 or newer."))
            .show();
    }
    r
}

#![cfg_attr(windows, windows_subsystem = "windows")]
#![forbid(unsafe_code)]

fn main() {
    let files = std::env::args_os().skip(1).map(Into::into).collect();
    if let Err(e) = kasi::window::run(files) {
        // Without this, a failed start would look like nothing happening at all.
        rfd::MessageDialog::new().set_title("Kasi could not start").set_description(format!("The window could not be opened: {e}")).show();
        std::process::exit(1);
    }
}

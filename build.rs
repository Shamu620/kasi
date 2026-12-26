fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    if let Err(e) = winresource::WindowsResource::new().set_icon("assets/icon.ico").set("FileDescription", "Kasi C/C++ editor").compile() {
        // Only the icon is lost, so never fail the build over it.
        println!("cargo:warning=could not add the icon: {e}");
    }
}

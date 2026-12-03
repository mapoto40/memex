fn main() {
    // Declaring the commands makes them subject to the access control
    // list: a page can call one only through a capability that names it.
    // Without this, every command would be open to every bundled page.
    let attributes =
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&[
            "app_info",
            "check_for_updates",
            "install_update",
            "open_external",
            "pick_folder",
            "reveal_path",
            "save_file",
        ]));
    tauri_build::try_build(attributes).expect("failed to run the Tauri build script");
}

fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "snapshot",
            "battery_history",
            "clear_battery_history",
            "delete_dongle",
            "preferences",
            "app_version",
            "save_preferences",
            "check_update",
            "install_update",
            "open_studio",
            "studio_connect",
            "studio_send",
            "studio_disconnect",
        ]),
    ))
    .expect("build Tauri capability manifest");
}

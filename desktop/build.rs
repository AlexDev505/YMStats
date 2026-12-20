fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "bootstrap",
            "set_sidebar_collapsed",
            "theme_inventory",
            "render_report",
            "save_jpg",
            "import_archive",
            "refresh_archive",
            "connect_account",
            "connect_yandex",
            "cancel_yandex_login",
            "check_for_update",
            "install_update",
        ]),
    ))
    .expect("desktop build configuration");
}

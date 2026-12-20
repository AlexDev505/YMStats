use anyhow::{Context, ensure};
use tauri::{AppHandle, State};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Mutex;

use crate::{CommandResult, error_text};

#[derive(Default)]
pub(crate) struct Updates(Mutex<Option<Update>>);

pub(crate) fn enabled(app: &AppHandle) -> bool {
    app.config().plugins.0.contains_key("updater")
        && (!cfg!(target_os = "linux") || std::env::var_os("APPIMAGE").is_some())
}

#[tauri::command]
pub(crate) async fn check_for_update(
    app: AppHandle,
    state: State<'_, Updates>,
) -> CommandResult<Option<String>> {
    if !enabled(&app) {
        return Ok(None);
    }
    let mut pending = state.0.lock().await;
    *pending = app
        .updater()
        .map_err(error_text)?
        .check()
        .await
        .map_err(error_text)?;
    Ok(pending.as_ref().map(|update| update.version.clone()))
}

#[tauri::command]
pub(crate) async fn install_update(
    app: AppHandle,
    state: State<'_, Updates>,
    version: String,
) -> CommandResult<()> {
    install(app, &state, &version).await.map_err(error_text)
}

async fn install(app: AppHandle, state: &Updates, version: &str) -> anyhow::Result<()> {
    ensure!(enabled(&app), "В этой сборке обновление недоступно");
    let pending = state.0.lock().await;
    let update = pending
        .as_ref()
        .filter(|update| update.version == version)
        .context("Проверьте наличие обновления ещё раз")?;
    update.download_and_install(|_, _| {}, || {}).await?;
    drop(pending);
    app.restart();
}

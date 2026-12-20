use anyhow::{Context, Result};
use tauri::{
    App, AppHandle, Manager, PhysicalSize, RunEvent, State, WebviewWindowBuilder, Window,
    WindowEvent,
};
use ym_stats::{WindowSettings, WindowSize};

use crate::{CommandResult, Desktop, error_text};

const MAIN_WINDOW: &str = "main";

pub(crate) fn create(app: &App) -> Result<()> {
    let state = app.state::<Desktop>();
    let mut config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == MAIN_WINDOW)
        .context("Отсутствуют настройки основного окна")?
        .clone();
    if !state.auth_only {
        let settings = *state
            .window_settings
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        config.maximized = settings.maximized;
        if let Some(size) = settings.size {
            let work_area = app
                .primary_monitor()
                .ok()
                .flatten()
                .or_else(|| app.available_monitors().ok()?.into_iter().next())
                .map(|monitor| {
                    monitor
                        .work_area()
                        .size
                        .to_logical::<f64>(monitor.scale_factor())
                });
            config.width = fit(
                size.width,
                config.min_width,
                work_area.map(|area| area.width),
            );
            config.height = fit(
                size.height,
                config.min_height,
                work_area.map(|area| area.height),
            );
        }
    }
    WebviewWindowBuilder::from_config(app, &config)?.build()?;
    Ok(())
}

fn fit(saved: u32, minimum: Option<f64>, available: Option<f64>) -> f64 {
    let minimum = minimum.unwrap_or(1.0);
    let wanted = f64::from(saved).max(minimum);
    available.map_or(wanted, |limit| wanted.min(limit.max(minimum)))
}

pub(crate) fn remember_size(window: &Window, event: &WindowEvent) {
    if window.label() != MAIN_WINDOW {
        return;
    }
    let state = window.state::<Desktop>();
    if state.auth_only {
        return;
    }
    match event {
        WindowEvent::Resized(size) => {
            let mut settings = state
                .window_settings
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            capture_size(window, Some(*size), &mut settings);
        }
        WindowEvent::CloseRequested { .. } => save_window(window, &state),
        _ => {}
    }
}

pub(crate) fn save_on_exit(app: &AppHandle, event: RunEvent) {
    if matches!(event, RunEvent::ExitRequested { .. })
        && let Some(window) = app.get_webview_window(MAIN_WINDOW)
    {
        let state = app.state::<Desktop>();
        if !state.auth_only {
            save_window(&window.as_ref().window(), &state);
        }
    }
}

fn save_window(window: &Window, state: &Desktop) {
    let mut settings = state
        .window_settings
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    capture_size(window, window.inner_size().ok(), &mut settings);
    if let Err(error) = state.paths.save_window_settings(&settings) {
        eprintln!("{error:#}");
    }
}

fn capture_size(window: &Window, size: Option<PhysicalSize<u32>>, settings: &mut WindowSettings) {
    if window.is_minimized().unwrap_or(false) {
        return;
    }
    settings.maximized = window.is_maximized().unwrap_or(settings.maximized);
    if !settings.maximized
        && let Some(size) = size.filter(|size| size.width > 0 && size.height > 0)
        && let Ok(scale) = window.scale_factor()
    {
        let logical = size.to_logical::<u32>(scale);
        settings.size = Some(WindowSize {
            width: logical.width,
            height: logical.height,
        });
    }
}

#[tauri::command]
pub(crate) fn set_sidebar_collapsed(
    state: State<'_, Desktop>,
    collapsed: bool,
) -> CommandResult<()> {
    let mut settings = state
        .window_settings
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    settings.sidebar_collapsed = collapsed;
    state
        .paths
        .save_window_settings(&settings)
        .map_err(error_text)
}

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use chrono::{Local, NaiveDate};
use serde::{Deserialize, Serialize};
use tauri::{State, WebviewWindow, async_runtime::spawn_blocking};
use tauri_plugin_dialog::DialogExt;
use ym_stats::{AppSettings, Period, PosterFormat, PosterOptions, PosterRange, render_poster};

use crate::{CommandResult, Desktop, error_text};

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ReportPeriod {
    Rolling,
    Day { anchor: NaiveDate },
    Week { anchor: NaiveDate },
    Month { anchor: NaiveDate },
    Year { anchor: NaiveDate },
}

impl ReportPeriod {
    fn range(self) -> Result<PosterRange> {
        match self {
            Self::Rolling => PosterRange::rolling_week(Local::now().date_naive()),
            Self::Day { anchor } => PosterRange::calendar(Period::Day, anchor),
            Self::Week { anchor } => PosterRange::calendar(Period::Week, anchor),
            Self::Month { anchor } => PosterRange::calendar(Period::Month, anchor),
            Self::Year { anchor } => PosterRange::calendar(Period::Year, anchor),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Request {
    id: u32,
    period: ReportPeriod,
    theme: String,
    seed: Option<String>,
    remember_theme: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Reply {
    first: NaiveDate,
    last: NaiveDate,
    html: Option<String>,
    warning: Option<String>,
    seed: Option<String>,
}

#[tauri::command]
pub(crate) async fn render_report(
    state: State<'_, Desktop>,
    request: Request,
) -> CommandResult<Reply> {
    render(&state, request).await.map_err(error_text)
}

async fn render(state: &Desktop, request: Request) -> Result<Reply> {
    let archive = state.paths.archive();
    let range = request.period.range()?;
    let (first, last) = range.dates();
    let mut reply = Reply {
        first,
        last,
        html: None,
        warning: None,
        seed: None,
    };

    let valid_theme = !request.theme.is_empty()
        && request.theme.len() <= 48
        && request.theme.as_bytes()[0].is_ascii_lowercase()
        && request
            .theme
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
    ensure!(valid_theme, "Некорректный ID темы");
    if request.remember_theme {
        let paths = state.paths.clone();
        let theme = request.theme.clone();
        if let Err(error) =
            spawn_blocking(move || paths.save_settings(&AppSettings { theme: Some(theme) })).await?
        {
            reply.warning = Some(error_text(error));
        }
    }

    let mut snapshot = None;
    if archive.try_exists()? {
        let client = state
            .client
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let poster = render_poster(
            &archive,
            range,
            PosterOptions {
                style: &request.theme,
                themes_dir: Some(&state.paths.themes()),
                artwork: client.as_ref(),
                seed: request.seed.as_deref().map(str::parse).transpose()?,
                ..Default::default()
            },
        )
        .await?;
        if let Some(warning) = poster.warning() {
            reply.warning = Some(match reply.warning {
                Some(previous) => format!("{previous}\n{warning}"),
                None => warning.to_owned(),
            });
        }
        if poster.has_data() {
            reply.html = Some(poster.frame_document()?);
            reply.seed = Some(poster.seed().to_string());
            snapshot = Some((request.id, Arc::new(poster)));
        }
    }
    *state
        .poster
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = snapshot;
    Ok(reply)
}

#[tauri::command]
pub(crate) async fn save_jpg(
    window: WebviewWindow,
    state: State<'_, Desktop>,
    report_id: u32,
) -> CommandResult<Option<String>> {
    save(window, &state, report_id).await.map_err(error_text)
}

async fn save(window: WebviewWindow, state: &Desktop, report_id: u32) -> Result<Option<String>> {
    let poster = state
        .poster
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .as_ref()
        .filter(|(id, _)| *id == report_id)
        .map(|(_, poster)| Arc::clone(poster))
        .context("Открытый отчёт изменился. Повторите сохранение.")?;
    let filename = poster
        .default_output(&state.paths.archive(), PosterFormat::Jpeg)
        .with_extension("jpg")
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .context("Не удалось определить имя отчёта")?;
    let path = spawn_blocking(move || {
        window
            .dialog()
            .file()
            .set_parent(&window)
            .set_title("Сохранить отчёт в JPG")
            .set_file_name(filename)
            .add_filter("Изображение JPEG", &["jpg", "jpeg"])
            .blocking_save_file()
    })
    .await?;
    let Some(path) = path else {
        return Ok(None);
    };
    let path = path.into_path()?;
    poster.save(&path, Some(PosterFormat::Jpeg)).await?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

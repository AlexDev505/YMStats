mod oauth;
mod reports;
mod themes;
mod updates;
mod window;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, ensure};
use chrono::{Local, NaiveDate};
use clap::Parser;
use serde::Serialize;
use tauri::{State, WebviewWindow, async_runtime::spawn_blocking};
use tauri_plugin_dialog::DialogExt;
use ym_stats::{
    AppPaths, AppSettings, CollectOptions, CollectionOutcome, WindowSettings, YandexClient,
    collect_history_if_due, credentials, detach_own_console, history_years,
};

const RECENT_COLLECTION: Duration = Duration::from_secs(5 * 60);

#[derive(Parser)]
#[command(
    name = "ym-stats",
    version,
    about = "Приложение и CLI для архива Яндекс Музыки"
)]
struct Args {
    /// Использовать указанный каталог вместо каталога данных приложения.
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// Открыть только окно подключения для фонового сборщика (также -auth).
    #[arg(long)]
    auth: bool,
    /// Использовать пользовательский каталог и системное хранилище токена в CLI.
    #[arg(long, global = true)]
    app_data: bool,
    #[command(subcommand)]
    command: Option<ym_stats::cli::Command>,
}

type CommandResult<T> = Result<T, String>;

struct Desktop {
    paths: AppPaths,
    auth_only: bool,
    window_settings: Mutex<WindowSettings>,
    client: Mutex<Option<YandexClient>>,
    poster: Mutex<Option<(u32, Arc<ym_stats::RenderedPoster>)>>,
    login: oauth::Login,
}

fn error_text(error: impl std::fmt::Display) -> String {
    format!("{error:#}")
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveInfo {
    exists: bool,
    years: Vec<i32>,
    error: Option<String>,
}

async fn archive_info(paths: &AppPaths) -> Result<ArchiveInfo> {
    let path = paths.archive();
    spawn_blocking(move || {
        let exists = path.try_exists()?;
        let result = if exists {
            history_years(&path)
        } else {
            Ok(Vec::new())
        };
        let (years, error) = match result {
            Ok(years) => (years, None),
            Err(error) => (Vec::new(), Some(error_text(error))),
        };
        Ok(ArchiveInfo {
            exists,
            years,
            error,
        })
    })
    .await?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Bootstrap {
    today: NaiveDate,
    auth_only: bool,
    sidebar_collapsed: bool,
    updates_enabled: bool,
    theme: String,
    warning: Option<String>,
    archive: ArchiveInfo,
}

#[tauri::command]
async fn bootstrap(app: tauri::AppHandle, state: State<'_, Desktop>) -> CommandResult<Bootstrap> {
    let paths = state.paths.clone();
    let settings = spawn_blocking(move || paths.load_settings())
        .await
        .map_err(error_text)?;
    let (settings, warning) = match settings {
        Ok(settings) => (settings, None),
        Err(error) => (AppSettings::default(), Some(error_text(error))),
    };
    if !state.auth_only
        && let Ok(Some(client)) = stored_client().await
    {
        *state
            .client
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(client);
    }
    let sidebar_collapsed = state
        .window_settings
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .sidebar_collapsed;
    Ok(Bootstrap {
        today: Local::now().date_naive(),
        auth_only: state.auth_only,
        sidebar_collapsed,
        updates_enabled: !state.auth_only && updates::enabled(&app),
        theme: settings.theme.unwrap_or_else(|| "prism".into()),
        warning,
        archive: archive_info(&state.paths).await.map_err(error_text)?,
    })
}

#[tauri::command]
async fn import_archive(
    window: WebviewWindow,
    state: State<'_, Desktop>,
) -> CommandResult<Option<ImportReply>> {
    let paths = state.paths.clone();
    let imported = spawn_blocking(move || -> Result<Option<usize>> {
        let source = window
            .dialog()
            .file()
            .set_parent(&window)
            .set_title("Импорт архива истории")
            .add_filter("Архив SQLite", &["sqlite3", "sqlite", "db"])
            .blocking_pick_file();
        let Some(source) = source else {
            return Ok(None);
        };
        Ok(Some(paths.import_or_merge_history(source.into_path()?)?))
    })
    .await
    .map_err(error_text)?
    .map_err(error_text)?;
    let Some(added) = imported else {
        return Ok(None);
    };
    let archive = archive_info(&state.paths).await.map_err(error_text)?;
    Ok(Some(ImportReply { archive, added }))
}

#[derive(Serialize)]
struct ImportReply {
    archive: ArchiveInfo,
    added: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Refresh {
    needs_token: bool,
    changed: bool,
    archive: ArchiveInfo,
}

async fn update_archive(
    state: &Desktop,
    client: &YandexClient,
    freshness: Duration,
) -> Result<CollectionOutcome> {
    let outcome = collect_history_if_due(
        state.paths.archive(),
        client,
        CollectOptions::default(),
        freshness,
    )
    .await?;
    *state
        .client
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some(client.clone());
    Ok(outcome)
}

async fn stored_client() -> Result<Option<YandexClient>> {
    let token = spawn_blocking(|| {
        if let Ok(token) = std::env::var("YM_TOKEN")
            && !token.trim().is_empty()
        {
            return Ok(Some(token));
        }
        credentials::load_yandex_token()
    })
    .await??;
    token.as_deref().map(YandexClient::new).transpose()
}

#[tauri::command]
async fn refresh_archive(state: State<'_, Desktop>) -> CommandResult<Refresh> {
    let client = state
        .client
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    let client = match client {
        Some(client) => Some(client),
        None => stored_client().await.map_err(error_text)?,
    };
    let (needs_token, changed) = if let Some(client) = client {
        match update_archive(&state, &client, RECENT_COLLECTION).await {
            Ok(outcome) => (false, matches!(outcome, CollectionOutcome::Collected(_))),
            Err(error) if YandexClient::is_unauthorized(&error) => (true, false),
            Err(error) => return Err(error_text(error)),
        }
    } else {
        (true, false)
    };
    Ok(Refresh {
        needs_token,
        changed,
        archive: archive_info(&state.paths).await.map_err(error_text)?,
    })
}

#[tauri::command]
async fn connect_account(
    app: tauri::AppHandle,
    state: State<'_, Desktop>,
    token: String,
) -> CommandResult<Option<ArchiveInfo>> {
    complete_connection(&app, &state, token)
        .await
        .map_err(error_text)
}

async fn complete_connection(
    app: &tauri::AppHandle,
    state: &Desktop,
    token: String,
) -> Result<Option<ArchiveInfo>> {
    let client = YandexClient::new(&token)?;
    if state.auth_only {
        client.account_uid().await?;
        client.verify_history_access().await?;
    } else {
        update_archive(state, &client, Duration::ZERO).await?;
    }
    spawn_blocking(move || credentials::save_yandex_token(&token)).await??;
    if state.auth_only {
        app.exit(0);
        return Ok(None);
    }
    archive_info(&state.paths).await.map(Some)
}

fn run_desktop(data_dir: Option<PathBuf>, auth_only: bool) -> Result<()> {
    let paths = match data_dir {
        Some(path) => AppPaths::new(path),
        None => AppPaths::installed()?,
    };
    let window_settings = paths.load_window_settings().unwrap_or_else(|error| {
        eprintln!("{error:#}");
        WindowSettings::default()
    });
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(updates::Updates::default())
        .manage(Desktop {
            paths,
            auth_only,
            window_settings: Mutex::new(window_settings),
            client: Mutex::new(None),
            poster: Mutex::new(None),
            login: oauth::Login::default(),
        })
        .setup(|app| {
            if updates::enabled(app.handle()) {
                app.handle()
                    .plugin(tauri_plugin_updater::Builder::new().build())?;
            }
            window::create(app)?;
            Ok(())
        })
        .on_window_event(window::remember_size)
        .invoke_handler(tauri::generate_handler![
            bootstrap,
            window::set_sidebar_collapsed,
            themes::theme_inventory,
            reports::render_report,
            reports::save_jpg,
            import_archive,
            refresh_archive,
            connect_account,
            oauth::connect_yandex,
            oauth::cancel_yandex_login,
            updates::check_for_update,
            updates::install_update,
        ])
        .build(tauri::generate_context!())?
        .run(window::save_on_exit);
    Ok(())
}

fn run(args: Args) -> Result<()> {
    if let Some(command) = args.command {
        ensure!(
            args.data_dir.is_none() && !args.auth,
            "Флаги --data-dir и --auth относятся к запуску окна приложения"
        );
        return tauri::async_runtime::block_on(ym_stats::cli::run(command, args.app_data));
    }
    detach_own_console();
    run_desktop(args.data_dir, args.auth)
}

fn main() {
    let args = Args::parse_from(
        std::env::args_os().map(|arg| if arg == "-auth" { "--auth".into() } else { arg }),
    );
    if let Err(error) = run(args) {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}

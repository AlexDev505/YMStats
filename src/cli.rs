use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use chrono::{Local, NaiveDate};
use clap::Subcommand;

use crate::{
    AppPaths, CollectOptions, CollectionOutcome, DEFAULT_ARCHIVE, MetricsOptions, Period,
    PosterFormat, PosterOptions, PosterRange, YandexClient, collect_history_if_due,
    compute_metrics, credentials, list_themes, render_poster, save_report,
};

#[derive(Subcommand)]
pub enum Command {
    /// Собрать историю по готовому OAuth-токену.
    Collect {
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long)]
        env_file: Option<PathBuf>,
        #[arg(long, default_value_t = 4)]
        concurrency: usize,
        #[arg(long, default_value_t = 50)]
        batch_size: usize,
        #[arg(long, default_value_t = 3)]
        retries: usize,
    },
    /// Запустить фоновый сбор по расписанию.
    #[command(disable_help_flag = true)]
    Daemon {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// Настроить запуск сборщика при входе пользователя в систему.
    #[command(disable_help_flag = true)]
    Autostart {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// Сформировать офлайн-отчёт JSON.
    Metrics {
        #[arg(long)]
        input: Option<PathBuf>,
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long)]
        start_date: Option<NaiveDate>,
        #[arg(long)]
        end_date: Option<NaiveDate>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Сгенерировать музыкальный постер HTML, PNG или JPEG.
    Wrapped {
        #[arg(required_unless_present = "list_styles")]
        period: Option<Period>,
        date: Option<NaiveDate>,
        /// Первая дата своего периода для week, включительно.
        #[arg(long, requires = "end_date", conflicts_with_all = ["date", "list_styles"])]
        start_date: Option<NaiveDate>,
        /// Последняя дата своего периода для week, включительно.
        #[arg(long, requires = "start_date", conflicts_with_all = ["date", "list_styles"])]
        end_date: Option<NaiveDate>,
        /// Сохранить HTML с изолированной рамкой предпросмотра.
        #[arg(long, conflicts_with = "list_styles")]
        preview: bool,
        #[arg(long)]
        input: Option<PathBuf>,
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long)]
        format: Option<PosterFormat>,
        #[arg(long)]
        style: Option<String>,
        #[arg(long)]
        themes_dir: Option<PathBuf>,
        #[arg(long)]
        assets_dir: Option<PathBuf>,
        #[arg(long)]
        list_styles: bool,
        #[arg(long)]
        seed: Option<u64>,
        #[arg(long)]
        with_covers: bool,
        #[arg(long)]
        env_file: Option<PathBuf>,
    },
}

async fn token(env_file: Option<PathBuf>, installed: bool) -> Result<Option<String>> {
    if let Some(value) = credentials::configured_yandex_token(env_file.as_deref())? {
        return Ok(Some(value));
    }
    if installed {
        return tokio::task::spawn_blocking(credentials::load_yandex_token).await?;
    }
    Ok(None)
}

async fn run_daemon(command: Option<&str>, args: Vec<OsString>) -> Result<()> {
    let executable = std::env::current_exe()?
        .with_file_name(format!("ym-stats-daemon{}", std::env::consts::EXE_SUFFIX));
    #[cfg(target_os = "linux")]
    if command.is_none()
        && let Some(image) = std::env::var_os("APPIMAGE")
    {
        return run_appimage_daemon(executable, image, args).await;
    }

    let status = tokio::process::Command::new(&executable)
        .args(command)
        .args(args)
        .status()
        .await
        .with_context(|| format!("Не удалось запустить {}", executable.display()))?;
    ensure!(status.success(), "Фоновый сборщик завершился с {status}");
    Ok(())
}

#[cfg(target_os = "linux")]
async fn run_appimage_daemon(
    bundled: PathBuf,
    image: OsString,
    mut args: Vec<OsString>,
) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;

    if !args
        .iter()
        .any(|arg| arg == "--auth-app" || arg.to_string_lossy().starts_with("--auth-app="))
    {
        args.extend(["--auth-app".into(), image]);
    }
    let background = args.iter().any(|arg| arg == "--background");
    let path = if background {
        // The AppImage mount disappears as soon as the launcher exits.
        let directory = AppPaths::installed()?.archive().with_file_name("bin");
        let path = directory.join("ym-stats-daemon");
        let contents = std::fs::read(&bundled)?;
        std::fs::create_dir_all(&directory)?;
        if !std::fs::read(&path).is_ok_and(|installed| installed == contents) {
            let mut file = tempfile::NamedTempFile::new_in(&directory)?;
            file.write_all(&contents)?;
            file.as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o700))?;
            file.persist(&path)
                .context("Не удалось обновить фоновый сборщик")?;
        }
        path
    } else {
        bundled
    };
    let mut child = tokio::process::Command::new(path);
    child.args(args);
    if background {
        child
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        child
            .spawn()
            .context("Не удалось запустить фоновый сборщик")?;
    } else {
        let status = child.status().await?;
        ensure!(status.success(), "Фоновый сборщик завершился с {status}");
    }
    Ok(())
}

pub async fn run(command: Command, app_data: bool) -> Result<()> {
    let paths = app_data.then(AppPaths::installed).transpose()?;
    let default_archive = || {
        paths
            .as_ref()
            .map_or_else(|| DEFAULT_ARCHIVE.into(), AppPaths::archive)
    };
    match command {
        Command::Collect {
            output,
            env_file,
            concurrency,
            batch_size,
            retries,
        } => {
            let token = token(env_file, app_data)
                .await?
                .context("Передайте готовый токен через YM_TOKEN или --env-file")?;
            let client = YandexClient::new(&token)?.with_retries(retries);
            let outcome = collect_history_if_due(
                output.unwrap_or_else(default_archive),
                &client,
                CollectOptions {
                    concurrency,
                    batch_size,
                },
                Duration::ZERO,
            )
            .await?;
            let result = match outcome {
                CollectionOutcome::Collected(result) => result,
                CollectionOutcome::AlreadyCurrent { result, .. } => {
                    println!(
                        "Архив уже обновлён другим сборщиком. Всего записей: {}",
                        result.total
                    );
                    return Ok(());
                }
            };
            println!(
                "Добавлено: {}; всего: {}; дней в ответе: {}",
                result.added, result.total, result.days
            );
            if !result.missing_tracks.is_empty() || !result.missing_artists.is_empty() {
                println!(
                    "Метаданные недоступны: треков {}, исполнителей {}",
                    result.missing_tracks.len(),
                    result.missing_artists.len()
                );
            }
        }
        Command::Daemon { args } => run_daemon(None, args).await?,
        Command::Autostart { args } => run_daemon(Some("autostart"), args).await?,
        Command::Metrics {
            input,
            output,
            start_date,
            end_date,
            limit,
        } => {
            let output = output.unwrap_or_else(|| {
                paths
                    .as_ref()
                    .map_or_else(|| "data/metrics.json".into(), AppPaths::metrics)
            });
            let report = compute_metrics(
                input.unwrap_or_else(default_archive),
                MetricsOptions {
                    start_date,
                    end_date,
                    limit,
                    ..Default::default()
                },
            )?;
            save_report(&report, &output)?;
            println!(
                "Записей: {}; отчёт: {}",
                report["summary"]["entries"],
                output.display()
            );
        }
        Command::Wrapped {
            period,
            date,
            start_date,
            end_date,
            preview,
            input,
            output,
            format,
            style,
            themes_dir,
            assets_dir,
            list_styles,
            seed,
            with_covers,
            env_file,
        } => {
            let themes_dir = match (themes_dir, &paths) {
                (None, Some(paths)) => {
                    let directory = paths.themes();
                    std::fs::create_dir_all(&directory).with_context(|| {
                        format!("Не удалось создать каталог тем {}", directory.display())
                    })?;
                    Some(directory)
                }
                (directory, _) => directory,
            };
            if list_styles {
                for (id, name) in list_themes(themes_dir.as_deref(), assets_dir.as_deref())? {
                    println!("{id}\t{name}");
                }
                return Ok(());
            }
            let period = period.context("Укажите период: day, week, month или year")?;
            let range = match start_date.zip(end_date) {
                Some((first, last)) => {
                    ensure!(
                        period == Period::Week,
                        "Явные границы используются только с week"
                    );
                    PosterRange::week(first, last)?
                }
                None => PosterRange::calendar(
                    period,
                    date.unwrap_or_else(|| Local::now().date_naive()),
                )?,
            };
            ensure!(
                !preview || format.is_none_or(|value| value == PosterFormat::Html),
                "Предпросмотр сохраняется в HTML"
            );
            let style = match (style, &paths) {
                (None, Some(paths)) => paths.load_settings()?.theme,
                (style, _) => style,
            };
            let artwork = if with_covers || env_file.is_some() {
                let token = token(env_file, app_data)
                    .await?
                    .context("Для обложек передайте готовый токен через YM_TOKEN или --env-file")?;
                Some(YandexClient::new(&token)?.with_retries(1))
            } else {
                None
            };
            let archive = input.unwrap_or_else(default_archive);
            let poster = render_poster(
                &archive,
                range,
                PosterOptions {
                    style: style.as_deref().unwrap_or("prism"),
                    themes_dir: themes_dir.as_deref(),
                    assets_dir: assets_dir.as_deref(),
                    seed,
                    artwork: artwork.as_ref(),
                },
            )
            .await?;
            if let Some(warning) = poster.warning() {
                eprintln!("{warning}");
            }
            let path = output.unwrap_or_else(|| {
                let path = poster.default_output(&archive, format.unwrap_or(PosterFormat::Html));
                if preview {
                    path.with_extension("preview.html")
                } else {
                    path
                }
            });
            if preview {
                poster.save_preview(&path)?;
            } else {
                poster.save(&path, format).await?;
            }
            println!("Постер: {}", path.display());
        }
    }
    Ok(())
}

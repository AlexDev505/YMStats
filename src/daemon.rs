use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{SecondsFormat, Utc};
use clap::Args;
use ym_stats::{
    AppPaths, CollectOptions, CollectionOutcome, YandexClient, collect_history_if_due, credentials,
    detach_own_console, try_claim_daemon,
};

mod autostart;
pub(super) use autostart::{Autostart, run as autostart};

#[derive(Args)]
pub(super) struct Schedule {
    /// Путь к архиву. По умолчанию используется пользовательский каталог.
    #[arg(long)]
    output: Option<PathBuf>,
    /// Интервал между сборами в минутах.
    #[arg(long, default_value_t = 180, value_parser = clap::value_parser!(u32).range(1..))]
    interval_minutes: u32,
    /// Файл с готовым YM_TOKEN. По умолчанию используется системное хранилище.
    #[arg(long)]
    env_file: Option<PathBuf>,
    /// Исполняемый файл десктопного приложения для открытия входа.
    #[arg(long)]
    auth_app: Option<PathBuf>,
}

#[derive(Args)]
pub(super) struct DaemonArgs {
    #[command(flatten)]
    schedule: Schedule,
    /// Писать журнал рядом с архивом.
    #[arg(long)]
    background: bool,
}

struct Log {
    file: Option<File>,
    previous: String,
}

impl Log {
    fn new(archive: &Path, background: bool) -> Result<Self> {
        let file = if background {
            let path = archive.with_extension("daemon.log");
            Some(
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .with_context(|| format!("Не удалось открыть журнал {}", path.display()))?,
            )
        } else {
            None
        };
        Ok(Self {
            file,
            previous: String::new(),
        })
    }

    fn report(&mut self, message: impl Into<String>) {
        let message = message.into();
        let time = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        if let Some(file) = &mut self.file {
            if let Err(error) = writeln!(file, "{time} {message}") {
                eprintln!("Не удалось записать журнал: {error}");
            }
        } else {
            eprintln!("{time} {message}");
        }
        self.previous = message;
    }

    fn report_change(&mut self, message: impl Into<String>) {
        let message = message.into();
        if self.previous != message {
            self.report(message);
        }
    }
}

pub(super) async fn run(args: DaemonArgs) -> Result<()> {
    let path = match &args.schedule.output {
        Some(path) => path.clone(),
        None => AppPaths::installed()?.archive(),
    };
    let _lease =
        try_claim_daemon(&path)?.context("Фоновый сборщик для этого архива уже запущен")?;
    let mut log = Log::new(&path, args.background)?;
    if args.background {
        detach_own_console();
    }
    log.report(format!("Сборщик запущен. Архив {}", path.display()));
    tokio::select! {
        () = run_schedule(&path, &args.schedule, &mut log) => {},
        result = shutdown() => result.context("Не удалось обработать остановку сборщика")?,
    }
    log.report("Сборщик остановлен");
    Ok(())
}

async fn run_schedule(path: &Path, schedule: &Schedule, log: &mut Log) {
    let interval = Duration::from_secs(u64::from(schedule.interval_minutes) * 60);
    let mut rejected = None;
    let mut auth_started = false;
    loop {
        let wait = match run_cycle(
            path,
            schedule,
            interval,
            &mut rejected,
            &mut auth_started,
            log,
        )
        .await
        {
            Ok(wait) => wait,
            Err(error) => {
                log.report_change(format!("Ошибка сбора: {error:#}"));
                interval.min(Duration::from_secs(300))
            }
        };
        tokio::time::sleep(wait.max(Duration::from_secs(1))).await;
    }
}

async fn run_cycle(
    path: &Path,
    schedule: &Schedule,
    interval: Duration,
    rejected: &mut Option<String>,
    auth_started: &mut bool,
    log: &mut Log,
) -> Result<Duration> {
    let configured = credentials::configured_yandex_token(schedule.env_file.as_deref())?;
    let from_store = configured.is_none();
    let token = match configured {
        Some(token) => Some(token),
        None => tokio::task::spawn_blocking(credentials::load_yandex_token).await??,
    };
    if let Some(token) = token.filter(|token| !from_store || rejected.as_ref() != Some(token)) {
        let client = YandexClient::new(&token)?;
        match collect_history_if_due(path, &client, CollectOptions::default(), interval).await {
            Ok(outcome) => {
                *rejected = None;
                *auth_started = false;
                return Ok(match outcome {
                    CollectionOutcome::Collected(result) => {
                        log.report(format!(
                            "Архив обновлён. Добавлено: {}; всего: {}",
                            result.added, result.total
                        ));
                        interval
                    }
                    CollectionOutcome::AlreadyCurrent { collected_at, .. } => {
                        log.report(format!(
                            "Архив уже актуален. Последний сбор {}",
                            collected_at.to_rfc3339()
                        ));
                        interval.saturating_sub(
                            (Utc::now() - collected_at).to_std().unwrap_or_default(),
                        )
                    }
                });
            }
            Err(error) if from_store && YandexClient::is_unauthorized(&error) => {
                *rejected = Some(token)
            }
            Err(error) if YandexClient::is_unauthorized(&error) => {
                log.report_change("Яндекс отклонил токен. Обновите YM_TOKEN или файл --env-file");
                return Ok(Duration::from_secs(30));
            }
            Err(error) => return Err(error),
        }
    }
    if !*auth_started {
        *auth_started = true;
        match open_auth(schedule.auth_app.as_deref()) {
            Ok(true) => log.report("Открыто окно авторизации. Ожидаю токен в системном хранилище"),
            Ok(false) => log
                .report("Ожидаю токен. Используйте --env-file или откройте десктопное приложение"),
            Err(error) => log.report(format!("Не удалось открыть окно авторизации: {error:#}")),
        }
    }
    Ok(Duration::from_secs(15))
}

fn open_auth(configured: Option<&Path>) -> Result<bool> {
    let executable = match configured {
        Some(path) => path.to_owned(),
        None => std::env::current_exe()?
            .with_file_name(format!("ym-stats{}", std::env::consts::EXE_SUFFIX)),
    };
    if configured.is_none() && !executable.try_exists()? {
        return Ok(false);
    }
    let mut command = tokio::process::Command::new(&executable);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW suppresses the console only.
    let mut child = command
        .arg("--auth")
        .env_remove("YM_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("Не удалось запустить {}", executable.display()))?;
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    Ok(true)
}

async fn shutdown() -> io::Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

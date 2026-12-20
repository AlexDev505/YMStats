use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use tokio::process::Command;

use crate::parent;

fn executable(name: &str) -> Option<PathBuf> {
    let path = PathBuf::from(name);
    if path.is_file() {
        return Some(path);
    }
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|variable| std::env::split_paths(&variable).collect::<Vec<_>>())
        .map(|directory| directory.join(name))
        .find(|path| path.is_file())
}

fn browser() -> Result<PathBuf> {
    if let Some(value) = std::env::var_os("YM_STATS_BROWSER") {
        return executable(&value.to_string_lossy())
            .context("Не найден браузер из YM_STATS_BROWSER");
    }
    let names = [
        "google-chrome",
        "chrome",
        "chromium",
        "chromium-browser",
        "msedge",
        "microsoft-edge",
    ];
    for name in names {
        if let Some(browser) = executable(name).or_else(|| executable(&format!("{name}.exe"))) {
            return Ok(browser);
        }
    }
    for variable in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(directory) = std::env::var_os(variable) {
            for path in [
                "Google/Chrome/Application/chrome.exe",
                "Microsoft/Edge/Application/msedge.exe",
            ] {
                let browser = Path::new(&directory).join(path);
                if browser.is_file() {
                    return Ok(browser);
                }
            }
        }
    }
    for name in ["Google Chrome", "Chromium", "Microsoft Edge"] {
        let browser = PathBuf::from(format!("/Applications/{name}.app/Contents/MacOS/{name}"));
        if browser.is_file() {
            return Ok(browser);
        }
    }
    bail!("Для PNG и JPEG укажите YM_STATS_BROWSER или установите Chrome, Chromium либо Edge")
}

pub(super) async fn render(page: &str, path: &Path, extension: &str) -> Result<()> {
    let browser = browser()?;
    std::fs::create_dir_all(parent(path))?;
    let work = tempfile::tempdir_in(parent(path))?;
    let directory = std::path::absolute(work.path())?;
    let html = directory.join("poster.html");
    let image = directory.join(format!("poster.{extension}"));
    std::fs::write(&html, page)?;
    let url = reqwest::Url::from_file_path(&html)
        .map_err(|_| anyhow::anyhow!("Невозможно открыть временный HTML"))?;
    let mut command = Command::new(browser);
    command.kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command
        .args([
            "--headless",
            "--hide-scrollbars",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--force-device-scale-factor=1",
            "--window-size=3840,2160",
            "--virtual-time-budget=2000",
        ])
        .arg(format!(
            "--user-data-dir={}",
            directory.join("profile").display()
        ))
        .arg(format!("--screenshot={}", image.display()))
        .arg(url.as_str());
    let result = tokio::time::timeout(Duration::from_secs(60), command.output())
        .await
        .context("Браузер не завершил экспорт за 60 секунд")??;
    ensure!(
        result.status.success() && image.is_file(),
        "Chrome/Edge не создал изображение"
    );
    let bytes = std::fs::read(&image)?;
    let signature: &[u8] = if extension == "png" {
        b"\x89PNG\r\n\x1a\n"
    } else {
        b"\xff\xd8\xff"
    };
    ensure!(
        bytes.starts_with(signature),
        "Браузер вернул изображение другого формата"
    );
    crate::write_atomic(path, &bytes)
}

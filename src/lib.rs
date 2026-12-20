//! Collect, inspect and visualize a local Yandex Music archive.

pub const DEFAULT_ARCHIVE: &str = "data/history.sqlite3";

mod api;
mod archive;
#[cfg(feature = "cli")]
pub mod cli;
mod collect;
mod coordination;
#[cfg(feature = "credentials")]
pub mod credentials;
mod metrics;
mod storage;
pub mod wrapped;
pub use api::YandexClient;
pub use archive::{SCHEMA_VERSION, history_years, migrate_archive};
pub use collect::{
    CollectOptions, CollectionOutcome, CollectionResult, collect_history, collect_history_if_due,
};
pub use coordination::try_claim_daemon;
pub use metrics::{MetricsOptions, compute_metrics, save_report};
pub use storage::{AppPaths, AppSettings, WindowSettings, WindowSize};
pub use wrapped::{
    Period, PosterFormat, PosterOptions, PosterRange, RenderedPoster, WrappedOptions,
    generate_wrapped, list_themes, render_poster,
};

use std::io::Write;
use std::path::Path;

/// Detach a private Windows console without affecting a terminal that launched us.
#[cfg(any(feature = "cli", feature = "daemon"))]
pub fn detach_own_console() {
    #[cfg(windows)]
    {
        use windows::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
        let mut processes = [0; 1];
        // A single attached process means the console belongs to this executable.
        unsafe {
            if GetConsoleProcessList(&mut processes) == 1 {
                let _ = FreeConsole();
            }
        }
    }
}

pub(crate) fn parse_date(value: &str) -> anyhow::Result<chrono::NaiveDate> {
    let date = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")?;
    anyhow::ensure!(
        date.format("%Y-%m-%d").to_string() == value
            && value.len() == 10
            && !value.starts_with("0000"),
        "Дата должна иметь формат YYYY-MM-DD"
    );
    Ok(date)
}

pub(crate) fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub(crate) fn path_suffix(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
}

pub(crate) fn write_atomic(path: &Path, contents: &[u8]) -> anyhow::Result<()> {
    std::fs::create_dir_all(parent(path))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent(path))?;
    temporary.write_all(contents)?;
    temporary.persist(path)?;
    Ok(())
}

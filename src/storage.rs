use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use directories::BaseDirs;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Paths shared by the installed application and CLI.
#[derive(Clone, Debug)]
pub struct AppPaths {
    root: PathBuf,
}

impl AppPaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn installed() -> Result<Self> {
        let directories = BaseDirs::new().context("Не найден пользовательский каталог данных")?;
        let name = if cfg!(target_os = "linux") {
            "ym-stats"
        } else {
            "YM Stats"
        };
        Ok(Self::new(directories.data_local_dir().join(name)))
    }

    pub fn archive(&self) -> PathBuf {
        self.root.join("history.sqlite3")
    }

    pub fn metrics(&self) -> PathBuf {
        self.root.join("metrics.json")
    }

    pub fn themes(&self) -> PathBuf {
        self.root.join("themes")
    }

    pub fn settings(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    /// Import a selected archive into the application directory. The source
    /// stays intact, and an existing installed archive is never overwritten.
    pub fn import_history(&self, source: impl AsRef<Path>) -> Result<()> {
        crate::archive::import_history(source.as_ref(), &self.archive(), false).map(|_| ())
    }

    /// Copy an archive into a new installation or merge it with an existing
    /// archive of the same account. Returns the number of new plays.
    pub fn import_or_merge_history(&self, source: impl AsRef<Path>) -> Result<usize> {
        crate::archive::import_history(source.as_ref(), &self.archive(), true)
    }

    pub fn load_settings(&self) -> Result<AppSettings> {
        load_json(&self.settings())
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<()> {
        save_json(&self.settings(), settings)
    }

    pub fn load_window_settings(&self) -> Result<WindowSettings> {
        load_json(&self.window_settings())
    }

    pub fn save_window_settings(&self, settings: &WindowSettings) -> Result<()> {
        save_json(&self.window_settings(), settings)
    }

    fn window_settings(&self) -> PathBuf {
        self.root.join("window.json")
    }
}

fn load_json<T: Default + DeserializeOwned>(path: &Path) -> Result<T> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(T::default()),
        Err(error) => {
            return Err(error).with_context(|| format!("Не удалось прочитать {}", path.display()));
        }
    };
    serde_json::from_slice(&bytes)
        .with_context(|| format!("Некорректные настройки в {}", path.display()))
}

fn save_json(path: &Path, settings: &impl Serialize) -> Result<()> {
    crate::write_atomic(path, &serde_json::to_vec_pretty(settings)?)
        .with_context(|| format!("Не удалось сохранить {}", path.display()))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct AppSettings {
    pub theme: Option<String>,
}

/// Normal client-area size in logical pixels, before maximizing the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct WindowSize {
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WindowSettings {
    pub size: Option<WindowSize>,
    pub maximized: bool,
    pub sidebar_collapsed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_default_and_round_trip() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let app = AppPaths::new(dir.path());
        assert_eq!(app.load_settings()?, AppSettings::default());
        let settings = AppSettings {
            theme: Some("midnight".into()),
        };
        app.save_settings(&settings)?;
        assert_eq!(app.load_settings()?, settings);
        Ok(())
    }

    #[test]
    fn window_settings_are_independent_from_theme_settings() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let app = AppPaths::new(dir.path());
        assert_eq!(app.load_window_settings()?, WindowSettings::default());
        let layout = WindowSettings {
            size: Some(WindowSize {
                width: 1080,
                height: 640,
            }),
            maximized: true,
            sidebar_collapsed: true,
        };
        app.save_window_settings(&layout)?;
        app.save_settings(&AppSettings {
            theme: Some("midnight".into()),
        })?;
        assert_eq!(app.load_window_settings()?, layout);
        Ok(())
    }
}

//! Blocking access to the operating system's credential store.

use anyhow::{Context, Result, ensure};
use keyring::{Entry, Error};

/// Read a token explicitly provided through the environment or a dotenv file.
#[cfg(any(feature = "cli", feature = "daemon"))]
pub fn configured_yandex_token(env_file: Option<&std::path::Path>) -> Result<Option<String>> {
    if let Some(value) = std::env::var("YM_TOKEN")
        .ok()
        .filter(|value| !value.trim().is_empty())
    {
        return Ok(Some(value));
    }
    if let Some(path) = env_file {
        for line in dotenvy::from_path_iter(path)
            .with_context(|| format!("Не удалось открыть {}", path.display()))?
        {
            // A malformed line can contain credentials. Do not include it in errors.
            let (key, value) =
                line.map_err(|_| anyhow::anyhow!("Проверьте синтаксис файла {}", path.display()))?;
            if key == "YM_TOKEN" && !value.trim().is_empty() {
                return Ok(Some(value));
            }
        }
    }
    Ok(None)
}

fn yandex_entry() -> Result<Entry> {
    ensure!(
        cfg!(any(
            target_os = "windows",
            target_os = "macos",
            target_os = "linux"
        )),
        "На этой платформе системное хранилище токена не настроено"
    );
    Entry::new("ym-stats", "yandex-music")
        .context("Не удалось открыть хранилище токена Яндекс Музыки")
}

pub fn load_yandex_token() -> Result<Option<String>> {
    match yandex_entry()?.get_password() {
        Ok(token) => Ok(Some(token)),
        Err(Error::NoEntry) => Ok(None),
        Err(error) => Err(error).context("Не удалось прочитать токен из системного хранилища"),
    }
}

pub fn save_yandex_token(token: &str) -> Result<()> {
    let token = token.trim();
    ensure!(!token.is_empty(), "Передайте токен Яндекс Музыки");
    yandex_entry()?
        .set_password(token)
        .context("Не удалось сохранить токен в системном хранилище")
}

pub fn clear_yandex_token() -> Result<()> {
    match yandex_entry()?.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(error) => Err(error).context("Не удалось удалить токен из системного хранилища"),
    }
}

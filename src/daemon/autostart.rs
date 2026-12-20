use std::path::Path;

use anyhow::{Context, Result, ensure};
use clap::Subcommand;

use super::Schedule;

#[derive(Subcommand)]
pub(crate) enum Autostart {
    /// Зарегистрировать сборщик для следующего входа в систему.
    Enable {
        #[command(flatten)]
        schedule: Schedule,
    },
    /// Удалить регистрацию автозапуска.
    Disable,
    /// Показать, зарегистрирован ли автозапуск.
    Status,
}

pub(crate) fn run(action: Autostart) -> Result<()> {
    let enabled = match action {
        Autostart::Enable { schedule } => {
            let exe = std::env::current_exe()?;
            let mut command = vec![path_string(&exe)?];
            #[cfg(target_os = "linux")]
            if let Some(image) = std::env::var_os("APPIMAGE") {
                let image = std::path::absolute(image)?;
                ensure!(
                    image.is_file(),
                    "Файл AppImage недоступен: {}",
                    image.display()
                );
                command = vec![path_string(&image)?, "daemon".into()];
            }
            command.extend([
                "--background".into(),
                "--interval-minutes".into(),
                schedule.interval_minutes.to_string(),
            ]);
            if let Some(path) = schedule.output {
                command.extend(["--output".into(), path_string(&std::path::absolute(path)?)?]);
            }
            for (option, path) in [
                ("--env-file", schedule.env_file),
                ("--auth-app", schedule.auth_app),
            ] {
                if let Some(path) = path {
                    ensure!(path.is_file(), "Файл недоступен: {}", path.display());
                    command.extend([option.into(), path_string(&std::path::absolute(path)?)?]);
                }
            }
            platform::register(&command)?;
            true
        }
        Autostart::Disable => {
            platform::unregister()?;
            false
        }
        Autostart::Status => platform::is_registered()?,
    };
    println!(
        "{}",
        if enabled {
            "Автозапуск включён"
        } else {
            "Автозапуск выключен"
        }
    );
    Ok(())
}

fn path_string(path: &Path) -> Result<String> {
    Ok(path
        .to_str()
        .with_context(|| format!("Путь автозапуска не читается как UTF-8: {}", path.display()))?
        .to_owned())
}

#[cfg(windows)]
#[path = "autostart_windows.rs"]
mod platform;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod platform {
    use std::io::{ErrorKind, Write};
    use std::path::PathBuf;

    use anyhow::{Context, Result, ensure};
    use directories::BaseDirs;

    fn registration_path() -> Result<PathBuf> {
        let dirs = BaseDirs::new().context("Не найден пользовательский каталог автозапуска")?;
        #[cfg(target_os = "linux")]
        let path = dirs
            .config_dir()
            .join("autostart/ym-stats-collector.desktop");
        #[cfg(target_os = "macos")]
        let path = dirs
            .home_dir()
            .join("Library/LaunchAgents/local.ym-stats.collector.plist");
        Ok(path)
    }

    pub(super) fn register(command: &[String]) -> Result<()> {
        let path = registration_path()?;
        let directory = path.parent().context("Не найден каталог автозапуска")?;
        std::fs::create_dir_all(directory)?;
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        file.write_all(registration(command)?.as_bytes())?;
        file.persist(path)
            .context("Не удалось записать регистрацию автозапуска")?;
        Ok(())
    }

    pub(super) fn unregister() -> Result<()> {
        match std::fs::remove_file(registration_path()?) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).context("Не удалось удалить регистрацию автозапуска"),
        }
    }

    pub(super) fn is_registered() -> Result<bool> {
        Ok(registration_path()?.try_exists()?)
    }

    #[cfg(target_os = "linux")]
    fn registration(command: &[String]) -> Result<String> {
        let arguments = command
            .iter()
            .map(|arg| quote_exec(arg))
            .collect::<Result<Vec<_>>>()?
            .join(" ");
        Ok(format!(
            "[Desktop Entry]\nType=Application\nName=YM Stats Collector\nExec={arguments}\nTerminal=false\n"
        ))
    }

    #[cfg(target_os = "linux")]
    fn quote_exec(arg: &str) -> Result<String> {
        ensure!(
            !arg.contains(['\n', '\r', '\t']),
            "Путь автозапуска содержит управляющий символ"
        );
        let mut quoted = String::from("\"");
        for ch in arg.chars() {
            match ch {
                '"' | '`' | '$' => {
                    quoted.push_str("\\\\");
                    quoted.push(ch);
                }
                '\\' => quoted.push_str("\\\\\\\\"),
                '%' => quoted.push_str("%%"),
                _ => quoted.push(ch),
            }
        }
        quoted.push('"');
        Ok(quoted)
    }

    #[cfg(target_os = "macos")]
    fn registration(command: &[String]) -> Result<String> {
        let mut arguments = String::new();
        for arg in command {
            ensure!(
                !arg.chars()
                    .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\r' | '\n')),
                "Путь автозапуска содержит управляющий символ"
            );
            let escaped = arg
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('\r', "&#13;");
            arguments.push_str(&format!("<string>{escaped}</string>\n"));
        }
        Ok(format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n<key>Label</key><string>local.ym-stats.collector</string>\n<key>ProgramArguments</key><array>\n{arguments}</array>\n<key>RunAtLoad</key><true/>\n</dict>\n</plist>\n"
        ))
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform {
    use anyhow::{Result, bail};

    pub(super) fn register(_: &[String]) -> Result<()> {
        unavailable()
    }
    pub(super) fn unregister() -> Result<()> {
        unavailable()
    }
    pub(super) fn is_registered() -> Result<bool> {
        unavailable()
    }

    fn unavailable<T>() -> Result<T> {
        bail!("На этой платформе автозапуск не поддерживается")
    }
}

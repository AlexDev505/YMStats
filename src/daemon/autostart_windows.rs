use std::ffi::OsString;
use std::io::ErrorKind;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize, IPersistFile,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Startup, IShellLinkW, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWMINNOACTIVE;
use windows::core::{HSTRING, Interface, w};

struct Apartment;

impl Apartment {
    fn new() -> Result<Self> {
        // Shell Link objects stay on the thread that creates them.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .context("Не удалось открыть сеанс COM")?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // Balance the successful initialization on this same thread.
        unsafe { CoUninitialize() };
    }
}

fn shortcut_path() -> Result<PathBuf> {
    // The shell allocates the returned UTF-16 path and transfers ownership to us.
    let path = unsafe {
        let value = SHGetKnownFolderPath(&FOLDERID_Startup, KF_FLAG_DONT_VERIFY, None)
            .context("Не удалось найти пользовательскую папку «Автозагрузка»")?;
        let path = OsString::from_wide(value.as_wide());
        CoTaskMemFree(Some(value.0.cast()));
        path
    };
    Ok(PathBuf::from(path).join("YM Stats Collector.lnk"))
}

fn write_shortcut(path: &Path, command: &[String]) -> Result<()> {
    let (executable, arguments) = command.split_first().context("Команда автозапуска пуста")?;
    let directory = path.parent().context("Не найдена папка «Автозагрузка»")?;
    let working_directory = Path::new(executable)
        .parent()
        .context("Не найдена папка программы")?;
    let arguments = arguments
        .iter()
        .map(|value| quote(value))
        .collect::<Vec<_>>()
        .join(" ");
    let _apartment = Apartment::new()?;
    std::fs::create_dir_all(directory)?;
    let temporary = tempfile::Builder::new()
        .prefix(".ym-stats-")
        .suffix(".tmp")
        .tempfile_in(directory)?
        .into_temp_path();
    let temporary_path: &Path = temporary.as_ref();
    // Pass live, null-terminated Windows strings to the Shell Link object.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(executable.as_str()))?;
        link.SetArguments(&HSTRING::from(arguments.as_str()))?;
        link.SetWorkingDirectory(&HSTRING::from(working_directory))?;
        link.SetDescription(w!("YM Stats: фоновый сбор истории Яндекс Музыки"))?;
        link.SetShowCmd(SW_SHOWMINNOACTIVE)?;
        let file: IPersistFile = link.cast()?;
        file.Save(&HSTRING::from(temporary_path), false)?;
    }
    temporary.persist(path)?;
    Ok(())
}

pub(super) fn register(command: &[String]) -> Result<()> {
    let path = shortcut_path()?;
    write_shortcut(&path, command)
        .with_context(|| format!("Не удалось записать ярлык автозапуска {}", path.display()))
}

pub(super) fn unregister() -> Result<()> {
    let path = shortcut_path()?;
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => {
            Err(error).with_context(|| format!("Не удалось удалить ярлык {}", path.display()))
        }
    }
}

pub(super) fn is_registered() -> Result<bool> {
    let path = shortcut_path()?;
    path.try_exists()
        .with_context(|| format!("Не удалось проверить ярлык {}", path.display()))
}

fn quote(argument: &str) -> String {
    let mut quoted = String::from("\"");
    let mut slashes = 0;
    for ch in argument.chars() {
        if ch == '\\' {
            slashes += 1;
            continue;
        }
        if ch == '"' {
            slashes = slashes * 2 + 1;
        }
        quoted.extend(std::iter::repeat_n('\\', slashes));
        quoted.push(ch);
        slashes = 0;
    }
    quoted.extend(std::iter::repeat_n('\\', slashes * 2));
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::STGM_READ;

    #[test]
    fn shortcut_preserves_arguments_and_can_be_replaced() -> Result<()> {
        let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let path = directory.path().join("probe.lnk");
        let mut command = vec![
            std::env::current_exe()?.to_string_lossy().into_owned(),
            "--background".into(),
            "--interval-minutes".into(),
            "180".into(),
            "--output".into(),
            r"C:\Тест автозапуска\history.sqlite3".into(),
        ];
        write_shortcut(&path, &command)?;
        command[3] = "45".into();
        write_shortcut(&path, &command)?;

        let _apartment = Apartment::new()?;
        let mut arguments = [0; 512];
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.cast::<IPersistFile>()?
                .Load(&HSTRING::from(path.as_path()), STGM_READ)?;
            link.GetArguments(&mut arguments)?;
            assert_eq!(link.GetShowCmd()?, SW_SHOWMINNOACTIVE);
        }
        let length = arguments.iter().position(|&value| value == 0).unwrap();
        assert_eq!(
            String::from_utf16(&arguments[..length])?,
            r#""--background" "--interval-minutes" "45" "--output" "C:\Тест автозапуска\history.sqlite3""#
        );
        Ok(())
    }
}

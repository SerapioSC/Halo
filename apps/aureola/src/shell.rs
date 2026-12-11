//! Aureola as an ordinary installed app, without an installer: when it runs from its install folder
//! (`%LOCALAPPDATA%\Programs\Aureola`), it keeps its Start-menu shortcut pointing at itself and
//! removes what the old install left behind (a "start with Windows" entry for `aureola-daemon.exe`).
//! Builds run from anywhere else (`target\debug`) leave the system alone.

use std::path::{Path, PathBuf};

/// Where Aureola lives: `%LOCALAPPDATA%\Programs\Aureola`.
pub fn install_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|local| PathBuf::from(local).join("Programs").join("Aureola"))
}

/// Whether this process runs from the install folder.
pub fn installed() -> bool {
    let (Ok(exe), Some(dir)) = (std::env::current_exe(), install_dir()) else { return false };
    exe.parent().is_some_and(|parent| same_path(parent, &dir))
}

fn same_path(a: &Path, b: &Path) -> bool {
    let clean = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
    clean(a) == clean(b)
}

/// Fixes the Start-menu shortcut and removes the old autostart entry, on a background thread.
pub fn integrate() {
    if !installed() {
        return;
    }
    let spawned = std::thread::Builder::new().name("aureola-shell".into()).spawn(|| {
        #[cfg(windows)]
        {
            if let Ok(exe) = std::env::current_exe()
                && let Some(programs) = start_menu_programs()
            {
                match imp::write_shortcut(&programs.join("Aureola.lnk"), &exe, "Auréola, sua assistente no PC") {
                    Ok(()) => tracing::debug!("Start-menu shortcut up to date"),
                    Err(e) => tracing::warn!("could not write the Start-menu shortcut: {e}"),
                }
            }
            imp::remove_old_autostart();
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("could not start the shell thread: {e}");
    }
}

fn start_menu_programs() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(|roaming| PathBuf::from(roaming).join(r"Microsoft\Windows\Start Menu\Programs"))
        .filter(|dir| dir.is_dir())
}

#[cfg(windows)]
mod imp {
    use std::path::Path;

    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{HSTRING, Interface};

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    /// Writes (or rewrites) a shortcut at `lnk` that opens `target`.
    pub fn write_shortcut(lnk: &Path, target: &Path, description: &str) -> windows::core::Result<()> {
        // SAFETY: COM on this thread (apartment-threaded, as the shell objects want); every
        // string outlives its call.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(target.as_os_str()))?;
            if let Some(dir) = target.parent() {
                link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
            }
            link.SetDescription(&HSTRING::from(description))?;
            link.SetIconLocation(&HSTRING::from(target.as_os_str()), 0)?;
            let file: IPersistFile = link.cast()?;
            file.Save(&HSTRING::from(lnk.as_os_str()), true)?;
        }
        Ok(())
    }

    /// The old install started `aureola-daemon.exe` at login; Aureola now runs only while it is open.
    pub fn remove_old_autostart() {
        use winreg::RegKey;
        use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE};

        let Ok(run) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN_KEY, KEY_READ | KEY_SET_VALUE)
        else {
            return;
        };
        let old = run.get_value::<String, _>("Aureola").is_ok_and(|command| {
            let command = command.to_ascii_lowercase();
            command.contains("aureola-daemon.exe") || command.contains("aureola-hud.exe")
        });
        if old {
            match run.delete_value("Aureola") {
                Ok(()) => tracing::info!("removed the old \"start with Windows\" entry (aureola-daemon.exe)"),
                Err(e) => tracing::warn!("could not remove the old autostart entry: {e}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_compare_without_case_or_trailing_slash() {
        assert!(same_path(
            Path::new(r"C:\Users\A\AppData\Local\Programs\Aureola\"),
            Path::new(r"c:\users\a\appdata\local\programs\aureola")
        ));
        assert!(!same_path(Path::new(r"C:\target\debug"), Path::new(r"C:\Programs\Aureola")));
    }
}

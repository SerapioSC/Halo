//! "Start with Windows": a value named `Halo` under
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. The registry is the source of truth, and
//! it is only written when the user clicks the tray item — never at startup.

use std::io;
use std::path::Path;

use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "Halo";

fn command_for(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

/// True when Windows will start *this* daemon executable at login.
pub fn is_enabled() -> io::Result<bool> {
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(RUN_KEY)?;
    match key.get_value::<String, _>(VALUE_NAME) {
        Ok(command) => Ok(command.eq_ignore_ascii_case(&command_for(&std::env::current_exe()?))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub fn set_enabled(enabled: bool) -> io::Result<()> {
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
    if enabled {
        key.set_value(VALUE_NAME, &command_for(&std::env::current_exe()?))
    } else {
        match key.delete_value(VALUE_NAME) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

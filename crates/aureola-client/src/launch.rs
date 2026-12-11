//! Starting Aureola on demand for terminal clients (the CLI): `Aureola.exe --headless`, the brain without
//! a window. The window, when opened later, uses that same brain.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use aureola_core::Paths;

use crate::{Client, ClientError, Result};

/// How long a freshly started Aureola gets to open its gateway.
const START_TIMEOUT: Duration = Duration::from_secs(10);

/// Connects to Aureola, starting it without a window first if it is not running. Returns the client
/// and whether this call had to start it. Aureola is `Aureola.exe` next to the running executable.
pub async fn connect_or_start(paths: &Paths, client_name: &str) -> Result<(Client, bool)> {
    // Any failure (no gateway file, a stale or broken one, a port now used by something else)
    // is worth a start: a second brain refuses to run while the first one holds its lock.
    if let Ok(client) = Client::connect_discovered(paths, client_name).await {
        return Ok((client, false));
    }

    let exe = app_exe()?;
    spawn_detached(&exe, &["--headless"])
        .map_err(|source| ClientError::Spawn { path: exe.display().to_string(), source })?;

    let started = Instant::now();
    while started.elapsed() < START_TIMEOUT {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let Ok(client) = Client::connect_discovered(paths, client_name).await {
            return Ok((client, true));
        }
    }
    Err(ClientError::StartTimeout)
}

/// `Aureola.exe` in the folder of the running executable.
pub fn app_exe() -> Result<PathBuf> {
    let name = if cfg!(windows) { "Aureola.exe" } else { "Aureola" };
    let exe = std::env::current_exe()
        .map_err(|source| ClientError::Spawn { path: name.into(), source })?
        .with_file_name(name);
    if exe.exists() { Ok(exe) } else { Err(ClientError::DaemonMissing(exe.display().to_string())) }
}

/// Starts `exe` fully detached: no console, its own process group, and **no inherited handles**.
/// `std::process::Command` always lets the child inherit every inheritable handle of this process;
/// when we run inside a script those include the script's output pipes, and a long-lived process
/// holding them makes the script wait forever. So this calls `CreateProcessW` directly with
/// `bInheritHandles = FALSE`. Environment variables (e.g. `AUREOLA_HOME`) still pass.
#[cfg(windows)]
pub fn spawn_detached(exe: &Path, args: &[&str]) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CREATE_NEW_PROCESS_GROUP, CreateProcessW, DETACHED_PROCESS, PROCESS_INFORMATION, STARTUPINFOW,
    };

    let application: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    // CreateProcessW may write to the command line buffer, so it must be our own mutable copy.
    let mut command_line: Vec<u16> = Vec::new();
    for (i, part) in std::iter::once(exe.as_os_str()).chain(args.iter().map(OsStr::new)).enumerate() {
        if i > 0 {
            command_line.push(u16::from(b' '));
        }
        command_line.push(u16::from(b'"'));
        command_line.extend(part.encode_wide());
        command_line.push(u16::from(b'"'));
    }
    command_line.push(0);

    // SAFETY: zeroed STARTUPINFOW / PROCESS_INFORMATION are valid initial values; every pointer
    // passed is either null or points to a live, NUL-terminated buffer owned by this function.
    unsafe {
        let mut startup: STARTUPINFOW = std::mem::zeroed();
        startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut process: PROCESS_INFORMATION = std::mem::zeroed();
        let ok = CreateProcessW(
            application.as_ptr(),
            command_line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP,
            std::ptr::null(),
            std::ptr::null(),
            &startup,
            &mut process,
        );
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        CloseHandle(process.hProcess);
        CloseHandle(process.hThread);
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn spawn_detached(exe: &Path, args: &[&str]) -> std::io::Result<()> {
    std::process::Command::new(exe).args(args).spawn().map(drop)
}

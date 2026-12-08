use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use halo_client::{Client, ClientError, read_gateway_info};
use halo_core::Paths;
use halo_core::secrets::{self, KeySource};

mod chat;
mod console;

const CLIENT_NAME: &str = "halo-cli";
const LOG_FILE_PREFIX: &str = "halo-daemon";
const KEY_PAGE: &str = "https://aistudio.google.com/apikey";

/// Talk to the Halo daemon. With no command, starts Halo (if needed) and shows its status.
#[derive(Parser)]
#[command(name = "halo", version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Start Halo if needed and show its status (what double-clicking halo.exe does; that also
    /// opens the chat).
    Open,
    /// Chat with Halo in this terminal.
    Chat,
    /// Ask Halo one thing and print the answer.
    Ask {
        /// The message, e.g. `halo ask list the 10 biggest files in Downloads`.
        #[arg(required = true, trailing_var_arg = true)]
        text: Vec<String>,
    },
    /// Manage the Gemini API key (kept in Windows Credential Manager).
    Key {
        #[command(subcommand)]
        action: KeyAction,
    },
    /// Show today's estimated spending, the limits and the model's price.
    Cost,
    /// Start the daemon in the background.
    Start,
    /// Stop the daemon.
    Stop,
    /// Check that the daemon answers, and how fast.
    Ping {
        /// Number of pings.
        #[arg(short = 'n', long, default_value_t = 5)]
        count: u32,
    },
    /// Show the daemon's status and where its files are.
    Info,
    /// Print daemon events as they happen (Ctrl+C to stop).
    Events,
    /// Show the daemon log.
    Logs {
        /// Lines to show from the end.
        #[arg(short = 'n', long, default_value_t = 40)]
        lines: usize,
        /// Keep printing new lines as they are written.
        #[arg(short, long)]
        follow: bool,
        /// Only print the log folder.
        #[arg(long)]
        path: bool,
    },
}

#[derive(Subcommand)]
enum KeyAction {
    /// Store a key (you paste it; it is not shown).
    Set,
    /// Show whether a key is set and where it comes from.
    Status,
    /// Delete the stored key.
    Remove,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    // Double-clicked in Explorer (or a shortcut): the console window is ours alone and would
    // vanish the moment we exit, so keep it open until the user has read it.
    let own_window = owns_console_window();
    let code = match run(cli.command.unwrap_or(Command::Open), own_window).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    };
    if own_window {
        print!("\nPress Enter to close this window.");
        let _ = std::io::stdout().flush();
        let _ = std::io::stdin().read_line(&mut String::new());
    }
    code
}

/// True when Windows opened a console window just for us (double-click, shortcut): no other
/// process shares the console, and both stdin and stdout are that console. Scripts and tools that
/// pipe our output never match, so they are never left waiting for Enter.
#[cfg(windows)]
fn owns_console_window() -> bool {
    use std::io::IsTerminal;
    use windows_sys::Win32::System::Console::GetConsoleProcessList;

    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return false;
    }
    let mut ids = [0u32; 2];
    // SAFETY: the buffer is valid for `ids.len()` process ids.
    let count = unsafe { GetConsoleProcessList(ids.as_mut_ptr(), ids.len() as u32) };
    count == 1
}

#[cfg(not(windows))]
fn owns_console_window() -> bool {
    false
}

async fn run(command: Command, own_window: bool) -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    match command {
        Command::Open => open(&paths, own_window).await,
        Command::Chat => {
            let (client, _) = ensure_running(&paths).await?;
            let (_, mut events) = client.subscribe().await?;
            chat::chat(&client, &mut events).await
        }
        Command::Ask { text } => {
            let (client, _) = ensure_running(&paths).await?;
            let (_, mut events) = client.subscribe().await?;
            chat::turn(&client, &mut events, &mut None, &text.join(" ")).await
        }
        Command::Key { action } => key(action),
        Command::Cost => {
            let client = Client::connect_discovered(&paths, CLIENT_NAME).await?;
            chat::print_cost(&client.cost_summary().await?);
            Ok(())
        }
        Command::Start => start(&paths).await,
        Command::Stop => stop(&paths).await,
        Command::Ping { count } => ping(&paths, count).await,
        Command::Info => info(&paths).await,
        Command::Events => events(&paths).await,
        Command::Logs { lines, follow, path } => logs(&paths, lines, follow, path).await,
    }
}

/// Connects to the daemon, starting it first if it is not running.
/// Returns the client and whether this call had to start it.
async fn ensure_running(paths: &Paths) -> anyhow::Result<(Client, bool)> {
    if let Ok(client) = Client::connect_discovered(paths, CLIENT_NAME).await {
        return Ok((client, false));
    }

    let exe = std::env::current_exe()?.with_file_name(if cfg!(windows) { "halo-daemon.exe" } else { "halo-daemon" });
    if !exe.exists() {
        bail!("{} not found; build it with `cargo build -p halo-daemon`", exe.display());
    }
    spawn_detached(&exe)?;

    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let Ok(client) = Client::connect_discovered(paths, CLIENT_NAME).await {
            return Ok((client, true));
        }
    }
    bail!("the daemon did not come up within 10 s; see `halo logs`")
}

async fn start(paths: &Paths) -> anyhow::Result<()> {
    let (client, started) = ensure_running(paths).await?;
    let info = client.info().await?;
    if started {
        let port = read_gateway_info(paths)?.port;
        println!("Halo started (pid {}, gateway port {port}).", info.pid);
    } else {
        println!("Halo is already running (pid {}).", info.pid);
    }
    Ok(())
}

async fn open(paths: &Paths, own_window: bool) -> anyhow::Result<()> {
    println!("Halo {}", halo_core::VERSION);
    println!();
    let (client, started) = ensure_running(paths).await?;
    let info = client.info().await?;
    let config = client.config().await?;
    let sent = Instant::now();
    client.ping().await?;
    let rtt = ms(sent.elapsed());
    let model = config["gemini"]["model"].as_str().unwrap_or("?").to_string();

    if started {
        println!("  [ok] Halo started.");
    } else {
        println!("  [ok] Halo is running (up {}).", uptime(info.uptime_ms));
    }
    println!("  [ok] Gateway answers in {rtt:.2} ms.");
    let mut key = client.key_status().await?;
    if key.configured {
        println!("  [ok] AI: Gemini {model} (key {}).", key.masked.as_deref().unwrap_or("set"));
    } else {
        println!("  [!!] AI: no Gemini API key yet.");
    }
    println!();
    println!("Halo lives in the system tray (the cyan ring near the clock).");
    println!("Right-click it for logs, settings, \"Start with Windows\" and Quit.");

    if !own_window {
        println!();
        println!("From a terminal: halo chat | halo ask <message> | halo key set | halo cost | halo stop");
        return Ok(());
    }

    // Opened by double-click: set up the key if needed, then go straight to the chat.
    if !key.configured {
        println!();
        println!("Halo needs a Gemini API key. Get one (free) at {KEY_PAGE}");
        let pasted = console::read_secret("Paste it here and press Enter (or just Enter to skip): ")?;
        if pasted.is_empty() {
            return Ok(());
        }
        save_key(&pasted)?;
        key = client.key_status().await?;
        if !key.configured {
            return Ok(());
        }
    }
    println!();
    let (_, mut events) = client.subscribe().await?;
    chat::chat(&client, &mut events).await
}

fn key(action: KeyAction) -> anyhow::Result<()> {
    match action {
        KeyAction::Set => {
            println!("Get a Gemini API key at {KEY_PAGE}");
            let pasted = console::read_secret("Paste it and press Enter (it won't be shown): ")?;
            if pasted.is_empty() {
                println!("Nothing changed.");
                return Ok(());
            }
            save_key(&pasted)
        }
        KeyAction::Status => {
            match secrets::gemini_key().context("could not read Credential Manager")? {
                Some((key, KeySource::CredentialManager)) => {
                    println!("Gemini API key: {} (Windows Credential Manager)", secrets::mask(&key));
                }
                Some((key, KeySource::Environment)) => {
                    println!("Gemini API key: {} (from {})", secrets::mask(&key), secrets::GEMINI_KEY_ENV);
                }
                None => println!("No Gemini API key. Set one with `halo key set`."),
            }
            Ok(())
        }
        KeyAction::Remove => {
            if secrets::delete_gemini_key().context("could not update Credential Manager")? {
                println!("Removed the Gemini API key from Windows Credential Manager.");
            } else {
                println!("There was no stored Gemini API key.");
            }
            Ok(())
        }
    }
}

fn save_key(key: &str) -> anyhow::Result<()> {
    let key = key.trim();
    if key.len() < 20 || key.chars().any(char::is_whitespace) {
        bail!("that does not look like a Gemini API key (they are one long word, e.g. AIza…)");
    }
    secrets::set_gemini_key(key).context("could not save the key in Windows Credential Manager")?;
    println!("Saved in Windows Credential Manager ({}). Halo uses it from the next message on.", secrets::mask(key));
    if std::env::var_os(secrets::GEMINI_KEY_ENV).is_some() {
        println!("Note: {} is set in this environment and takes precedence.", secrets::GEMINI_KEY_ENV);
    }
    Ok(())
}

/// Starts the daemon fully detached: no console, its own process group, and **no inherited
/// handles**. `std::process::Command` always lets the child inherit every inheritable handle of
/// this process; when we run inside a script those include the script's output pipes, and a
/// long-lived daemon holding them makes the script wait forever. So this calls `CreateProcessW`
/// directly with `bInheritHandles = FALSE`. Environment variables (e.g. `HALO_HOME`) still pass.
#[cfg(windows)]
fn spawn_detached(exe: &Path) -> anyhow::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CREATE_NEW_PROCESS_GROUP, CreateProcessW, DETACHED_PROCESS, PROCESS_INFORMATION, STARTUPINFOW,
    };

    let application: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    // CreateProcessW may write to the command line buffer, so it must be our own mutable copy.
    let mut command_line: Vec<u16> = Vec::new();
    command_line.push(u16::from(b'"'));
    command_line.extend(exe.as_os_str().encode_wide());
    command_line.extend([u16::from(b'"'), 0]);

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
            return Err(std::io::Error::last_os_error()).with_context(|| format!("could not start {}", exe.display()));
        }
        CloseHandle(process.hProcess);
        CloseHandle(process.hThread);
    }
    Ok(())
}

#[cfg(not(windows))]
fn spawn_detached(exe: &Path) -> anyhow::Result<()> {
    std::process::Command::new(exe).spawn().with_context(|| format!("could not start {}", exe.display()))?;
    Ok(())
}

async fn stop(paths: &Paths) -> anyhow::Result<()> {
    let client = match Client::connect_discovered(paths, CLIENT_NAME).await {
        Ok(client) => client,
        Err(ClientError::NotRunning) => {
            println!("Halo is not running.");
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    let pid = client.info().await?.pid;
    client.shutdown().await?;

    // The process exiting is what counts. The gateway file normally goes away with it, but a
    // daemon that crashed or was killed leaves it behind.
    let asked = Instant::now();
    while asked.elapsed() < Duration::from_secs(5) {
        if !process_alive(pid) {
            if read_gateway_info(paths).is_ok_and(|info| info.pid == pid) {
                let _ = std::fs::remove_file(paths.gateway_file());
            }
            println!("Halo stopped.");
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    bail!("the daemon (pid {pid}) was asked to stop but is still running after 5 s")
}

/// Whether a process with this id is still running.
#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    const STILL_ACTIVE: u32 = 259;

    // SAFETY: plain Win32 calls; the handle is checked for null and closed before returning.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            // Gone (invalid parameter), unless it exists but we may not look at it.
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE
    }
}

#[cfg(not(windows))]
fn process_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

async fn ping(paths: &Paths, count: u32) -> anyhow::Result<()> {
    let connect_started = Instant::now();
    let client = Client::connect_discovered(paths, CLIENT_NAME).await?;
    println!("connected + authenticated in {:.2} ms", ms(connect_started.elapsed()));

    let mut times = Vec::with_capacity(count as usize);
    for i in 1..=count.max(1) {
        let sent = Instant::now();
        let pong = client.ping().await?;
        let rtt = ms(sent.elapsed());
        times.push(rtt);
        println!("pong {i}: {rtt:.2} ms (daemon up {})", uptime(pong.uptime_ms));
    }
    let min = times.iter().copied().fold(f64::INFINITY, f64::min);
    let max = times.iter().copied().fold(0.0, f64::max);
    let avg = times.iter().sum::<f64>() / times.len() as f64;
    println!("round trip: min {min:.2} ms · avg {avg:.2} ms · max {max:.2} ms");
    Ok(())
}

async fn info(paths: &Paths) -> anyhow::Result<()> {
    let client = Client::connect_discovered(paths, CLIENT_NAME).await?;
    let info = client.info().await?;
    let config = client.config().await?;
    let gateway = read_gateway_info(paths)?;
    println!("Halo {} (protocol {})", info.version, info.protocol);
    println!("  pid        {}", info.pid);
    println!("  uptime     {}", uptime(info.uptime_ms));
    println!("  gateway    127.0.0.1:{}", gateway.port);
    println!("  clients    {}", info.clients);
    println!("  model      {}", config["gemini"]["model"].as_str().unwrap_or("?"));
    println!("  config     {}", info.config_file.display());
    println!("  logs       {}", info.log_dir.display());
    println!("  data       {}", info.data_dir.display());
    Ok(())
}

async fn events(paths: &Paths) -> anyhow::Result<()> {
    let client = Client::connect_discovered(paths, CLIENT_NAME).await?;
    let (subscribed, mut events) = client.subscribe().await?;
    eprintln!("listening for events after #{} (Ctrl+C to stop)", subscribed.last_seq);
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Some(envelope) => println!("#{} {}", envelope.seq, serde_json::to_string(&envelope.event)?),
                None => {
                    eprintln!("the daemon closed the connection");
                    return Ok(());
                }
            },
            _ = tokio::signal::ctrl_c() => return Ok(()),
        }
    }
}

async fn logs(paths: &Paths, lines: usize, follow: bool, only_path: bool) -> anyhow::Result<()> {
    let dir = paths.log_dir();
    if only_path {
        println!("{}", dir.display());
        return Ok(());
    }
    let Some(file) = newest_log(&dir)? else {
        println!("no logs yet in {}", dir.display());
        return Ok(());
    };

    let text = std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
    let all: Vec<&str> = text.lines().collect();
    for line in &all[all.len().saturating_sub(lines)..] {
        println!("{line}");
    }
    if !follow {
        return Ok(());
    }

    let mut handle = std::fs::File::open(&file)?;
    let mut position = handle.seek(SeekFrom::End(0))?;
    let mut stdout = std::io::stdout();
    loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(300)) => {}
            _ = tokio::signal::ctrl_c() => return Ok(()),
        }
        let len = handle.metadata()?.len();
        if len < position {
            position = 0;
        }
        if len > position {
            handle.seek(SeekFrom::Start(position))?;
            let mut chunk = Vec::new();
            handle.read_to_end(&mut chunk)?;
            position += chunk.len() as u64;
            stdout.write_all(&chunk)?;
            stdout.flush()?;
        }
    }
}

fn newest_log(dir: &Path) -> anyhow::Result<Option<PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let newest = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(LOG_FILE_PREFIX))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, path)| path);
    Ok(newest)
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn uptime(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {}s", s / 60, s % 60),
        _ => format!("{}h {}m", s / 3600, (s % 3600) / 60),
    }
}

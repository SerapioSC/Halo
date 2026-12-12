use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use aureola_client::{Client, ClientError, read_gateway_info};
use aureola_core::Paths;
use aureola_core::secrets::{self, KeySource};
use clap::{Parser, Subcommand};

mod chat;
mod console;

const CLIENT_NAME: &str = "aureola-cli";
const LOG_FILE_PREFIX: &str = "aureola";
const KEY_PAGE: &str = "https://aistudio.google.com/apikey";

/// Talk to Aureola from a terminal. With no command, shows whether Aureola is running.
#[derive(Parser)]
#[command(name = "aureola-cli", version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Chat with Aureola in this terminal.
    Chat,
    /// Ask Aureola one thing and print the answer.
    Ask {
        /// The message, e.g. `aureola ask list the 10 biggest files in Downloads`.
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
    /// Search old conversations for text that was said in them (no model involved).
    Search {
        /// The words to look for, e.g. `aureola-cli search café da manhã`.
        #[arg(required = true, trailing_var_arg = true)]
        query: Vec<String>,
    },
    /// Start Aureola without a window (its brain only), if it is not running.
    Start,
    /// Quit Aureola (closes its window too).
    Stop,
    /// Check that Aureola answers, and how fast.
    Ping {
        /// Number of pings.
        #[arg(short = 'n', long, default_value_t = 5)]
        count: u32,
    },
    /// Show Aureola's status and where its files are.
    Info,
    /// Print Aureola's events as they happen (Ctrl+C to stop).
    Events,
    /// Show Aureola's log.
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
    match run(cli.command).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(command: Option<Command>) -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    let Some(command) = command else { return status(&paths).await };
    match command {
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
        Command::Search { query } => {
            let client = Client::connect_discovered(&paths, CLIENT_NAME).await?;
            chat::print_search_hits(&client.search_conversations(&query.join(" "), None).await?);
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

/// Connects to Aureola, starting it without a window first if it is not running.
/// Returns the client and whether this call had to start it.
async fn ensure_running(paths: &Paths) -> anyhow::Result<(Client, bool)> {
    Ok(aureola_client::connect_or_start(paths, CLIENT_NAME).await?)
}

async fn start(paths: &Paths) -> anyhow::Result<()> {
    let (client, started) = ensure_running(paths).await?;
    let info = client.info().await?;
    if started {
        let port = read_gateway_info(paths)?.port;
        println!("Aureola started without a window (pid {}, gateway port {port}).", info.pid);
    } else {
        println!("Aureola is already running (pid {}).", info.pid);
    }
    Ok(())
}

/// No command: whether Aureola runs, how fast it answers, and the model and key it uses.
async fn status(paths: &Paths) -> anyhow::Result<()> {
    println!("Aureola {}", aureola_core::VERSION);
    let client = match Client::connect_discovered(paths, CLIENT_NAME).await {
        Ok(client) => client,
        Err(ClientError::NotRunning) => {
            println!("  Aureola is not running. Open it, or run `aureola-cli start` for the brain without a window.");
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    let info = client.info().await?;
    let config = client.config().await?;
    let sent = Instant::now();
    client.ping().await?;
    let rtt = ms(sent.elapsed());
    println!("  running for {} (pid {}), answers in {rtt:.2} ms", uptime(info.uptime_ms), info.pid);
    let key = client.key_status().await?;
    let model = config["gemini"]["model"].as_str().unwrap_or("?");
    match key.masked.as_deref().filter(|_| key.configured) {
        Some(masked) => println!("  Gemini {model} (key {masked})"),
        None => println!("  no Gemini API key yet: `aureola-cli key set`"),
    }
    println!();
    println!("aureola-cli chat | ask <message> | key set | cost | logs | stop");
    Ok(())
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
                None => println!("No Gemini API key. Set one with `aureola-cli key set` or in Aureola's window."),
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
    if !secrets::plausible_gemini_key(key) {
        bail!("that does not look like a Gemini API key (they are one long word, e.g. AIza… or AQ.…)");
    }
    secrets::set_gemini_key(key).context("could not save the key in Windows Credential Manager")?;
    println!("Saved in Windows Credential Manager ({}). Aureola uses it from the next message on.", secrets::mask(key));
    if std::env::var_os(secrets::GEMINI_KEY_ENV).is_some() {
        println!("Note: {} is set in this environment and takes precedence.", secrets::GEMINI_KEY_ENV);
    }
    Ok(())
}

async fn stop(paths: &Paths) -> anyhow::Result<()> {
    let client = match Client::connect_discovered(paths, CLIENT_NAME).await {
        Ok(client) => client,
        Err(ClientError::NotRunning) => {
            println!("Aureola is not running.");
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
            println!("Aureola stopped.");
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    bail!("Aureola (pid {pid}) was asked to stop but is still running after 5 s")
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
    println!("Aureola {} (protocol {})", info.version, info.protocol);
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

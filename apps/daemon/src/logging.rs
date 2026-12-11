//! Daily rotating log files in `%LOCALAPPDATA%\Aureola\logs\`, plus the console in dev builds.
//! `AUREOLA_LOG` (e.g. `AUREOLA_LOG=debug`) overrides the level from the config.

use std::path::Path;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

pub const LOG_FILE_PREFIX: &str = "aureola";
const KEEP_DAYS: usize = 14;
const QUIET_DEPENDENCIES: &str = "hyper=warn,hyper_util=warn,tungstenite=warn,tokio_tungstenite=warn,eframe=warn,\
                                  egui_glow=warn,winit=warn";

/// Keep the returned guard alive for the whole process: dropping it flushes and stops the writer.
pub fn init(log_dir: &Path, level: &str, console: bool) -> anyhow::Result<WorkerGuard> {
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(LOG_FILE_PREFIX)
        .filename_suffix("log")
        .max_log_files(KEEP_DAYS)
        .build(log_dir)?;
    let (file_writer, guard) = tracing_appender::non_blocking(appender);

    let filter = EnvFilter::try_from_env("AUREOLA_LOG")
        .unwrap_or_else(|_| EnvFilter::new(format!("{level},{QUIET_DEPENDENCIES}")));
    let file_layer = tracing_subscriber::fmt::layer().with_writer(file_writer).with_ansi(false);
    let console_layer = console.then(|| tracing_subscriber::fmt::layer().with_writer(std::io::stderr));

    tracing_subscriber::registry().with(filter).with(file_layer).with(console_layer).try_init()?;

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!(target: "panic", "{info}");
        default_hook(info);
    }));
    Ok(guard)
}

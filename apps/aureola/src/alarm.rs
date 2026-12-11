//! Windows opens Aureola for a reminder: one scheduled task per reminder, `\Aureola\Lembrete-<id>`, that
//! starts the installed `Aureola.exe` at the reminder's next time. Opening Aureola while it runs only
//! brings its window back, so a running Aureola just fires the reminder itself.
//!
//! The tasks are made with `schtasks.exe` and an XML definition (local time, no time limit, runs
//! as soon as possible after a missed start, on battery too). All of it runs on one thread of its
//! own, one order after another, so the brain never waits on it.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::sync::mpsc::{Sender, channel};

use aureola_agent::reminders::Waker;

/// The tasks' folder and name start.
const PREFIX: &str = r"\Aureola\Lembrete-";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

enum Order {
    Set(String, String),
    Clear(String),
    KeepOnly(Vec<String>),
}

pub struct TaskWaker {
    orders: Mutex<Sender<Order>>,
}

impl TaskWaker {
    /// The waker for the installed Aureola; `None` when it has no install folder.
    pub fn start() -> Option<Self> {
        let exe = crate::shell::install_dir()?.join("Aureola.exe");
        let (orders, inbox) = channel::<Order>();
        std::thread::Builder::new()
            .name("aureola-alarm".into())
            .spawn(move || {
                for order in inbox {
                    let done = match &order {
                        Order::Set(id, local) => set(&exe, id, local),
                        Order::Clear(id) => clear(id),
                        Order::KeepOnly(ids) => keep_only(ids),
                    };
                    if let Err(e) = done {
                        tracing::warn!("reminder wake-up: {e}");
                    }
                }
            })
            .ok()?;
        Some(Self { orders: Mutex::new(orders) })
    }

    fn send(&self, order: Order) {
        let _ = self.orders.lock().expect("alarm lock").send(order);
    }
}

impl Waker for TaskWaker {
    fn set(&self, id: &str, local: &str) {
        self.send(Order::Set(id.to_string(), local.to_string()));
    }

    fn clear(&self, id: &str) {
        self.send(Order::Clear(id.to_string()));
    }

    fn keep_only(&self, ids: &[String]) {
        self.send(Order::KeepOnly(ids.to_vec()));
    }
}

fn schtasks(args: &[&str]) -> Result<String, String> {
    let out = Command::new("schtasks.exe")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("could not run schtasks: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        Ok(text)
    } else {
        Err(format!("schtasks {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// The task definition: start `exe` at `local` ("YYYY-MM-DDTHH:MM:SS", local time).
pub fn task_xml(exe: &std::path::Path, local: &str) -> String {
    let exe = exe.display().to_string().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Abre a Auréola para um lembrete. A Auréola apaga esta tarefa quando o lembrete acaba.</Description>
  </RegistrationInfo>
  <Triggers>
    <TimeTrigger>
      <StartBoundary>{local}</StartBoundary>
      <Enabled>true</Enabled>
    </TimeTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Enabled>true</Enabled>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
    </Exec>
  </Actions>
</Task>
"#
    )
}

fn set(exe: &std::path::Path, id: &str, local: &str) -> Result<(), String> {
    let file: PathBuf = std::env::temp_dir().join(format!("aureola-{id}.xml"));
    // schtasks reads the XML as UTF-16 (little endian, with its mark).
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(task_xml(exe, local).encode_utf16().flat_map(u16::to_le_bytes));
    std::fs::write(&file, bytes).map_err(|e| format!("could not write {}: {e}", file.display()))?;
    let name = format!("{PREFIX}{id}");
    let made = schtasks(&["/Create", "/TN", &name, "/XML", &file.display().to_string(), "/F"]);
    let _ = std::fs::remove_file(&file);
    made.map(|_| tracing::info!(task = %name, at = %local, "reminder wake-up set"))
}

fn clear(id: &str) -> Result<(), String> {
    let name = format!("{PREFIX}{id}");
    match schtasks(&["/Delete", "/TN", &name, "/F"]) {
        Ok(_) => Ok(()),
        // Already gone is fine.
        Err(e) if !exists(&name) => {
            tracing::debug!("{e}");
            Ok(())
        }
        Err(e) => Err(e),
    }
}

fn exists(name: &str) -> bool {
    schtasks(&["/Query", "/TN", name]).is_ok()
}

/// Aureola's reminder tasks that no reminder needs any more are removed.
fn keep_only(ids: &[String]) -> Result<(), String> {
    let list = schtasks(&["/Query", "/FO", "CSV", "/NH"]).unwrap_or_default();
    for line in list.lines() {
        let Some(name) = line.split(',').next().map(|n| n.trim_matches('"')) else { continue };
        let Some(id) = name.strip_prefix(PREFIX) else { continue };
        if !ids.iter().any(|keep| keep == id) {
            clear(id)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_task_starts_aureola_at_the_local_time_without_a_time_limit() {
        let xml = task_xml(std::path::Path::new(r"C:\Users\A&B\Aureola.exe"), "2026-12-11T18:00:00");
        assert!(xml.contains("<StartBoundary>2026-12-11T18:00:00</StartBoundary>"));
        assert!(xml.contains(r"<Command>C:\Users\A&amp;B\Aureola.exe</Command>"));
        assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(xml.contains("<StartWhenAvailable>true</StartWhenAvailable>"));
    }

    /// Makes, finds and removes a real task far ahead (run by hand: it touches Task Scheduler).
    #[test]
    #[ignore = "creates a real scheduled task for a moment: run by hand"]
    fn a_real_task() {
        let exe = std::env::current_exe().unwrap();
        set(&exe, "teste", "2030-01-01T09:00:00").unwrap();
        assert!(exists(&format!("{PREFIX}teste")));
        clear("teste").unwrap();
        assert!(!exists(&format!("{PREFIX}teste")));
    }
}

//! How the PC is doing, said on the PC (no model): "o PC está lento?" gets CPU, memory, the heaviest
//! programs, the disks, the uptime and the temporary files, with what to say to fix each; "limpa os
//! temporários" moves old temporary files to the Recycle Bin. And alerts, once a day each: a disk
//! over [`DISK_FULL`]% and memory over [`MEMORY_FULL`]% for [`MEMORY_SECS`] seconds.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aureola_tools::{BoxFuture, Tier, Tool, ToolCx, ToolError, ToolResult, parse_args};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::instant::normalize;

pub const DISK_FULL: u64 = 90;
pub const MEMORY_FULL: u64 = 90;
pub const MEMORY_SECS: i64 = 5 * 60;
/// The alerts look this often (seconds).
pub const CHECK_EVERY: i64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Report,
    CleanTemp,
}

/// "o PC está lento?", "como está o computador?", "limpa os temporários".
pub fn parse(text: &str) -> Option<Order> {
    let said = normalize(text);
    let cleans = [
        "limpa os temporarios",
        "limpa os arquivos temporarios",
        "limpar os temporarios",
        "limpa temporarios",
        "apaga os temporarios",
        "apaga os arquivos temporarios",
    ];
    if cleans.iter().any(|c| said.starts_with(c)) {
        return Some(Order::CleanTemp);
    }
    let pc = ["pc", "computador", "notebook", "maquina"].iter().any(|w| said.split_whitespace().any(|x| x == *w));
    let how = ["lento", "travando", "pesado", "lerdo", "como esta", "como ta", "saude", "esquentando"];
    (pc && how.iter().any(|h| said.contains(h)) && said.split_whitespace().count() <= 10).then_some(Order::Report)
}

fn gb(mb: u64) -> String {
    if mb >= 1024 { format!("{:.1} GB", mb as f64 / 1024.0).replace('.', ",") } else { format!("{mb} MB") }
}

/// The report, in words.
pub fn report(h: &Value) -> String {
    let cpu = h["cpu_percent"].as_u64().unwrap_or(0);
    let memory = h["memory_percent"].as_u64().unwrap_or(0);
    let total = h["memory_total_gb"].as_f64().unwrap_or(0.0);
    let mut text = format!("Processador em {cpu}% e memória em {memory}% (de {total:.0} GB).");
    let mut tips = Vec::new();
    if let Some(heavy) = h["heavy"].as_array().filter(|a| !a.is_empty()) {
        text.push_str("\n\nO que mais pesa na memória:");
        for p in heavy {
            let name = p["name"].as_str().unwrap_or("?").trim_end_matches(".exe");
            text.push_str(&format!("\n- {name}: {}", gb(p["memory_mb"].as_u64().unwrap_or(0))));
        }
        if memory >= 80
            && let Some(top) = heavy.first()
        {
            let name = top["name"].as_str().unwrap_or("?").trim_end_matches(".exe");
            if !["explorer", "System", "Memory Compression", "Aureola", "MsMpEng", "dwm", "svchost"].contains(&name) {
                tips.push(format!("A memória está alta: se puder, feche o {name} (diga \"fecha o {name}\")."));
            }
        }
    }
    if let Some(disks) = h["disks"].as_array().filter(|d| !d.is_empty()) {
        text.push_str("\n\nDiscos:");
        for d in disks {
            let used = d["used_percent"].as_u64().unwrap_or(0);
            let drive = d["drive"].as_str().unwrap_or("?");
            text.push_str(&format!(
                "\n- {drive} {} GB livres de {} GB ({used}% ocupado)",
                d["free_gb"].as_u64().unwrap_or(0),
                d["total_gb"].as_u64().unwrap_or(0)
            ));
            if used >= DISK_FULL {
                tips.push(format!("O disco {drive} está quase cheio: vale apagar ou mover arquivos grandes."));
            }
        }
    }
    let hours = h["uptime_hours"].as_u64().unwrap_or(0);
    text.push_str(&match hours {
        h if h >= 48 => format!("\n\nO PC está ligado há {} dias.", h / 24),
        h => format!("\n\nO PC está ligado há {h} horas."),
    });
    if hours >= 7 * 24 {
        tips.push("Faz mais de uma semana sem reiniciar: reiniciar costuma deixar o PC mais leve.".into());
    }
    let temp = h["temp_mb"].as_u64().unwrap_or(0);
    if temp >= 500 {
        tips.push(format!(
            "Os arquivos temporários ocupam {}: diga \"limpa os temporários\" e eu mando os antigos para a lixeira.",
            gb(temp)
        ));
    }
    if cpu >= 85 {
        tips.push("O processador está muito ocupado agora: algo pesado está rodando.".into());
    }
    if tips.is_empty() {
        text.push_str("\n\nTudo parece normal.");
    } else {
        text.push_str("\n\nSugestões:");
        for tip in tips {
            text.push_str(&format!("\n- {tip}"));
        }
    }
    text
}

/// What "limpa os temporários" did, in words.
pub fn cleaned(out: &Value) -> String {
    let moved = out["moved"].as_u64().unwrap_or(0);
    let kept = out["kept_in_use"].as_u64().unwrap_or(0);
    if moved == 0 {
        return "Não havia arquivos temporários antigos para limpar.".into();
    }
    let mut text = format!(
        "Pronto: mandei {moved} itens temporários para a lixeira ({}).",
        gb(out["freed_mb"].as_u64().unwrap_or(0))
    );
    if kept > 0 {
        text.push_str(&format!(" {kept} estavam em uso e ficaram."));
    }
    text.push_str(" O espaço volta quando você esvaziar a lixeira.");
    text
}

/// The alerts' memory: the day each was last given, and since when memory is high.
#[derive(Debug, Default, Serialize, Deserialize)]
struct AlertState {
    #[serde(default)]
    told: HashMap<String, i64>,
    #[serde(default)]
    memory_high_since: Option<i64>,
    #[serde(default)]
    checked: i64,
}

pub struct Alerts {
    path: PathBuf,
    state: Mutex<AlertState>,
}

impl Alerts {
    pub fn open(path: PathBuf) -> Self {
        let state = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Self { path, state: Mutex::new(state) }
    }

    /// Whether it is time to look ([`CHECK_EVERY`]).
    pub fn due(&self, now: i64) -> bool {
        let mut state = self.state.lock().expect("alerts lock");
        if now - state.checked < CHECK_EVERY {
            return false;
        }
        state.checked = now;
        true
    }

    /// What to tell, from a quick look (`quick_health`): each alert at most once a local day.
    pub fn check(&self, now: i64, offset: i64, quick: &Value) -> Vec<String> {
        let day = (now + offset).div_euclid(86_400);
        let mut state = self.state.lock().expect("alerts lock");
        let mut alerts = Vec::new();
        let mut tell = |state: &mut AlertState, key: String, text: String| {
            if state.told.get(&key) != Some(&day) {
                state.told.insert(key, day);
                alerts.push(text);
            }
        };
        for d in quick["disks"].as_array().into_iter().flatten() {
            let used = d["used_percent"].as_u64().unwrap_or(0);
            if used >= DISK_FULL {
                let drive = d["drive"].as_str().unwrap_or("?").to_string();
                let text = format!(
                    "💾 O disco {drive} está {used}% cheio ({} GB livres). Diga \"o PC está lento?\" para ver o que dá para liberar.",
                    d["free_gb"].as_u64().unwrap_or(0)
                );
                tell(&mut state, format!("disk {drive}"), text);
            }
        }
        let memory = quick["memory_percent"].as_u64().unwrap_or(0);
        if memory >= MEMORY_FULL {
            let since = *state.memory_high_since.get_or_insert(now);
            if now - since >= MEMORY_SECS {
                let text = format!(
                    "🧠 A memória está em {memory}% há mais de 5 minutos. Diga \"o PC está lento?\" para ver o que está pesando."
                );
                tell(&mut state, "memory".into(), text);
            }
        } else {
            state.memory_high_since = None;
        }
        if !alerts.is_empty()
            && let Ok(text) = serde_json::to_string_pretty(&*state)
        {
            let _ = aureola_core::fs::atomic_write(&self.path, text.as_bytes());
        }
        alerts
    }
}

/// The model's way to the same: report, clean_temp.
pub struct HealthTool;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolArgs {
    action: String,
}

impl Tool for HealthTool {
    fn name(&self) -> &'static str {
        "pc_health"
    }

    fn description(&self) -> &'static str {
        "How the PC is doing (report: CPU and memory in use, the programs using most memory, free space per disk, \
         uptime, temporary files' size), or clean_temp: moves temporary files older than a day to the Recycle Bin. \
         For \"o PC está lento\" and the like."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"action": {"type": "string", "enum": ["report", "clean_temp"]}},
            "required": ["action"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        if args["action"].as_str() == Some("clean_temp") { Tier::Write } else { Tier::Read }
    }

    fn describe(&self, args: &Value) -> String {
        if args["action"].as_str() == Some("clean_temp") {
            "clean the temporary files".into()
        } else {
            "see how the PC is doing".into()
        }
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: ToolArgs = parse_args(args)?;
            let action = args.action;
            tokio::task::spawn_blocking(move || match action.as_str() {
                "report" => Ok(aureola_tools::system::health()),
                "clean_temp" => Ok(aureola_tools::system::clean_temp()),
                other => Err(ToolError(format!("unknown action {other:?}"))),
            })
            .await
            .map_err(|e| ToolError(e.to_string()))?
        })
    }
}

/// Shared, for the agent's tick.
pub type SharedAlerts = Arc<Alerts>;

#[cfg(test)]
mod tests {
    use super::*;

    /// This PC's report (reads only; run by hand).
    #[test]
    #[ignore = "reads the real PC: run by hand"]
    fn a_real_report() {
        println!("{}", report(&aureola_tools::system::health()));
    }

    #[test]
    fn sentences() {
        assert_eq!(parse("Aureola, o PC está lento?"), Some(Order::Report));
        assert_eq!(parse("como está o computador"), Some(Order::Report));
        assert_eq!(parse("limpa os arquivos temporários"), Some(Order::CleanTemp));
        assert_eq!(parse("abre o pc"), None);
    }

    #[test]
    fn the_report_reads_well_and_suggests() {
        let h = json!({
            "cpu_percent": 12, "memory_percent": 86, "memory_total_gb": 15.9,
            "heavy": [{"name": "chrome.exe", "memory_mb": 3100}, {"name": "Discord.exe", "memory_mb": 600}],
            "disks": [{"drive": "C:", "free_gb": 20, "total_gb": 476, "used_percent": 96}],
            "uptime_hours": 200, "temp_mb": 4200
        });
        let text = report(&h);
        assert!(text.starts_with("Processador em 12% e memória em 86% (de 16 GB)."), "{text}");
        assert!(text.contains("- chrome: 3,0 GB"));
        assert!(text.contains("feche o chrome"));
        assert!(text.contains("- C: 20 GB livres de 476 GB (96% ocupado)"));
        assert!(text.contains("ligado há 8 dias"));
        assert!(text.contains("limpa os temporários"));
        let calm = report(&json!({"cpu_percent": 5, "memory_percent": 40, "memory_total_gb": 16.0, "uptime_hours": 3}));
        assert!(calm.ends_with("Tudo parece normal."));
        assert!(cleaned(&json!({"moved": 0})).starts_with("Não havia"));
    }

    #[test]
    fn alerts_once_a_day() {
        let dir = tempfile::tempdir().unwrap();
        let alerts = Alerts::open(dir.path().join("health.json"));
        let full = json!({"memory_percent": 95, "disks": [{"drive": "C:", "free_gb": 9, "used_percent": 98}]});
        let first = alerts.check(1000, 0, &full);
        assert_eq!(first.len(), 1, "the disk at once; memory only after 5 minutes");
        assert!(first[0].contains("C: está 98% cheio"));
        let later = alerts.check(1000 + MEMORY_SECS, 0, &full);
        assert_eq!(later.len(), 1);
        assert!(later[0].contains("memória está em 95%"));
        assert!(alerts.check(1000 + 2 * MEMORY_SECS, 0, &full).is_empty(), "once a day");
        assert_eq!(alerts.check(1000 + 86_400, 0, &full).len(), 2, "both again the next day");
        assert!(alerts.due(10_000) && !alerts.due(10_030) && alerts.due(10_060));
    }
}

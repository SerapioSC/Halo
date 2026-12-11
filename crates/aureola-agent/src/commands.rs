//! Learned commands: a sentence the model did the same way twice is written down in `Comandos.md`
//! (in the vault, so the user reads and edits it in Obsidian) and done straight away from then on,
//! without the model.
//!
//! The note has one block per command:
//!
//! ```text
//! ## abre o lol
//! - launch {"app":"League of Legends"}
//! > Abri o League of Legends.
//! ```
//!
//! Only steps that do not depend on what was seen are kept (opening an app or a site, the volume,
//! the music, keys, typing, windows); a run with anything else is never learned.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use aureola_tools::Tier;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::instant::normalize;

/// The label a replayed run shows instead of a model name.
pub const MODEL: &str = "comando gravado";
/// Times the same sentence must be done the same way before it is learned.
const TIMES: u32 = 2;
/// The stored answer is cut to this many characters.
const ANSWER_CAP: usize = 240;

const NOTE_HEAD: &str = "---\ntags: [aureola/comandos]\ndescricao: \"Comandos que a Auréola aprendeu e faz na hora, sem pensar. \
Pode editar ou apagar um bloco.\"\n---\n# Comandos\n\nQuando você pede a mesma coisa duas vezes e a Auréola faz do mesmo jeito, \
ela vem para cá. Daí em diante ela faz na hora, sem gastar cota. Cada bloco: a frase (`## …`), os passos (`- ferramenta \
{argumentos}`) e a resposta (`> …`). Apague um bloco para ela esquecer.\n";

/// One step of a command: a tool and its arguments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub tool: String,
    pub args: Value,
}

/// A learned command.
#[derive(Debug, Clone, PartialEq)]
pub struct Learned {
    /// The sentence, normalized.
    pub said: String,
    pub steps: Vec<Step>,
    pub answer: String,
}

/// A sentence seen once (or more) with these steps, not learned yet.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Seen {
    steps: Vec<Step>,
    answer: String,
    times: u32,
}

pub struct Commands {
    note: PathBuf,
    seen: PathBuf,
    write: Mutex<()>,
}

/// "grava esse comando": record the last exchange at once.
pub fn asks_to_save(text: &str) -> bool {
    matches!(
        normalize(text).as_str(),
        "grava esse comando"
            | "grava este comando"
            | "grava o comando"
            | "grava isso"
            | "grava esse"
            | "salva esse comando"
            | "salva este comando"
            | "salva isso como comando"
            | "aprende esse comando"
            | "aprende isso"
    )
}

/// Whether one step may be kept (reading steps are dropped before this).
pub fn recordable(tool: &str, args: &Value, tier: Tier) -> bool {
    tier == Tier::Write
        && match tool {
            "power" => matches!(args["action"].as_str(), Some("lock" | "screen_off")),
            "launch" | "browser_open" | "volume" | "media" | "press_keys" | "type_text" | "window" | "clipboard" => {
                true
            }
            _ => false,
        }
}

/// The steps worth keeping from a run's calls `(tool, args, tier, succeeded)`, in order: `None`
/// when one failed, cannot be kept, or nothing was done (only looked).
pub fn steps_of(calls: impl IntoIterator<Item = (String, Value, Tier, bool)>) -> Option<Vec<Step>> {
    let mut steps = Vec::new();
    for (tool, args, tier, ok) in calls {
        if !ok || matches!(tool.as_str(), "ask_user" | "research") {
            return None;
        }
        if tier == Tier::Read {
            continue;
        }
        if !recordable(&tool, &args, tier) {
            return None;
        }
        steps.push(Step { tool, args });
    }
    (!steps.is_empty()).then_some(steps)
}

impl Commands {
    /// `note` is `Comandos.md`; `seen` keeps the sentences not learned yet.
    pub fn new(note: PathBuf, seen: PathBuf) -> Self {
        Self { note, seen, write: Mutex::new(()) }
    }

    pub fn note(&self) -> &std::path::Path {
        &self.note
    }

    /// The learned command for this sentence (the note is read each time: edits count at once).
    pub fn find(&self, text: &str) -> Option<Learned> {
        let said = normalize(text);
        if said.is_empty() {
            return None;
        }
        parse_note(&fs::read_to_string(&self.note).unwrap_or_default()).into_iter().find(|c| c.said == said)
    }

    /// A run of this sentence did these steps. On the second time the same way it is learned:
    /// `true` then.
    pub fn saw(&self, text: &str, steps: Vec<Step>, answer: &str) -> std::io::Result<bool> {
        let said = normalize(text);
        if said.is_empty() || self.find(&said).is_some_and(|c| c.steps == steps) {
            return Ok(false);
        }
        let _guard = self.write.lock().expect("commands lock");
        let mut seen: BTreeMap<String, Seen> =
            fs::read_to_string(&self.seen).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let times = match seen.get(&said) {
            Some(before) if before.steps == steps => before.times + 1,
            _ => 1,
        };
        let learned = times >= TIMES;
        if learned {
            seen.remove(&said);
            self.write_block(&Learned { said, steps, answer: one_line(answer) })?;
        } else {
            seen.insert(said, Seen { steps, answer: one_line(answer), times });
        }
        if let Some(dir) = self.seen.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(&self.seen, serde_json::to_string_pretty(&seen).unwrap_or_default())?;
        Ok(learned)
    }

    /// Learns at once ("grava esse comando").
    pub fn learn(&self, text: &str, steps: Vec<Step>, answer: &str) -> std::io::Result<()> {
        let _guard = self.write.lock().expect("commands lock");
        self.write_block(&Learned { said: normalize(text), steps, answer: one_line(answer) })
    }

    /// Adds the block, or replaces the one with the same sentence; the rest of the note is kept.
    fn write_block(&self, command: &Learned) -> std::io::Result<()> {
        let text = fs::read_to_string(&self.note).unwrap_or_default();
        let text = if text.trim().is_empty() { NOTE_HEAD.to_string() } else { text.replace("\r\n", "\n") };
        let block = render(command);
        let mut out = String::new();
        let mut replaced = false;
        let mut skipping = false;
        for line in text.split_inclusive('\n') {
            if let Some(heading) = line.strip_prefix("## ") {
                skipping = normalize(heading) == command.said;
                if skipping && !replaced {
                    out.push_str(&block);
                    replaced = true;
                }
                if skipping {
                    continue;
                }
            } else if line.starts_with("# ") {
                skipping = false;
            }
            if !skipping {
                out.push_str(line);
            }
        }
        if !replaced {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push('\n');
            out.push_str(&block);
        }
        if let Some(dir) = self.note.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(&self.note, out)
    }
}

fn render(command: &Learned) -> String {
    let mut text = format!("## {}\n", command.said);
    for step in &command.steps {
        text.push_str(&format!("- {} {}\n", step.tool, step.args));
    }
    if !command.answer.is_empty() {
        text.push_str(&format!("> {}\n", command.answer));
    }
    text.push('\n');
    text
}

/// The commands in the note. A block with a step that does not read is left out.
pub fn parse_note(text: &str) -> Vec<Learned> {
    let mut commands = Vec::new();
    let mut current: Option<(Learned, bool)> = None;
    let mut finish = |current: Option<(Learned, bool)>| {
        if let Some((command, ok)) = current
            && ok
            && !command.steps.is_empty()
        {
            commands.push(command);
        }
    };
    for line in text.lines() {
        let line = line.trim_end();
        if let Some(heading) = line.strip_prefix("## ") {
            finish(current.take());
            let said = normalize(heading);
            if !said.is_empty() {
                current = Some((Learned { said, steps: Vec::new(), answer: String::new() }, true));
            }
        } else if line.starts_with("# ") {
            finish(current.take());
        } else if let Some((command, ok)) = current.as_mut() {
            if let Some(step) = line.strip_prefix("- ") {
                let (tool, args) = step.trim().split_once(' ').unwrap_or((step.trim(), "{}"));
                match serde_json::from_str::<Value>(args.trim()) {
                    Ok(args) if args.is_object() && !tool.is_empty() => {
                        command.steps.push(Step { tool: tool.to_string(), args });
                    }
                    _ => *ok = false,
                }
            } else if let Some(answer) = line.strip_prefix('>') {
                command.answer = answer.trim().to_string();
            }
        }
    }
    finish(current);
    commands
}

/// One line, cut to [`ANSWER_CAP`] characters.
fn one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= ANSWER_CAP {
        return line;
    }
    let cut: String = line.chars().take(ANSWER_CAP).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn open_lol() -> Vec<Step> {
        vec![Step { tool: "launch".into(), args: json!({"app": "League of Legends"}) }]
    }

    fn commands(dir: &tempfile::TempDir) -> Commands {
        Commands::new(dir.path().join("vault/Comandos.md"), dir.path().join("data/commands-seen.json"))
    }

    #[test]
    fn the_second_time_the_same_way_it_is_learned() {
        let dir = tempfile::tempdir().unwrap();
        let c = commands(&dir);
        assert!(!c.saw("abre o lol", open_lol(), "Abri o LoL.").unwrap());
        assert!(c.find("abre o lol").is_none(), "once is not enough");
        assert!(c.saw("Aureola, abre o LoL!", open_lol(), "Abri o League\nof Legends.").unwrap());
        let learned = c.find("Abre o LoL por favor").unwrap();
        assert_eq!(learned.steps, open_lol());
        assert_eq!(learned.answer, "Abri o League of Legends.");
        let note = fs::read_to_string(c.note()).unwrap();
        assert!(note.starts_with("---\ntags: [aureola/comandos]"), "{note}");
        assert!(
            note.contains("## abre o lol\n- launch {\"app\":\"League of Legends\"}\n> Abri o League of Legends.\n")
        );
        // Done again the same way: nothing changes.
        assert!(!c.saw("abre o lol", open_lol(), "Abri.").unwrap());
    }

    #[test]
    fn different_steps_start_over() {
        let dir = tempfile::tempdir().unwrap();
        let c = commands(&dir);
        c.saw("abre o lol", open_lol(), "a").unwrap();
        let other = vec![Step { tool: "launch".into(), args: json!({"app": "Riot Client"}) }];
        assert!(!c.saw("abre o lol", other.clone(), "b").unwrap());
        assert!(c.saw("abre o lol", other.clone(), "b").unwrap());
        assert_eq!(c.find("abre o lol").unwrap().steps, other);
    }

    #[test]
    fn the_users_own_text_is_kept_and_a_block_is_replaced_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let c = commands(&dir);
        fs::create_dir_all(c.note().parent().unwrap()).unwrap();
        fs::write(
            c.note(),
            "# Comandos\n\nMinhas notas.\n\n## Modo Trabalho\n- volume {\"action\":\"set\",\"level\":20}\n> Ok.\n\n## abre o lol\n- launch {\"app\":\"old\"}\n\n# Outra parte\nfica aqui\n",
        )
        .unwrap();
        c.learn("abre o lol", open_lol(), "Abri.").unwrap();
        let note = fs::read_to_string(c.note()).unwrap();
        assert!(note.contains("Minhas notas.") && note.contains("# Outra parte\nfica aqui"), "{note}");
        assert_eq!(note.matches("## abre o lol").count(), 1);
        assert!(!note.contains("\"old\""));
        assert_eq!(c.find("modo trabalho").unwrap().steps[0].tool, "volume");
        assert_eq!(c.find("abre o lol").unwrap().steps, open_lol());
    }

    #[test]
    fn a_broken_block_is_left_out() {
        let note = "## abre o lol\n- launch {not json\n## modo jogo\n- media {\"action\":\"pause\"}\n";
        let commands = parse_note(note);
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].said, "modo jogo");
    }

    #[test]
    fn only_steps_that_do_not_depend_on_what_was_seen_are_kept() {
        let call = |tool: &str, args: Value, tier: Tier, ok: bool| (tool.to_string(), args, tier, ok);
        let steps = steps_of([
            call("list_windows", json!({}), Tier::Read, true),
            call("launch", json!({"app": "x"}), Tier::Write, true),
            call("volume", json!({"action": "set", "level": 10}), Tier::Write, true),
        ])
        .unwrap();
        assert_eq!(steps.iter().map(|s| s.tool.as_str()).collect::<Vec<_>>(), ["launch", "volume"]);
        assert!(steps_of([call("browser_read", json!({}), Tier::Read, true)]).is_none(), "only looked");
        assert!(steps_of([call("browser_click", json!({"ref": 3}), Tier::Write, true)]).is_none());
        assert!(steps_of([call("power", json!({"action": "shutdown"}), Tier::Danger, true)]).is_none());
        assert!(steps_of([call("launch", json!({"app": "x"}), Tier::Write, false)]).is_none(), "it failed");
        assert!(asks_to_save("Aureola, grava esse comando!"));
        assert!(!asks_to_save("grava esse comando e abre o lol"));
    }
}

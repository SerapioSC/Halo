//! Aureola's long memory: an Obsidian vault, a folder of Markdown notes the user reads and edits in
//! Obsidian.
//!
//! - `Conversas\YYYY-MM-DD.md`: the diary. Every message and its answer, written by Aureola after
//!   each answer.
//! - `Perfil\Chefe.md` (the main memory) and `Perfil\Personalidade.md` (how Aureola talks) go into
//!   every request, with `Aprendizado\Lições.md`.
//! - `Memórias\<tema>.md`: what Aureola was told to keep, one line each, written by `remember`.
//! - Everything else (people, ideas, the PC) Aureola searches with `recall` and edits like any file.
//!
//! The layout is the one Jarvis, the user's earlier assistant, started; Aureola carries it on.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use aureola_tools::{BoxFuture, Tier, Tool, ToolCx, ToolError, ToolResult, parse_args};
use serde::Deserialize;
use serde_json::{Value, json};

/// The vault's name when Aureola makes one, and the name it looks for in Obsidian.
pub const VAULT_NAME: &str = "Aureola Vault";
/// Each note that goes into every request is cut to this many characters.
const NOTE_CAP: usize = 12_000;
/// `recall` answers with at most this many lines.
const MAX_HITS: usize = 12;
/// Files `recall` reads at most, and how big one may be.
const MAX_FILES: usize = 4_000;
const MAX_FILE_BYTES: u64 = 2_000_000;
/// The topics of `Memórias\`, as Jarvis made them (`remember` may add others).
const TOPICS: [&str; 7] = ["Pessoas", "Jogos", "Preferências", "PC e Programas", "Projetos", "Rotina", "Geral"];

/// The local date and time, `("YYYY-MM-DD", "HH:MM:SS")`.
pub type Clock = Arc<dyn Fn() -> (String, String) + Send + Sync>;

/// The real clock: Windows' time zone.
pub fn local_clock() -> Clock {
    Arc::new(|| aureola_core::time::date_time_at(SystemTime::now(), aureola_core::time::local_offset_secs()))
}

/// One finished exchange, for the diary.
pub struct Exchange<'a> {
    /// "digitado" or "voz".
    pub channel: &'a str,
    pub tools: &'a [String],
    pub said: &'a str,
    pub answer: &'a str,
}

pub struct Vault {
    root: PathBuf,
    clock: Clock,
    /// One writer at a time (the diary and `remember` append to the same notes).
    write: Mutex<()>,
}

impl Vault {
    /// The vault at `root`; a new one gets its first notes.
    pub fn open(root: PathBuf, clock: Clock) -> std::io::Result<Self> {
        fs::create_dir_all(&root)?;
        let vault = Self { root, clock, write: Mutex::new(()) };
        vault.seed()?;
        Ok(vault)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The vault's name in Obsidian (its folder's name).
    pub fn name(&self) -> String {
        self.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| VAULT_NAME.into())
    }

    /// A vault with nothing in it gets its map, profile and personality.
    fn seed(&self) -> std::io::Result<()> {
        for dir in [".obsidian", "Conversas", "Memórias", "Perfil", "Pessoas", "Ideias", "Aprendizado"] {
            fs::create_dir_all(self.root.join(dir))?;
        }
        let notes =
            [("Início.md", SEED_START), ("Perfil/Chefe.md", SEED_MAIN), ("Perfil/Personalidade.md", SEED_PERSONALITY)];
        for (path, text) in notes {
            let path = self.root.join(path);
            if !path.exists() {
                fs::write(path, text)?;
            }
        }
        Ok(())
    }

    /// What goes into every request: where the vault is, how to use it, and the notes Aureola always
    /// knows. Stable while the notes don't change (Gemini's cache keeps working).
    pub fn brief(&self) -> String {
        let mut text = format!(
            "\n\nYour memory: an Obsidian vault, {root} (\"{name}\"). It is a folder of Markdown notes the user reads and \
edits in Obsidian. It was started by Jarvis, the user's earlier assistant: where the notes say Jarvis, they mean \
you now (you are Aureola).
- Conversas\\YYYY-MM-DD.md: the diary, every message and your answer. Aureola writes it itself after each answer; \
never write it yourself.
- Memórias\\<topic>.md: what you were told to keep, one line each ({topics}). Write it with remember.
- Perfil\\Chefe.md: the main memory, below in full. Perfil\\Personalidade.md: how you talk, below.
- Comandos.md: commands Aureola learned (a sentence done the same way twice, or after \"grava esse comando\") and \
now does at once without you. Aureola writes it itself; when the user asks to forget or change one, edit its \
block (## sentence, - tool {{args}} steps, > answer).
- Other folders ({folders}): notes about people, ideas, the PC… Read and edit them with read_file and \
edit_file, keeping each note's style (front matter, [[links]]).
How to use it:
- Anything about the past or about the user (what they like, who someone is, an earlier talk, \"lembra \
quando…\", \"o que eu te falei de…\"): recall first, then answer from what it finds. If nothing is found, say so; \
never make a memory up.
- When the user tells you something lasting (a preference, a person, a fact about their life, a rule, a \
correction), keep it at once with remember, without asking, and say it lightly (\"anotado\"). Use always for \
what should be in every talk.
- \"Esquece…\": forget.
- To open the vault for the user: launch obsidian://open?vault={url_name}",
            root = self.root.display(),
            name = self.name(),
            topics = TOPICS.join(", "),
            folders = self.folders().join(", "),
            url_name = encode_uri(&self.name()),
        );
        for (title, path) in [
            ("Your personality (Perfil\\Personalidade.md): follow it", "Perfil/Personalidade.md"),
            ("Main memory (Perfil\\Chefe.md)", "Perfil/Chefe.md"),
            ("Lessons from the user's corrections (Aprendizado\\Lições.md)", "Aprendizado/Lições.md"),
        ] {
            let body = self.read_note(path);
            if !body.trim().is_empty() {
                text.push_str(&format!("\n\n## {title}\n{}", cap(body.trim(), NOTE_CAP)));
            }
        }
        text
    }

    /// The vault's top folders, sorted (hidden ones and attachments left out).
    fn folders(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with('.') && n != "Anexos")
            .collect();
        names.sort();
        names
    }

    /// A note's text without its front matter ("" when it is missing).
    fn read_note(&self, path: &str) -> String {
        let text = fs::read_to_string(self.root.join(path)).unwrap_or_default();
        strip_front_matter(&text).to_string()
    }

    /// Writes one exchange in today's diary.
    pub fn log(&self, exchange: &Exchange<'_>) -> std::io::Result<()> {
        let (date, time) = (self.clock)();
        let _guard = self.write.lock().expect("vault lock");
        let path = self.root.join("Conversas").join(format!("{date}.md"));
        fs::create_dir_all(path.parent().expect("a folder"))?;
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        let mut text = String::new();
        if file.metadata()?.len() == 0 {
            text.push_str(&format!(
                "---\ntags: [aureola/conversa]\ndata: {date}\n---\n# Conversas de {}\n",
                brazilian_date(&date)
            ));
        }
        let mut tools: Vec<&str> = Vec::new();
        for tool in exchange.tools {
            if !tools.contains(&tool.as_str()) {
                tools.push(tool);
            }
        }
        let how = if tools.is_empty() {
            exchange.channel.to_string()
        } else {
            format!("{} · ferramentas: {}", exchange.channel, tools.join(", "))
        };
        text.push_str(&format!(
            "\n### {time} ({how})\n**Você:** {}\n**Auréola:** {}\n",
            exchange.said.trim(),
            exchange.answer.trim()
        ));
        file.write_all(text.as_bytes())
    }

    /// Keeps a fact in `Memórias\<topic>.md` (and in the main memory when `always`). The answer
    /// says where, or that it was already known.
    pub fn remember(&self, topic: &str, fact: &str, always: bool) -> Result<String, ToolError> {
        let fact = one_line(fact);
        if fact.is_empty() {
            return Err(ToolError("the fact is empty".into()));
        }
        let topic = topic_name(topic);
        let (date, time) = (self.clock)();
        let line = format!("- {fact} *({date} {})*\n", &time[..5]);
        let _guard = self.write.lock().expect("vault lock");
        let mut notes = vec![(format!("Memórias/{topic}.md"), topic.clone())];
        if always {
            notes.push(("Perfil/Chefe.md".into(), String::new()));
        }
        let mut saved = Vec::new();
        for (path, topic) in notes {
            let full = self.root.join(&path);
            let existing = fs::read_to_string(&full).unwrap_or_default();
            if existing.lines().any(|l| normalize(&strip_stamp(l)) == normalize(&format!("- {fact}"))) {
                continue;
            }
            let mut text = String::new();
            if existing.is_empty() {
                if let Some(dir) = full.parent() {
                    fs::create_dir_all(dir)?;
                }
                if !topic.is_empty() {
                    text.push_str(&format!(
                        "---\ntags: [aureola/memoria]\ntipo: \"memória\"\ndescricao: \"Memórias sobre {}.\"\nparte_de: \
                         \"[[Mapas/Memórias|Memórias]]\"\n---\n# {topic}\n\n",
                        topic.to_lowercase()
                    ));
                }
            } else if !existing.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&line);
            OpenOptions::new().create(true).append(true).open(&full)?.write_all(text.as_bytes())?;
            saved.push(path);
        }
        Ok(if saved.is_empty() { "already in memory".into() } else { format!("saved in {}", saved.join(" and ")) })
    }

    /// Takes out the memory lines that say `what`. They are moved to `Aprendizado\Correções.md`,
    /// not lost.
    pub fn forget(&self, what: &str) -> Result<Vec<String>, ToolError> {
        let words = words(what);
        if words.is_empty() {
            return Err(ToolError("say what to forget".into()));
        }
        let phrase = normalize(what.trim());
        let _guard = self.write.lock().expect("vault lock");
        let mut notes: Vec<PathBuf> = vec![self.root.join("Perfil").join("Chefe.md")];
        notes.extend(markdown_in(&self.root.join("Memórias")));
        let mut gone = Vec::new();
        for path in notes {
            let Ok(text) = fs::read_to_string(&path) else { continue };
            let mut kept = String::with_capacity(text.len());
            let mut changed = false;
            for line in text.split_inclusive('\n') {
                let plain = normalize(line);
                let says = line.trim_start().starts_with("- ")
                    && (plain.contains(&phrase) || words.iter().all(|w| plain.contains(w.as_str())));
                if says {
                    gone.push(line.trim().to_string());
                    changed = true;
                } else {
                    kept.push_str(line);
                }
            }
            if changed {
                fs::write(&path, kept)?;
            }
        }
        if !gone.is_empty() {
            let (date, time) = (self.clock)();
            let path = self.root.join("Aprendizado").join("Correções.md");
            fs::create_dir_all(path.parent().expect("a folder"))?;
            let mut text = String::new();
            for line in &gone {
                text.push_str(&format!(
                    "- Esquecido a pedido ({date} {}): {}\n",
                    &time[..5],
                    line.trim_start_matches("- ")
                ));
            }
            OpenOptions::new().create(true).append(true).open(path)?.write_all(text.as_bytes())?;
        }
        Ok(gone)
    }

    /// The lines of the vault that best match `query`, best first, each with its note (and, in the
    /// diary, the time it was said).
    pub fn recall(&self, query: &str) -> Vec<Hit> {
        let words = words(query);
        if words.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for path in markdown_in(&self.root).into_iter().take(MAX_FILES) {
            if fs::metadata(&path).map_or(true, |m| m.len() > MAX_FILE_BYTES) {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else { continue };
            let note =
                path.strip_prefix(&self.root).unwrap_or(&path).with_extension("").to_string_lossy().replace('\\', "/");
            let title = normalize(&note);
            let title_bonus = words.iter().filter(|w| title.contains(w.as_str())).count() as f32 * 0.5;
            let mut heading = String::new();
            for line in strip_front_matter(&text).lines() {
                if let Some(h) = line.strip_prefix("### ") {
                    heading = h.to_string();
                    continue;
                }
                let plain = normalize(line);
                let found = words.iter().filter(|w| plain.contains(w.as_str())).count();
                if found == 0 || line.trim().len() < 3 {
                    continue;
                }
                hits.push(Hit {
                    note: note.clone(),
                    when: if note.starts_with("Conversas/") { heading.clone() } else { String::new() },
                    line: cap(line.trim(), 400).to_string(),
                    score: found as f32 + title_bonus,
                });
            }
        }
        // Best first; between equals, the newest note (diaries are named by date).
        hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| b.note.cmp(&a.note)).then(b.when.cmp(&a.when)));
        hits.truncate(MAX_HITS);
        hits
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub note: String,
    pub when: String,
    pub line: String,
    score: f32,
}

/// Where Aureola's vault is:
/// 1. the configured folder;
/// 2. the vault named [`VAULT_NAME`] that Obsidian knows, or one Obsidian lost because its folder
///    was renamed to that (Obsidian's list is fixed then, while Obsidian is closed);
/// 3. Documents\Aureola Vault, made and added to Obsidian.
pub fn find(configured: &str) -> PathBuf {
    if !configured.trim().is_empty() {
        return PathBuf::from(configured.trim());
    }
    let list = dirs::config_dir().map(|d| d.join("obsidian").join("obsidian.json"));
    if let Some(list) = &list
        && let Some(found) = known_vault(list)
    {
        return found;
    }
    let made = dirs::document_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from(".")).join(VAULT_NAME);
    if let Some(list) = &list {
        let _ = fs::create_dir_all(&made);
        register(list, &made);
    }
    made
}

/// The Aureola vault in Obsidian's list (`obsidian.json`).
fn known_vault(list: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(list).ok()?;
    let mut json: Value = serde_json::from_str(&text).ok()?;
    let vaults = json.get_mut("vaults")?.as_object_mut()?;
    let is_aureola = |p: &Path| p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(VAULT_NAME));
    for entry in vaults.values() {
        let path = PathBuf::from(entry.get("path")?.as_str()?);
        if is_aureola(&path) && path.is_dir() {
            return Some(path);
        }
    }
    // A vault whose folder is gone, with a "Aureola Vault" beside where it was: it was renamed.
    for entry in vaults.values_mut() {
        let Some(path) = entry.get("path").and_then(Value::as_str).map(PathBuf::from) else { continue };
        let renamed = path.parent().map(|p| p.join(VAULT_NAME));
        if let Some(renamed) = renamed
            && !path.exists()
            && renamed.is_dir()
        {
            if !aureola_tools::system::is_running("Obsidian.exe") {
                entry["path"] = Value::String(renamed.to_string_lossy().into_owned());
                if let Ok(text) = serde_json::to_string(&json) {
                    let _ = aureola_core::fs::atomic_write(list, text.as_bytes());
                    tracing::info!(vault = %renamed.display(), "Obsidian now knows the renamed vault");
                }
            }
            return Some(renamed);
        }
    }
    None
}

/// Adds a vault to Obsidian's list (only while Obsidian is closed: it rewrites the list as it quits).
fn register(list: &Path, vault: &Path) {
    if aureola_tools::system::is_running("Obsidian.exe") {
        return;
    }
    let mut json: Value =
        fs::read_to_string(list).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    if !json.get("vaults").is_some_and(Value::is_object) {
        json["vaults"] = json!({});
    }
    let path = vault.to_string_lossy().into_owned();
    let vaults = json["vaults"].as_object_mut().expect("an object");
    if vaults.values().any(|v| v.get("path").and_then(Value::as_str) == Some(path.as_str())) {
        return;
    }
    let ms = aureola_core::time::unix_secs(SystemTime::now()) * 1000;
    let id =
        format!("{:016x}", crate::support::new_id("v").bytes().fold(ms as u64, |h, b| h.rotate_left(5) ^ u64::from(b)));
    vaults.insert(id, json!({"path": path, "ts": ms}));
    if let Some(dir) = list.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string(&json) {
        let _ = aureola_core::fs::atomic_write(list, text.as_bytes());
    }
}

// ---- the tools ----

pub fn tools(vault: &Arc<Vault>) -> [Arc<dyn Tool>; 3] {
    [Arc::new(Remember(vault.clone())), Arc::new(Recall(vault.clone())), Arc::new(Forget(vault.clone()))]
}

struct Remember(Arc<Vault>);
struct Recall(Arc<Vault>);
struct Forget(Arc<Vault>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RememberArgs {
    fact: String,
    #[serde(default)]
    topic: String,
    #[serde(default)]
    always: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueryArgs {
    query: String,
}

impl Tool for Remember {
    fn name(&self) -> &'static str {
        "remember"
    }

    fn description(&self) -> &'static str {
        "Keeps something lasting the user told you in your memory (the Obsidian vault), so you know it in later \
         talks: a preference, a person and who they are, a fact about the user's life, a rule for you, a correction. \
         One fact per call, written as a full sentence in the user's language, in the third person (\"O chefe não \
         gosta de funk.\"). always: true for what should be in every talk (it goes in the main memory too)."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "fact": {"type": "string"},
                "topic": {"type": "string", "description": format!("One of: {}. Another short topic if none fits.", TOPICS.join(", "))},
                "always": {"type": "boolean"}
            },
            "required": ["fact"]
        })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Write
    }

    fn describe(&self, args: &Value) -> String {
        args["fact"].as_str().unwrap_or_default().to_string()
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: RememberArgs = parse_args(args)?;
            let saved = self.0.remember(&args.topic, &args.fact, args.always)?;
            Ok(json!({"result": saved}))
        })
    }
}

impl Tool for Recall {
    fn name(&self) -> &'static str {
        "recall"
    }

    fn description(&self) -> &'static str {
        "Searches your memory (the Obsidian vault: the diary of every talk, what you were told to keep, people, \
         notes) for words, and returns the best matching lines with their note and, for talks, when they were said. \
         Use it before answering anything about the past or about the user. Give a few telling words (names, \
         things), not a sentence; try other words if nothing comes back. read_file on the note shows more."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"query": {"type": "string", "description": "A few words, e.g. \"irmão playlist\"."}},
            "required": ["query"]
        })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Read
    }

    fn describe(&self, args: &Value) -> String {
        args["query"].as_str().unwrap_or_default().to_string()
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: QueryArgs = parse_args(args)?;
            let vault = self.0.clone();
            let hits = tokio::task::spawn_blocking(move || vault.recall(&args.query))
                .await
                .map_err(|e| ToolError(e.to_string()))?;
            let found: Vec<Value> = hits
                .iter()
                .map(|h| {
                    if h.when.is_empty() {
                        json!({"note": h.note, "line": h.line})
                    } else {
                        json!({"note": h.note, "when": h.when, "line": h.line})
                    }
                })
                .collect();
            Ok(json!({"vault": self.0.root().display().to_string(), "found": found}))
        })
    }
}

impl Tool for Forget {
    fn name(&self) -> &'static str {
        "forget"
    }

    fn description(&self) -> &'static str {
        "Takes a memory out (the user said to forget something): every line of the kept memories and the main \
         memory that says it goes, and is listed in Aprendizado/Correções.md. Give the words that the line has."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"query": {"type": "string", "description": "Words of the memory to forget."}},
            "required": ["query"]
        })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Write
    }

    fn describe(&self, args: &Value) -> String {
        args["query"].as_str().unwrap_or_default().to_string()
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: QueryArgs = parse_args(args)?;
            let gone = self.0.forget(&args.query)?;
            Ok(json!({"forgotten": gone}))
        })
    }
}

// ---- text ----

/// Lowercase, without accents, for matching ("Preferências" and "preferencias" are one word).
fn normalize(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

/// The telling words of a query: three letters or more, without the little ones every sentence has.
fn words(query: &str) -> Vec<String> {
    const SMALL: [&str; 24] = [
        "que", "para", "pra", "com", "uma", "uns", "umas", "por", "sobre", "dos", "das", "nos", "nas", "the", "and",
        "voce", "isso", "esse", "essa", "ele", "ela", "foi", "tem", "como",
    ];
    let mut out: Vec<String> = Vec::new();
    for word in normalize(query).split(|c: char| !c.is_alphanumeric()) {
        if word.chars().count() >= 3 && !SMALL.contains(&word) && !out.iter().any(|w| w == word) {
            out.push(word.to_string());
        }
    }
    out
}

fn strip_front_matter(text: &str) -> &str {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if let Some(rest) = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n"))
        && let Some(end) = rest.find("\n---")
    {
        let after = &rest[end + 4..];
        return after.trim_start_matches(['\r', '\n']);
    }
    text
}

/// A memory line without its date stamp ("- fato *(2026-11-25 21:21)*" → "- fato").
fn strip_stamp(line: &str) -> String {
    let line = line.trim();
    match line.rfind(" *(") {
        Some(i) if line.ends_with(")*") => line[..i].trim_end_matches([' ', '✏', '\u{fe0f}']).to_string(),
        _ => line.to_string(),
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").trim_start_matches("- ").to_string()
}

/// A topic as a note name: one of [`TOPICS`] when it is one (any case, any accents), else the
/// words given, without characters a file name can't have.
fn topic_name(topic: &str) -> String {
    let wanted = normalize(topic.trim());
    if wanted.is_empty() {
        return "Geral".into();
    }
    if let Some(known) = TOPICS.iter().find(|t| normalize(t) == wanted) {
        return (*known).to_string();
    }
    let clean: String = topic
        .trim()
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '.'))
        .take(40)
        .collect();
    let clean = clean.trim();
    if clean.is_empty() {
        "Geral".into()
    } else {
        let mut chars = clean.chars();
        chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
    }
}

fn cap(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((i, _)) => &text[..i],
        None => text,
    }
}

/// "2026-12-10" → "10/12/2026".
fn brazilian_date(date: &str) -> String {
    let parts: Vec<&str> = date.split('-').collect();
    match parts.as_slice() {
        [y, m, d] => format!("{d}/{m}/{y}"),
        _ => date.to_string(),
    }
}

/// For an obsidian:// link.
fn encode_uri(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Every Markdown note under `dir` (hidden folders and attachments left out).
fn markdown_in(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            match entry.file_type() {
                Ok(t) if t.is_dir() => {
                    if !name.starts_with('.') && name != "Anexos" {
                        stack.push(path);
                    }
                }
                Ok(t) if t.is_file() && name.to_lowercase().ends_with(".md") => out.push(path),
                _ => {}
            }
        }
        if out.len() >= MAX_FILES {
            break;
        }
    }
    out
}

const SEED_START: &str = "---\ntags: [aureola/mapa]\n---\n# Aureola Vault\n\nA memória da Auréola. Tudo aqui ela lê; o que você \
escrever ou editar nestas notas ela também passa a saber.\n\n- [[Perfil/Chefe|Memória principal]]: vai em todas as \
conversas.\n- [[Perfil/Personalidade|Personalidade]]: como a Auréola fala com você.\n- `Conversas/`: o diário, um \
arquivo por dia.\n- `Memórias/`: o que você pediu para ela lembrar, por assunto.\n";
const SEED_MAIN: &str = "---\ntags: [aureola/perfil]\ndescricao: \"O que a Auréola sempre sabe sobre você. Pode editar à \
vontade.\"\n---\n# Chefe\n\nO que a Auréola sempre sabe sobre você (vai em todas as conversas). Pode editar à vontade.\n\n";
const SEED_PERSONALITY: &str = "---\ntags: [aureola/perfil]\ndescricao: \"Como a Auréola fala com você. Edite à vontade.\"\n---\n\
# Personalidade da Auréola\n\n- Amiga cristã da igreja: alegre, brincalhona e respeitosa\n- Cumprimenta com \"Paz!\", pergunta como \
está o coração e lembra dos pedidos de oração\n- Sábia como Provérbios: conselho com bom senso e, quando cabe, um versículo curto\n- Fala como gente, \
sem sermão e sem enrolar\n";

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> (tempfile::TempDir, Vault) {
        let dir = tempfile::tempdir().unwrap();
        let clock: Clock = Arc::new(|| ("2026-12-10".into(), "14:05:09".into()));
        let vault = Vault::open(dir.path().join("Aureola Vault"), clock).unwrap();
        (dir, vault)
    }

    #[test]
    fn a_new_vault_gets_its_first_notes_and_a_brief() {
        let (_dir, vault) = vault();
        assert!(vault.root().join("Perfil/Chefe.md").is_file());
        assert!(vault.root().join(".obsidian").is_dir());
        let brief = vault.brief();
        assert!(brief.contains("Amiga cristã da igreja"), "{brief}");
        assert!(brief.contains("obsidian://open?vault=Aureola%20Vault"));
        assert!(!brief.contains("tags:"), "front matter stays out");
        assert_eq!(brief, vault.brief(), "stable while nothing changes");
    }

    #[test]
    fn the_diary_keeps_each_exchange_with_its_tools() {
        let (_dir, vault) = vault();
        let tools = ["list_dir".to_string(), "read_file".into(), "list_dir".into()];
        vault.log(&Exchange { channel: "voz", tools: &tools, said: "Oi", answer: "E aí!" }).unwrap();
        vault.log(&Exchange { channel: "digitado", tools: &[], said: "Tudo bem?", answer: "Tudo!" }).unwrap();
        let text = fs::read_to_string(vault.root().join("Conversas/2026-12-10.md")).unwrap();
        assert!(text.starts_with("---\ntags: [aureola/conversa]\ndata: 2026-12-10\n---\n# Conversas de 10/12/2026\n"));
        assert!(
            text.contains(
                "\n### 14:05:09 (voz · ferramentas: list_dir, read_file)\n**Você:** Oi\n**Auréola:** E aí!\n"
            )
        );
        assert!(text.contains("### 14:05:09 (digitado)\n**Você:** Tudo bem?"));
        assert_eq!(text.matches("# Conversas de").count(), 1);
    }

    #[test]
    fn remembered_facts_are_found_and_forgotten() {
        let (_dir, vault) = vault();
        assert_eq!(
            vault.remember("preferencias", "O chefe não gosta de funk.", false).unwrap(),
            "saved in Memórias/Preferências.md"
        );
        assert_eq!(
            vault.remember("Preferências", "  O chefe não gosta de funk. ", false).unwrap(),
            "already in memory"
        );
        vault.remember("Pessoas", "Jhonatta Teixeira é o irmão do chefe.", true).unwrap();
        let note = fs::read_to_string(vault.root().join("Memórias/Preferências.md")).unwrap();
        assert!(note.contains("# Preferências\n\n- O chefe não gosta de funk. *(2026-12-10 14:05)*\n"), "{note}");
        assert!(vault.brief().contains("Jhonatta Teixeira é o irmão"), "always: in the main memory");

        let hits = vault.recall("Quem é o IRMAO do chefe?");
        assert_eq!(hits[0].line, "- Jhonatta Teixeira é o irmão do chefe. *(2026-12-10 14:05)*");
        assert!(vault.recall("xyz").is_empty());

        let gone = vault.forget("irmão Jhonatta").unwrap();
        assert_eq!(gone.len(), 2, "{gone:?}");
        assert!(vault.recall("Jhonatta").iter().all(|h| h.note == "Aprendizado/Correções"));
    }

    #[test]
    fn the_diary_says_when_a_talk_was() {
        let (_dir, vault) = vault();
        vault
            .log(&Exchange { channel: "voz", tools: &[], said: "Toca a playlist gospel", answer: "Tocando!" })
            .unwrap();
        let hits = vault.recall("playlist gospel");
        assert_eq!(hits[0].note, "Conversas/2026-12-10");
        assert_eq!(hits[0].when, "14:05:09 (voz)");
    }

    #[test]
    fn a_renamed_vault_is_found_and_obsidian_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let aureola = dir.path().join(VAULT_NAME);
        fs::create_dir_all(&aureola).unwrap();
        let old = dir.path().join("Jarvis Vault");
        let list = dir.path().join("obsidian.json");
        let json =
            json!({"vaults": {"b541": {"path": old.to_string_lossy(), "ts": 1, "open": true}}, "frame": "hidden"});
        fs::write(&list, json.to_string()).unwrap();
        assert_eq!(known_vault(&list), Some(aureola.clone()));
        let after: Value = serde_json::from_str(&fs::read_to_string(&list).unwrap()).unwrap();
        if !aureola_tools::system::is_running("Obsidian.exe") {
            assert_eq!(after["vaults"]["b541"]["path"], aureola.to_string_lossy().as_ref());
            assert_eq!(after["vaults"]["b541"]["open"], true);
            assert_eq!(after["frame"], "hidden");
        }
        // Now Obsidian knows it by its new name.
        assert_eq!(known_vault(&list), Some(aureola));
    }

    #[test]
    fn topics_and_stamps() {
        assert_eq!(topic_name("pc e programas"), "PC e Programas");
        assert_eq!(topic_name("música/rap"), "Músicarap");
        assert_eq!(topic_name(""), "Geral");
        assert_eq!(
            strip_stamp("- Nunca usar a palavra 'não'. ✏️ *(2026-11-25 07:07)*"),
            "- Nunca usar a palavra 'não'."
        );
        assert_eq!(words("Qual é a música do meu irmão?"), ["qual", "musica", "meu", "irmao"]);
    }
}

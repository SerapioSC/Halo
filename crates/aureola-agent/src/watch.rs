//! Watching things for the user: a download finishing, new files in a folder, a program closing, a
//! site changing. The daemon's tick checks them; when one happens Aureola tells the user (an "Aviso"
//! conversation, said out loud, the phone told). A watch ends when it fires, unless it repeats
//! ("sempre que…"). A site with a condition ("quando o preço baixar de R$ 300") goes to the model at
//! each change, which judges it. `watches.json` (data folder) keeps them.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aureola_tools::{BoxFuture, Tier, Tool, ToolCx, ToolError, ToolResult, parse_args};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::instant::normalize;

/// The conversation's label (a notice).
pub const CLIENT: &str = "Aviso";
/// Sites are read this often (seconds).
pub const SITE_EVERY: i64 = 30 * 60;
/// A download is done once its files stopped changing this long (seconds).
pub const STILL_SECS: i64 = 15;
/// Files still being written.
const PARTIAL: [&str; 6] = ["crdownload", "part", "partial", "download", "tmp", "opdownload"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Download,
    Folder,
    Program,
    Site,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Watch {
    pub id: String,
    pub kind: Kind,
    /// A folder, a program (`steam.exe`) or an address.
    pub target: String,
    /// For a site: what to look for (the user's words); `None`: any change.
    #[serde(default)]
    pub condition: Option<String>,
    /// Keeps watching after it fires.
    #[serde(default)]
    pub repeat: bool,
    /// Files there when it started (name, size).
    #[serde(default)]
    known: Vec<(String, u64)>,
    /// Files at the last look, and since when they are so.
    #[serde(default)]
    last: Vec<(String, u64)>,
    #[serde(default)]
    still_since: i64,
    /// A site's text, hashed.
    #[serde(default)]
    hash: Option<u64>,
    #[serde(default)]
    checked: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub kind: Kind,
    pub target: String,
    pub condition: Option<String>,
    pub repeat: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Order {
    Add(Draft),
    List,
    Cancel(String),
}

/// A watch that happened: what to tell, or (a site with a condition) what to ask the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fired {
    pub title: String,
    pub message: String,
    pub ask: Option<String>,
}

pub struct Watches {
    path: PathBuf,
    list: Mutex<Vec<Watch>>,
}

fn files_in(dir: &Path) -> Vec<(String, u64)> {
    let mut files: Vec<(String, u64)> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| {
                    let meta = e.metadata().ok()?;
                    meta.is_file().then(|| (e.file_name().to_string_lossy().into_owned(), meta.len()))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

fn partial(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("~$") || PARTIAL.iter().any(|ext| lower.ends_with(&format!(".{ext}")))
}

fn hash_of(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.split_whitespace().collect::<Vec<_>>().join(" ").hash(&mut hasher);
    hasher.finish()
}

fn short_place(target: &str) -> String {
    Path::new(target).file_name().map_or_else(|| target.to_string(), |n| n.to_string_lossy().into_owned())
}

/// What a watch is, in words ("o download em Downloads").
pub fn describe(watch: &Watch) -> String {
    let again = if watch.repeat { " (sempre)" } else { "" };
    match watch.kind {
        Kind::Download => format!("o download em {}{again}", short_place(&watch.target)),
        Kind::Folder => format!("arquivos novos em {}{again}", short_place(&watch.target)),
        Kind::Program => format!("o {} fechar", watch.target.trim_end_matches(".exe")),
        Kind::Site => match &watch.condition {
            Some(condition) => format!("o site {} ({condition})", watch.target),
            None => format!("mudanças no site {}{again}", watch.target),
        },
    }
}

impl Watches {
    pub fn open(path: PathBuf) -> Self {
        let list = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Self { path, list: Mutex::new(list) }
    }

    fn save(&self, list: &[Watch]) {
        if let Ok(text) = serde_json::to_string_pretty(list)
            && let Err(e) = aureola_core::fs::atomic_write(&self.path, text.as_bytes())
        {
            tracing::warn!("could not save {}: {e}", self.path.display());
        }
    }

    pub fn list(&self) -> Vec<Watch> {
        self.list.lock().expect("watches lock").clone()
    }

    pub fn add(&self, draft: Draft, now: i64) -> Result<Watch, String> {
        let mut target = draft.target.trim().to_string();
        let mut known = Vec::new();
        match draft.kind {
            Kind::Download | Kind::Folder => {
                if !Path::new(&target).is_dir() {
                    return Err(format!("a pasta {target} não existe"));
                }
                known = files_in(Path::new(&target));
            }
            Kind::Program => {
                if !target.to_ascii_lowercase().ends_with(".exe") {
                    target.push_str(".exe");
                }
            }
            Kind::Site => {
                if !target.starts_with("http://") && !target.starts_with("https://") {
                    target = format!("https://{target}");
                }
            }
        }
        let watch = Watch {
            id: crate::support::new_id("vig"),
            kind: draft.kind,
            target,
            condition: draft.condition.filter(|c| !c.trim().is_empty()),
            repeat: draft.repeat,
            last: known.clone(),
            known,
            still_since: now,
            hash: None,
            checked: 0,
        };
        let mut list = self.list.lock().expect("watches lock");
        list.push(watch.clone());
        self.save(&list);
        Ok(watch)
    }

    pub fn cancel(&self, id: &str) -> Option<Watch> {
        let mut list = self.list.lock().expect("watches lock");
        let at = list.iter().position(|w| w.id == id)?;
        let gone = list.remove(at);
        self.save(&list);
        Some(gone)
    }

    /// Watches whose words include all of `words` ("download", "steam").
    pub fn matching(&self, words: &str) -> Vec<Watch> {
        let wanted: Vec<String> = normalize(words)
            .split_whitespace()
            .filter(|w| w.len() > 2 && !["que", "dos", "das", "aviso", "avisos", "site", "pasta"].contains(w))
            .map(str::to_string)
            .collect();
        self.list()
            .into_iter()
            .filter(|w| {
                let about =
                    normalize(&format!("{} {} {}", describe(w), w.target, w.condition.as_deref().unwrap_or("")));
                !wanted.is_empty() && wanted.iter().all(|word| about.contains(word.as_str()))
            })
            .collect()
    }

    pub fn describe_all(&self) -> String {
        let list = self.list();
        if list.is_empty() {
            return "Não estou vigiando nada agora.".to_string();
        }
        let lines: Vec<String> = list.iter().map(|w| format!("- {}", describe(w))).collect();
        format!("Estou de olho em:\n{}", lines.join("\n"))
    }

    /// Looks at downloads, folders and programs (not sites); what happened.
    pub fn check(&self, now: i64, running: &dyn Fn(&str) -> bool) -> Vec<Fired> {
        let mut list = self.list.lock().expect("watches lock");
        let mut fired = Vec::new();
        let mut changed = false;
        list.retain_mut(|watch| {
            let happened = match watch.kind {
                Kind::Program => (!running(&watch.target)).then(|| Fired {
                    title: "Aviso".into(),
                    message: format!("O {} fechou.", watch.target.trim_end_matches(".exe")),
                    ask: None,
                }),
                Kind::Download | Kind::Folder => {
                    let files = files_in(Path::new(&watch.target));
                    if files != watch.last {
                        watch.last = files.clone();
                        watch.still_since = now;
                    }
                    let fresh: Vec<&String> = files
                        .iter()
                        .filter(|(name, size)| {
                            !partial(name) && !watch.known.iter().any(|(n, s)| n == name && s == size)
                        })
                        .map(|(name, _)| name)
                        .collect();
                    let busy = files.iter().any(|(name, _)| partial(name));
                    let ready = match watch.kind {
                        Kind::Download => !busy && now - watch.still_since >= STILL_SECS,
                        _ => now - watch.still_since >= 2,
                    };
                    (ready && !fresh.is_empty()).then(|| {
                        let names = fresh.iter().map(|n| n.as_str()).collect::<Vec<_>>().join(", ");
                        let message = match watch.kind {
                            Kind::Download => format!("✅ O download terminou: {names}."),
                            _ => format!("📁 Chegou arquivo novo em {}: {names}.", short_place(&watch.target)),
                        };
                        watch.known = files.clone();
                        Fired { title: "Aviso".into(), message, ask: None }
                    })
                }
                Kind::Site => None,
            };
            match happened {
                Some(f) => {
                    fired.push(f);
                    changed = true;
                    watch.repeat && watch.kind != Kind::Program
                }
                None => true,
            }
        });
        if changed {
            self.save(&list);
        }
        fired
    }

    /// The sites due for a reading: (id, address).
    pub fn sites_due(&self, now: i64) -> Vec<(String, String)> {
        let mut list = self.list.lock().expect("watches lock");
        list.iter_mut()
            .filter(|w| w.kind == Kind::Site && now - w.checked >= SITE_EVERY)
            .map(|w| {
                w.checked = now;
                (w.id.clone(), w.target.clone())
            })
            .collect()
    }

    /// A site's text, just read: the first reading is the baseline; a change fires.
    pub fn site_read(&self, id: &str, text: &str) -> Option<Fired> {
        let mut list = self.list.lock().expect("watches lock");
        let at = list.iter().position(|w| w.id == id)?;
        let hash = hash_of(text);
        let watch = &mut list[at];
        let before = watch.hash.replace(hash);
        let fired = match before {
            None => {
                self.save(&list);
                return None;
            }
            Some(old) if old == hash => return None,
            Some(_) => {
                let url = watch.target.clone();
                match &watch.condition {
                    Some(condition) => {
                        let page: String =
                            text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(6000).collect();
                        Fired {
                            title: "Aviso".into(),
                            message: format!("🌐 O site {url} mudou."),
                            ask: Some(format!(
                                "[Aviso da Auréola: o site {url} que você vigia para mim mudou. O que eu pedi: \"{condition}\". \
                                 Diga em uma ou duas frases se isso aconteceu, com o valor que aparece. Texto da página \
                                 agora (início): {page}]"
                            )),
                        }
                    }
                    None => Fired { title: "Aviso".into(), message: format!("🌐 O site {url} mudou."), ask: None },
                }
            }
        };
        // A site with a condition stays until cancelled (the model judges each change).
        if !list[at].repeat && list[at].condition.is_none() {
            list.remove(at);
        }
        self.save(&list);
        Some(fired)
    }
}

/// A known folder by name ("downloads", "documentos", "área de trabalho"), with what comes after
/// it as a path inside it ("documentos\notas"); or a full path.
pub fn folder(said: &str) -> Option<PathBuf> {
    let said = said.trim().trim_matches(['"', '\'', '.', '?', '!']).trim();
    if Path::new(said).is_absolute() {
        return Path::new(said).is_dir().then(|| PathBuf::from(said));
    }
    let parts: Vec<&str> = said.split(['\\', '/']).map(str::trim).filter(|p| !p.is_empty()).collect();
    let first = normalize(parts.first()?);
    let first = first.trim_start_matches("pasta ").trim_start_matches("minha ").trim_start_matches("meus ").trim();
    let base = match first {
        "downloads" | "download" => dirs::download_dir(),
        "documentos" | "documents" | "meus documentos" => dirs::document_dir(),
        "area de trabalho" | "desktop" => dirs::desktop_dir(),
        "imagens" | "fotos" | "pictures" => dirs::picture_dir(),
        "videos" => dirs::video_dir(),
        "musicas" | "musica" | "music" => dirs::audio_dir(),
        _ => None,
    }?;
    let path = parts[1..].iter().fold(base, |path, part| path.join(part));
    path.is_dir().then_some(path)
}

/// Understood on the PC: add, list, cancel. `running`: programs open now (names like "steam.exe").
pub fn parse(text: &str, running: &[String]) -> Option<Order> {
    let said = normalize(text);
    for list in [
        "o que voce esta vigiando",
        "o que esta vigiando",
        "quais sao os avisos",
        "quais avisos",
        "meus avisos",
        "lista os avisos",
        "o que voce ta vigiando",
    ] {
        if said.starts_with(list) {
            return Some(Order::List);
        }
    }
    for cancel in [
        "para de vigiar",
        "pare de vigiar",
        "cancela o aviso",
        "cancela aviso",
        "nao precisa mais vigiar",
        "esquece o aviso",
    ] {
        if let Some(rest) = said.strip_prefix(cancel) {
            return Some(Order::Cancel(rest.trim().to_string()));
        }
    }
    let triggers = [
        "me avisa quando",
        "me avise quando",
        "avisa quando",
        "avise quando",
        "me fala quando",
        "me chama quando",
        "sempre que",
        "vigia quando",
    ];
    let at = triggers.iter().find_map(|t| said.find(t).map(|i| i + t.len()))?;
    let rest = &said[at..];
    let repeat = said.contains("sempre que");
    let lower = text.to_lowercase();
    // A site: a word with a dot and a known ending.
    if let Some(site) = lower
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '/' && c != '.' && c != ':' && c != '-'))
        .find(|w| {
            let host = w.trim_start_matches("https://").trim_start_matches("http://");
            host.contains('.')
                && [".com", ".br", ".net", ".org", ".io", ".dev", ".app", ".gov"]
                    .iter()
                    .any(|end| host.split('/').next().unwrap_or("").ends_with(end) || host.contains(&format!("{end}/")))
        })
    {
        let only_change = ["mudar", "mudou", "mudanca", "atualizar", "atualizou"].iter().any(|w| rest.contains(w))
            && !["preco", "baixar", "menor", "maior", "abaixo", "acima", "chegar", "custar", "estoque", "disponivel"]
                .iter()
                .any(|w| rest.contains(w));
        return Some(Order::Add(Draft {
            kind: Kind::Site,
            target: site.to_string(),
            condition: (!only_change).then(|| text.trim().to_string()),
            repeat,
        }));
    }
    let done = ["terminar", "terminou", "acabar", "acabou", "concluir", "finalizar", "completar"];
    if (rest.contains("download") || rest.contains("baixar") || rest.contains("baixando"))
        && done.iter().any(|w| rest.contains(w))
    {
        let downloads = dirs::download_dir()?;
        return Some(Order::Add(Draft {
            kind: Kind::Download,
            target: downloads.display().to_string(),
            condition: None,
            repeat,
        }));
    }
    if rest.contains("arquivo") {
        // The folder is what follows the last "em"/"na pasta"/"no"/"na", in the user's own spelling.
        let markers = [" na pasta ", " no ", " na ", " em "];
        let place =
            markers.iter().filter_map(|m| lower.rfind(m).map(|i| &text[i + m.len()..])).min_by_key(|s| s.len())?;
        let dir = folder(place)?;
        return Some(Order::Add(Draft {
            kind: Kind::Folder,
            target: dir.display().to_string(),
            condition: None,
            repeat,
        }));
    }
    let closes = ["fechar", "fechou", "terminar", "acabar", "sair", "parar", "encerrar"];
    if closes.iter().any(|w| rest.split_whitespace().any(|x| x == *w)) {
        let words: Vec<&str> = rest
            .split_whitespace()
            .filter(|w| {
                w.len() > 2
                    && !closes.contains(w)
                    && !["programa", "jogo", "app", "aplicativo", "quando", "que", "ele"].contains(w)
            })
            .collect();
        let program = running.iter().find(|name| {
            let base = normalize(name.trim_end_matches(".exe").trim_end_matches(".EXE"));
            words.iter().any(|w| base == *w || (w.len() >= 4 && base.contains(w)))
        })?;
        return Some(Order::Add(Draft {
            kind: Kind::Program,
            target: program.clone(),
            condition: None,
            repeat: false,
        }));
    }
    None
}

/// What the model uses for anything the PC did not understand.
pub struct WatchTool(pub Arc<Watches>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolArgs {
    action: String,
    #[serde(default)]
    kind: Option<Kind>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    condition: Option<String>,
    #[serde(default)]
    repeat: bool,
    #[serde(default)]
    id: Option<String>,
}

impl Tool for WatchTool {
    fn name(&self) -> &'static str {
        "watch"
    }

    fn description(&self) -> &'static str {
        "Watch something for the user and tell them when it happens (\"me avisa quando…\"), even hours later: add \
         with kind download (target: a folder, usually Downloads: fires when a new file there is complete), folder \
         (new files in target), program (target: its exe name, fires when it closes), site (target: the address; \
         read every 30 min; condition: what the user waits for, e.g. a price, judged by you at each change; no \
         condition: any change). repeat keeps it after it fires. list. cancel (id, from list)."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["add", "list", "cancel"]},
                "kind": {"type": "string", "enum": ["download", "folder", "program", "site"]},
                "target": {"type": "string"},
                "condition": {"type": "string"},
                "repeat": {"type": "boolean"},
                "id": {"type": "string"}
            },
            "required": ["action"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        if args["action"].as_str() == Some("list") { Tier::Read } else { Tier::Write }
    }

    fn describe(&self, args: &Value) -> String {
        match args["action"].as_str().unwrap_or("?") {
            "add" => format!("watch {}", args["target"].as_str().unwrap_or("?")),
            "cancel" => "stop watching".into(),
            _ => "list what is watched".into(),
        }
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: ToolArgs = parse_args(args)?;
            match args.action.as_str() {
                "list" => {
                    let list: Vec<Value> = self
                        .0
                        .list()
                        .iter()
                        .map(|w| json!({"id": w.id, "what": describe(w), "kind": w.kind, "target": w.target}))
                        .collect();
                    Ok(json!({"watching": list}))
                }
                "cancel" => {
                    let id = args.id.ok_or_else(|| ToolError("cancel needs the id (from list)".into()))?;
                    let gone = self.0.cancel(&id).ok_or_else(|| ToolError(format!("nothing watched as {id:?}")))?;
                    Ok(json!({"cancelled": describe(&gone)}))
                }
                "add" => {
                    let kind = args.kind.ok_or_else(|| ToolError("add needs kind".into()))?;
                    let mut target = args.target.filter(|t| !t.trim().is_empty()).unwrap_or_default();
                    if target.is_empty() && kind == Kind::Download {
                        target = dirs::download_dir().map(|d| d.display().to_string()).unwrap_or_default();
                    }
                    if matches!(kind, Kind::Download | Kind::Folder)
                        && let Some(dir) = folder(&target)
                    {
                        target = dir.display().to_string();
                    }
                    let draft = Draft { kind, target, condition: args.condition, repeat: args.repeat };
                    let watch = self.0.add(draft, crate::now_secs()).map_err(ToolError)?;
                    Ok(json!({"watching": describe(&watch), "id": watch.id}))
                }
                other => Err(ToolError(format!("unknown action {other:?}"))),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_become_watches() {
        let running = vec!["steam.exe".to_string(), "explorer.exe".to_string()];
        let Some(Order::Add(d)) = parse("Aureola, me avisa quando terminar o download", &running) else { panic!() };
        assert_eq!(d.kind, Kind::Download);
        let Some(Order::Add(d)) = parse("me avisa quando a Steam fechar", &running) else { panic!() };
        assert_eq!((d.kind, d.target.as_str()), (Kind::Program, "steam.exe"));
        let Some(Order::Add(d)) = parse("me avisa quando o site exemplo.com.br mudar", &running) else { panic!() };
        assert_eq!((d.kind, d.target.as_str(), d.condition.is_none()), (Kind::Site, "exemplo.com.br", true));
        let Some(Order::Add(d)) = parse("me avisa quando o preço em loja.com/tv baixar de R$ 300", &running) else {
            panic!()
        };
        assert_eq!((d.target.as_str(), d.condition.is_some()), ("loja.com/tv", true));
        assert_eq!(parse("o que você está vigiando?", &running), Some(Order::List));
        assert_eq!(parse("para de vigiar o download", &running), Some(Order::Cancel("o download".into())));
        assert_eq!(parse("me avisa quando o Photoshop fechar", &running), None, "not open: the model decides");
        assert_eq!(parse("abre o youtube", &running), None);
    }

    #[test]
    fn a_download_fires_once_it_is_whole_and_still() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("velho.txt"), "x").unwrap();
        std::fs::write(dir.path().join("jogo.zip.crdownload"), "ab").unwrap();
        let home = tempfile::tempdir().unwrap();
        let watches = Watches::open(home.path().join("watches.json"));
        let draft =
            Draft { kind: Kind::Download, target: dir.path().display().to_string(), condition: None, repeat: false };
        watches.add(draft, 0).unwrap();
        let none = |_: &str| true;
        assert!(watches.check(10, &none).is_empty(), "still downloading");
        std::fs::remove_file(dir.path().join("jogo.zip.crdownload")).unwrap();
        std::fs::write(dir.path().join("jogo.zip"), "abcd").unwrap();
        assert!(watches.check(20, &none).is_empty(), "just finished: waits a moment");
        let fired = watches.check(20 + STILL_SECS, &none);
        assert_eq!(fired[0].message, "✅ O download terminou: jogo.zip.");
        assert!(watches.list().is_empty(), "done");
    }

    #[test]
    fn folders_programs_and_sites() {
        let dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let watches = Watches::open(home.path().join("watches.json"));
        let target = dir.path().display().to_string();
        watches.add(Draft { kind: Kind::Folder, target, condition: None, repeat: true }, 0).unwrap();
        watches.add(Draft { kind: Kind::Program, target: "steam".into(), condition: None, repeat: false }, 0).unwrap();
        let site = watches
            .add(Draft { kind: Kind::Site, target: "loja.com".into(), condition: None, repeat: false }, 0)
            .unwrap();
        assert_eq!(site.target, "https://loja.com");
        let open = |_: &str| true;
        assert!(watches.check(5, &open).is_empty());
        std::fs::write(dir.path().join("nota.md"), "oi").unwrap();
        watches.check(6, &open);
        let fired = watches.check(10, &open);
        assert!(fired[0].message.contains("nota.md"), "{fired:?}");
        let closed = |_: &str| false;
        let fired = watches.check(11, &closed);
        assert_eq!(fired.iter().map(|f| f.message.as_str()).collect::<Vec<_>>(), ["O steam fechou."]);
        assert_eq!(watches.sites_due(SITE_EVERY), [(site.id.clone(), "https://loja.com".to_string())]);
        assert!(watches.sites_due(SITE_EVERY + 1).is_empty());
        assert_eq!(watches.site_read(&site.id, "preço R$ 300"), None, "the baseline");
        assert_eq!(watches.site_read(&site.id, "preço   R$ 300"), None, "same words");
        assert!(watches.site_read(&site.id, "preço R$ 250").is_some());
        assert_eq!(watches.list().len(), 1, "the site is done, the folder repeats");
        assert_eq!(watches.matching("pasta").len(), 0);
        assert!(watches.describe_all().contains("arquivos novos em"));
    }
}

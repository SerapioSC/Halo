//! Aureola's hands on the phone: the Android app (apps/android) keeps a connection to the PC, and the
//! brain's `phone_*` tools send it orders through it (read and clear notifications, files, the
//! flashlight, the volume, open an app, ring it, lock it) and move files both ways.
//!
//! The connection is a WebSocket at `/api/link` (the phone's secret, like the app's). Orders go
//! as `{"id", "cmd", "args"}` and come back as `{"id", "ok", "result" | "error"}`. A file goes
//! through a one-time address (`/api/link/blob/{id}`) that the order names.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aureola_tools::{BoxFuture, Tier, Tool, ToolCx, ToolError, ToolResult};
use axum::extract::ws::{Message, WebSocket};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

/// The longest file moved either way.
pub const MAX_FILE: usize = 512 * 1024 * 1024;
/// Waits this long for the phone to answer an order (files get longer).
const ANSWER_IN: Duration = Duration::from_secs(40);
const FILE_IN: Duration = Duration::from_secs(15 * 60);

type Answer = Result<Value, String>;

/// A file on its way: to the phone (served from here), or from it (written here).
enum Blob {
    ToPhone(PathBuf),
    FromPhone(PathBuf),
}

#[derive(Default)]
struct Inner {
    /// The phone connected now (its connection number, and where its orders go).
    phone: Option<(u64, mpsc::UnboundedSender<String>)>,
    /// What the phone said about itself when it connected.
    hello: Value,
    waiting: HashMap<u64, oneshot::Sender<Answer>>,
    blobs: HashMap<String, Blob>,
    /// The phone's screen as last read: its app, and each element's words by id (to tell a
    /// "send" tap in a chat app, which always asks).
    screen: (String, HashMap<u64, String>),
}

/// The link to the phone, shared by the server (which holds the connection) and the brain's tools.
#[derive(Default)]
pub struct Link {
    inner: Mutex<Inner>,
    next: AtomicU64,
}

impl Link {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn connected(&self) -> bool {
        self.lock().phone.is_some()
    }

    /// Sends one order and waits for its answer.
    async fn call(&self, cmd: &str, args: Value, wait: Duration) -> Answer {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel();
        {
            let mut inner = self.lock();
            let Some((_, phone)) = &inner.phone else {
                return Err(NOT_CONNECTED.into());
            };
            let order = json!({ "id": id, "cmd": cmd, "args": args }).to_string();
            if phone.send(order).is_err() {
                return Err(NOT_CONNECTED.into());
            }
            inner.waiting.insert(id, tx);
        }
        match tokio::time::timeout(wait, rx).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err("o celular desconectou no meio do pedido".into()),
            Err(_) => {
                self.lock().waiting.remove(&id);
                Err("o celular não respondeu a tempo (ele pode estar sem internet ou com o app fechado pelo sistema)"
                    .into())
            }
        }
    }

    /// Holds the phone's connection until it ends; a newer one takes the place of an older one.
    pub async fn attach(self: Arc<Self>, mut socket: WebSocket) {
        let number = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, mut orders) = mpsc::unbounded_channel();
        self.lock().phone = Some((number, tx));
        tracing::info!("phone: the phone app is connected");
        let mut ping = tokio::time::interval(Duration::from_secs(25));
        loop {
            tokio::select! {
                order = orders.recv() => match order {
                    Some(text) => if socket.send(Message::Text(text.into())).await.is_err() { break },
                    None => break,
                },
                _ = ping.tick() => if socket.send(Message::Ping(Vec::new().into())).await.is_err() { break },
                incoming = socket.recv() => match incoming {
                    Some(Ok(Message::Text(text))) => self.heard(&text),
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                },
            }
        }
        let mut inner = self.lock();
        if inner.phone.as_ref().is_some_and(|(n, _)| *n == number) {
            inner.phone = None;
            // Nothing will answer these now.
            inner.waiting.clear();
            tracing::info!("phone: the phone app disconnected");
        }
    }

    fn heard(&self, text: &str) {
        let Ok(said) = serde_json::from_str::<Value>(text) else { return };
        if said.get("hello").is_some() {
            self.lock().hello = said["hello"].clone();
            return;
        }
        let Some(id) = said["id"].as_u64() else { return };
        let answer = if said["ok"].as_bool() == Some(true) {
            Ok(said["result"].clone())
        } else {
            Err(said["error"].as_str().unwrap_or("o celular não conseguiu").to_string())
        };
        if let Some(waiter) = self.lock().waiting.remove(&id) {
            let _ = waiter.send(answer);
        }
    }

    /// Keeps what a screen answer showed.
    fn saw(&self, answer: &Value) {
        let Some(elements) = answer["elements"].as_array() else { return };
        let labels = elements
            .iter()
            .filter_map(|e| {
                let words =
                    format!("{} {}", e["text"].as_str().unwrap_or_default(), e["desc"].as_str().unwrap_or_default());
                Some((e["id"].as_u64()?, words.trim().to_string()))
            })
            .collect();
        self.lock().screen = (answer["package"].as_str().unwrap_or_default().to_string(), labels);
    }

    /// Whether tapping this element (from the last read) would send something in a chat app.
    fn would_send(&self, id: Option<u64>) -> bool {
        let inner = self.lock();
        let (package, labels) = &inner.screen;
        let chat = CHAT_APPS.iter().any(|app| package.contains(app));
        chat && id.and_then(|id| labels.get(&id)).is_some_and(|label| aureola_tools::safety::looks_like_send(label))
    }

    fn blob(&self, blob: Blob) -> String {
        let id = super::secret(16);
        self.lock().blobs.insert(id.clone(), blob);
        id
    }

    /// The file the phone fetches with this id (once).
    pub fn take_outgoing(&self, id: &str) -> Option<PathBuf> {
        let mut inner = self.lock();
        match inner.blobs.get(id) {
            Some(Blob::ToPhone(path)) => {
                let path = path.clone();
                inner.blobs.remove(id);
                Some(path)
            }
            _ => None,
        }
    }

    /// Where the file the phone sends with this id goes (once).
    pub fn take_incoming(&self, id: &str) -> Option<PathBuf> {
        let mut inner = self.lock();
        match inner.blobs.get(id) {
            Some(Blob::FromPhone(path)) => {
                let path = path.clone();
                inner.blobs.remove(id);
                Some(path)
            }
            _ => None,
        }
    }

    fn forget(&self, id: &str) {
        self.lock().blobs.remove(id);
    }
}

/// Apps where a tap can send a message in the user's name (Android packages).
const CHAT_APPS: [&str; 14] = [
    "whatsapp",
    "instagram",
    "telegram",
    "orca",
    "messenger",
    "signal",
    "discord",
    "android.gm",
    "messaging",
    "mms",
    "twitter",
    "com.x.",
    "linkedin",
    "tiktok",
];

const NOT_CONNECTED: &str = "o celular não está conectado: o app Aureola precisa estar instalado no celular, conectado \
                             ao PC (tela \"Controle do celular\") e com a bateria sem restrições";

/// The brain's tools for the phone.
pub fn tools(link: &Arc<Link>) -> Vec<Arc<dyn Tool>> {
    [Kind::Status, Kind::Notifications, Kind::Files, Kind::SendFile, Kind::GetFile, Kind::Control, Kind::Screen]
        .into_iter()
        .map(|kind| Arc::new(PhoneTool { kind, link: link.clone() }) as Arc<dyn Tool>)
        .collect()
}

#[derive(Clone, Copy)]
enum Kind {
    Status,
    Notifications,
    Files,
    SendFile,
    GetFile,
    Control,
    Screen,
}

struct PhoneTool {
    kind: Kind,
    link: Arc<Link>,
}

impl Tool for PhoneTool {
    fn name(&self) -> &'static str {
        match self.kind {
            Kind::Status => "phone_status",
            Kind::Notifications => "phone_notifications",
            Kind::Files => "phone_files",
            Kind::SendFile => "phone_send_file",
            Kind::GetFile => "phone_get_file",
            Kind::Control => "phone_control",
            Kind::Screen => "phone_screen",
        }
    }

    fn description(&self) -> &'static str {
        match self.kind {
            Kind::Status => {
                "The user's Android phone (through the Aureola app on it): whether it is connected, battery, \
                 storage, model, and which permissions the app has. Call it first when a phone tool fails."
            }
            Kind::Notifications => {
                "The notifications on the user's phone. list: every notification shown now (app, title, text, \
                 time, key). clear: remove some (keys from list), every one of an app (app: its package or name), or \
                 all (all: true). They may hold private codes: say only what the user asked for."
            }
            Kind::Files => {
                "Files on the user's phone (its shared storage; paths are relative to it, like DCIM/Camera or \
                 Download). list: a folder (newest first). find: by name (query), kind (image, video, audio, \
                 document) and age (since_hours), newest first; with no path, the whole phone. copy, move, rename \
                 (to: the new path or name), mkdir, delete (for good; the user confirms)."
            }
            Kind::SendFile => {
                "Sends a file from this PC to the user's phone (path on the PC). It lands in the phone's \
                 Download/Aureola folder, or Pictures/Aureola for images and videos (they show in the gallery), or in \
                 folder (a phone path) if given."
            }
            Kind::GetFile => {
                "Brings a file from the user's phone to this PC (path on the phone, from phone_files). It goes \
                 to Downloads\\Aureola (celular) in the user's profile, or to the PC folder `to`. Answers the PC path."
            }
            Kind::Control => {
                "Controls the user's phone. torch (on: true/false). volume (stream: media, ring, alarm or \
                 notification; level 0-100; without level, says it). ringer (mode: normal, vibrate, silent). apps \
                 (query: part of a name): installed apps. open_app (app: its name or package). alarm (hour, minute, \
                 label, days: 1=Sunday…7=Saturday for a repeating one) in the clock app. timer (seconds, label). ring \
                 (seconds, default 30): rings loud even when silent, to find it; stop_ring. lock: locks the screen. \
                 The phone cannot be turned off or on from here."
            }
            Kind::Screen => {
                "Uses the user's phone like a person: sees the screen and taps, types and scrolls, in any app. read: \
                 the app shown and its elements (id, text, description, kind, where); every other action answers the \
                 screen after it too. tap or long_press (id from the last read, or x and y). type (text; into the \
                 field id, else the focused one; replaces what is there). scroll (direction up, down, left, right; \
                 id of a list, optional). swipe (x1, y1, x2, y2). key (back, home, recents, notifications, \
                 quick_settings, lock). open (url: opens a link in its app, like a YouTube search \
                 https://www.youtube.com/results?search_query=... or https://wa.me/<number>). Open apps with \
                 phone_control open_app. Read again after anything changes; ids change with the screen. Sending a \
                 message, a post or a comment always needs the user's yes (Aureola asks)."
            }
        }
    }

    fn schema(&self) -> Value {
        match self.kind {
            Kind::Status => json!({ "type": "object", "properties": {} }),
            Kind::Notifications => json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "clear"] },
                    "keys": { "type": "array", "items": { "type": "string" } },
                    "app": { "type": "string" },
                    "all": { "type": "boolean" }
                },
                "required": ["action"]
            }),
            Kind::Files => json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "find", "copy", "move", "rename", "mkdir", "delete"] },
                    "path": { "type": "string" },
                    "to": { "type": "string" },
                    "query": { "type": "string" },
                    "kind": { "type": "string", "enum": ["image", "video", "audio", "document", "any"] },
                    "since_hours": { "type": "number" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
                },
                "required": ["action"]
            }),
            Kind::SendFile => json!({
                "type": "object",
                "properties": { "path": { "type": "string" }, "folder": { "type": "string" } },
                "required": ["path"]
            }),
            Kind::GetFile => json!({
                "type": "object",
                "properties": { "path": { "type": "string" }, "to": { "type": "string" } },
                "required": ["path"]
            }),
            Kind::Control => json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["torch", "volume", "ringer", "apps", "open_app", "alarm", "timer", "ring", "stop_ring", "lock"] },
                    "hour": { "type": "integer", "minimum": 0, "maximum": 23 },
                    "minute": { "type": "integer", "minimum": 0, "maximum": 59 },
                    "label": { "type": "string" },
                    "days": { "type": "array", "items": { "type": "integer", "minimum": 1, "maximum": 7 } },
                    "on": { "type": "boolean" },
                    "stream": { "type": "string", "enum": ["media", "ring", "alarm", "notification"] },
                    "level": { "type": "integer", "minimum": 0, "maximum": 100 },
                    "mode": { "type": "string", "enum": ["normal", "vibrate", "silent"] },
                    "query": { "type": "string" },
                    "app": { "type": "string" },
                    "seconds": { "type": "integer", "minimum": 1, "maximum": 86400 }
                },
                "required": ["action"]
            }),
            Kind::Screen => json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["read", "tap", "long_press", "type", "scroll", "swipe", "key", "open"] },
                    "id": { "type": "integer" },
                    "x": { "type": "integer" }, "y": { "type": "integer" },
                    "x1": { "type": "integer" }, "y1": { "type": "integer" },
                    "x2": { "type": "integer" }, "y2": { "type": "integer" },
                    "text": { "type": "string" },
                    "direction": { "type": "string", "enum": ["up", "down", "left", "right"] },
                    "key": { "type": "string", "enum": ["back", "home", "recents", "notifications", "quick_settings", "lock"] },
                    "url": { "type": "string" }
                },
                "required": ["action"]
            }),
        }
    }

    fn tier(&self, args: &Value) -> Tier {
        let action = args["action"].as_str().unwrap_or_default();
        match self.kind {
            Kind::Status => Tier::Read,
            Kind::Notifications if action == "list" => Tier::Read,
            Kind::Notifications => Tier::Write,
            Kind::Files => match action {
                "list" | "find" => Tier::Read,
                // Promised to the user: deleting on the phone always asks.
                "delete" => Tier::Message,
                _ => Tier::Write,
            },
            Kind::SendFile | Kind::GetFile => Tier::Write,
            Kind::Control => match action {
                "apps" => Tier::Read,
                "volume" if args["level"].is_null() => Tier::Read,
                "lock" => Tier::Danger,
                _ => Tier::Write,
            },
            Kind::Screen => match action {
                "read" => Tier::Read,
                "tap" | "long_press" if self.link.would_send(args["id"].as_u64()) => Tier::Message,
                _ => Tier::Write,
            },
        }
    }

    fn describe(&self, args: &Value) -> String {
        let s = |key: &str| args[key].as_str().unwrap_or_default().to_string();
        match self.kind {
            Kind::Status => "ver o celular".into(),
            Kind::Notifications if s("action") == "list" => "ler as notificações do celular".into(),
            Kind::Notifications => "limpar notificações do celular".into(),
            Kind::Files => match s("action").as_str() {
                "delete" => format!("apagar {} do celular", s("path")),
                "find" => "procurar arquivos no celular".into(),
                action => format!("{action} {} no celular", s("path")).trim().to_string(),
            },
            Kind::SendFile => format!("mandar {} para o celular", s("path")),
            Kind::GetFile => format!("trazer {} do celular", s("path")),
            Kind::Control => match s("action").as_str() {
                "lock" => "bloquear a tela do celular".into(),
                "ring" => "fazer o celular tocar".into(),
                "open_app" => format!("abrir {} no celular", s("app")),
                "alarm" => format!(
                    "pôr um alarme às {:02}:{:02} no celular",
                    args["hour"].as_u64().unwrap_or(0),
                    args["minute"].as_u64().unwrap_or(0)
                ),
                action => format!("celular: {action}"),
            },
            Kind::Screen => {
                let label = args["id"].as_u64().and_then(|id| self.link.lock().screen.1.get(&id).cloned());
                match (s("action").as_str(), label) {
                    ("read", _) => "olhar a tela do celular".into(),
                    ("tap", Some(label)) => format!("tocar em \"{label}\" no celular"),
                    ("type", _) => format!("digitar \"{}\" no celular", s("text")),
                    ("open", _) => format!("abrir {} no celular", s("url")),
                    (action, _) => format!("celular: {action}"),
                }
            }
        }
    }

    fn run(&self, args: Value, cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let link = &self.link;
            let fail = |e: String| ToolError(e);
            match self.kind {
                Kind::Status => {
                    if !link.connected() {
                        return Ok(json!({ "connected": false, "why": NOT_CONNECTED }));
                    }
                    let mut status = link.call("status", json!({}), ANSWER_IN).await.map_err(fail)?;
                    status["connected"] = json!(true);
                    Ok(status)
                }
                Kind::Notifications => link.call("notifications", args, ANSWER_IN).await.map_err(fail),
                Kind::Files => link.call("files", args, ANSWER_IN).await.map_err(fail),
                Kind::Control => link.call("control", args, ANSWER_IN).await.map_err(fail),
                Kind::Screen => {
                    let answer = link.call("screen", args, ANSWER_IN).await.map_err(fail)?;
                    link.saw(&answer);
                    Ok(answer)
                }
                Kind::SendFile => {
                    let path = resolve(&cx.home, args["path"].as_str().unwrap_or_default());
                    let meta =
                        tokio::fs::metadata(&path).await.map_err(|e| ToolError(format!("{}: {e}", path.display())))?;
                    if !meta.is_file() {
                        return Err(ToolError(format!("{} is not a file", path.display())));
                    }
                    if meta.len() as usize > MAX_FILE {
                        return Err(ToolError("the file is too big for the phone link (512 MB at most)".into()));
                    }
                    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    let id = link.blob(Blob::ToPhone(path.clone()));
                    let order = json!({ "id": id, "name": name, "size": meta.len(), "folder": args["folder"] });
                    let answer = link.call("receive", order, FILE_IN).await;
                    link.forget(&id);
                    answer.map_err(fail)
                }
                Kind::GetFile => {
                    let wanted = args["path"].as_str().unwrap_or_default().to_string();
                    let name = Path::new(&wanted.replace('\\', "/"))
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .filter(|n| !n.is_empty())
                        .ok_or_else(|| ToolError("path must name a file on the phone".into()))?;
                    let folder = match args["to"].as_str() {
                        Some(to) if !to.trim().is_empty() => resolve(&cx.home, to),
                        _ => cx.home.join("Downloads").join("Aureola (celular)"),
                    };
                    tokio::fs::create_dir_all(&folder).await?;
                    let target = free_name(&folder, &name);
                    let id = link.blob(Blob::FromPhone(target.clone()));
                    let answer = link.call("send", json!({ "id": id, "path": wanted }), FILE_IN).await;
                    link.forget(&id);
                    let mut answer = answer.map_err(fail)?;
                    if !target.exists() {
                        return Err(ToolError("the phone said it sent the file, but nothing arrived".into()));
                    }
                    answer["saved_to"] = json!(target.display().to_string());
                    Ok(answer)
                }
            }
        })
    }
}

fn resolve(home: &Path, path: &str) -> PathBuf {
    let path = Path::new(path.trim());
    if path.is_absolute() { path.to_path_buf() } else { home.join(path) }
}

/// `name`, or `name (2)`… when that is taken.
fn free_name(folder: &Path, name: &str) -> PathBuf {
    let first = folder.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), format!(".{ext}")),
        _ => (name.to_string(), String::new()),
    };
    (2..).map(|n| folder.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).unwrap_or(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn orders_fail_plainly_without_a_phone() {
        let link = Link::new();
        let error = link.call("status", json!({}), Duration::from_millis(50)).await.unwrap_err();
        assert!(error.contains("não está conectado"));
    }

    #[tokio::test]
    async fn answers_reach_the_order_that_asked() {
        let link = Link::new();
        let (tx, mut orders) = mpsc::unbounded_channel();
        link.lock().phone = Some((1, tx));
        let phone = link.clone();
        tokio::spawn(async move {
            let order: Value = serde_json::from_str(&orders.recv().await.unwrap()).unwrap();
            assert_eq!(order["cmd"], "control");
            phone.heard(&json!({ "id": order["id"], "ok": true, "result": { "torch": true } }).to_string());
        });
        let answer = link.call("control", json!({ "action": "torch", "on": true }), ANSWER_IN).await.unwrap();
        assert_eq!(answer["torch"], true);
    }

    #[test]
    fn blobs_are_taken_once_and_only_their_way() {
        let link = Link::new();
        let out = link.blob(Blob::ToPhone(PathBuf::from("a.txt")));
        assert!(link.take_incoming(&out).is_none(), "a file to the phone can't be written to");
        assert_eq!(link.take_outgoing(&out), Some(PathBuf::from("a.txt")));
        assert_eq!(link.take_outgoing(&out), None);
    }

    #[test]
    fn deleting_on_the_phone_always_asks() {
        let tool = PhoneTool { kind: Kind::Files, link: Link::new() };
        assert_eq!(tool.tier(&json!({ "action": "delete", "path": "x" })), Tier::Message);
        assert_eq!(tool.tier(&json!({ "action": "find" })), Tier::Read);
    }

    #[test]
    fn sending_in_a_chat_app_always_asks() {
        let link = Link::new();
        let tool = PhoneTool { kind: Kind::Screen, link: link.clone() };
        link.saw(&json!({ "package": "com.whatsapp", "elements": [
            { "id": 3, "text": "", "desc": "Enviar" },
            { "id": 4, "text": "Amor ❤️", "desc": "" }
        ]}));
        assert_eq!(tool.tier(&json!({ "action": "tap", "id": 3 })), Tier::Message);
        assert_eq!(tool.tier(&json!({ "action": "tap", "id": 4 })), Tier::Write, "opening the chat is fine");
        assert_eq!(tool.tier(&json!({ "action": "read" })), Tier::Read);
        link.saw(&json!({ "package": "com.google.android.youtube", "elements": [{ "id": 3, "text": "Enviar" }] }));
        assert_eq!(tool.tier(&json!({ "action": "tap", "id": 3 })), Tier::Write, "not a chat app");
    }

    #[test]
    fn a_taken_name_gets_a_number() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("foto.jpg"), b"x").unwrap();
        assert_eq!(free_name(dir.path(), "foto.jpg"), dir.path().join("foto (2).jpg"));
        assert_eq!(free_name(dir.path(), "nova.jpg"), dir.path().join("nova.jpg"));
    }
}

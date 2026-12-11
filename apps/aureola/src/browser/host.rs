//! The bridge between the brain's tools and the page. WebView2 lives on the window's thread; the
//! tools run on the brain's runtime. A tool sends a [`Job`], wakes the window, and waits for the
//! answer.
//!
//! A [`Host`] acts in the current tab, or, pinned with [`Host::in_tab`], always in one tab: a
//! research helper's own tab in the background.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use aureola_tools::ToolError;
use eframe::egui;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::window;

/// The page's answer: JSON text, or what went wrong.
pub type Reply = oneshot::Sender<Result<String, String>>;

/// What the page is asked to do, on the window's thread.
pub enum Op {
    /// Opens an address in the tab; answers once it loaded.
    Open(String),
    /// Opens an address in a new tab, which becomes the current one; answers once it loaded.
    NewTab(String),
    /// Opens a tab in the background for a research helper; answers `{"tab": id}` at once.
    HelperTab,
    /// Lists the tabs.
    Tabs,
    /// Makes a tab the current one.
    SelectTab(u32),
    /// Closes a tab.
    CloseTab(u32),
    /// Runs JavaScript in the tab; answers with its result as JSON.
    Eval(String),
    /// Like `Eval`, for a script that acts on the page (a click): it counts as Aureola acting there.
    Act(String),
    /// A DevTools Protocol command (real mouse and keyboard input); answers with its result as JSON.
    Cdp { method: &'static str, params: String },
    /// Goes back one page; answers once it loaded.
    Back,
}

impl Op {
    /// Whether the panel opens for it: everything but reading happens where you can see it.
    pub fn shows(&self) -> bool {
        !matches!(self, Self::Eval(_) | Self::Tabs)
    }
}

pub struct Job {
    pub op: Op,
    /// The tab it is for; `None`: the current one.
    pub tab: Option<u32>,
    pub reply: Reply,
}

/// Where the page is.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Page {
    pub url: String,
    pub title: String,
}

/// A file Aureola's browser downloaded (or refused to) while Aureola was acting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
    pub id: u64,
    pub tab: u32,
    pub file: String,
    /// Where it is saved (empty when blocked).
    pub path: String,
    pub url: String,
    pub state: DownloadState,
    pub bytes: u64,
    pub total: Option<u64>,
    /// Already told to the agent in an action's result.
    pub reported: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadState {
    Downloading,
    Done,
    Failed,
    /// A program or script Aureola started to download: cancelled.
    Blocked,
}

impl Download {
    pub fn to_json(&self) -> Value {
        let mut value = json!({ "file": self.file, "from": self.url });
        match self.state {
            DownloadState::Blocked => {
                value["state"] = json!("blocked");
                value["note"] = json!(
                    "programs and scripts are not downloaded when Aureola starts the download; tell the user, who can \
                     download it themselves in the panel if they trust it"
                );
            }
            state => {
                value["state"] = json!(match state {
                    DownloadState::Downloading => "downloading",
                    DownloadState::Done => "done",
                    _ => "failed",
                });
                value["saved_to"] = json!(self.path);
                value["bytes"] = json!(self.bytes);
                if let Some(total) = self.total {
                    value["total_bytes"] = json!(total);
                }
            }
        }
        value
    }
}

/// The tools' handle on the browser. Cheap to clone; usable from any thread.
#[derive(Clone)]
pub struct Host {
    shared: Arc<Shared>,
    /// The tab this handle always acts in; `None`: the current tab.
    tab: Option<u32>,
}

struct Shared {
    jobs: Mutex<mpsc::Sender<Job>>,
    /// Set once the window exists: to wake it, and to un-minimize it.
    window: OnceLock<(egui::Context, isize)>,
    /// The current tab's page.
    page: Mutex<Page>,
    /// Every tab's page, by tab.
    pages: Mutex<HashMap<u32, Page>>,
    /// The current tab, and the tabs whose page is loading.
    loading: Mutex<(Option<u32>, HashSet<u32>)>,
    /// What each element of the latest reading is called (to see a send button coming), by the
    /// tab the handle acts in.
    labels: Mutex<HashMap<Option<u32>, HashMap<u64, String>>>,
    downloads: Mutex<Vec<Download>>,
}

/// Downloads kept in memory.
const KEEP_DOWNLOADS: usize = 40;

impl Host {
    /// The handle, and the end the window takes jobs from.
    pub fn new() -> (Self, mpsc::Receiver<Job>) {
        let (jobs, receiver) = mpsc::channel();
        let shared = Shared {
            jobs: Mutex::new(jobs),
            window: OnceLock::new(),
            page: Mutex::default(),
            pages: Mutex::default(),
            loading: Mutex::default(),
            labels: Mutex::default(),
            downloads: Mutex::default(),
        };
        (Self { shared: Arc::new(shared), tab: None }, receiver)
    }

    /// A handle that always acts in tab `tab`.
    pub fn in_tab(&self, tab: u32) -> Self {
        Self { shared: self.shared.clone(), tab: Some(tab) }
    }

    /// The tab this handle is pinned to (a helper's tab in the background).
    pub fn tab(&self) -> Option<u32> {
        self.tab
    }

    /// The window is up: jobs can be served.
    pub fn attach(&self, ctx: egui::Context, hwnd: isize) {
        let _ = self.shared.window.set((ctx, hwnd));
    }

    pub fn set_page(&self, page: Page) {
        *self.shared.page.lock().expect("page lock") = page;
    }

    pub fn set_pages(&self, pages: HashMap<u32, Page>) {
        *self.shared.pages.lock().expect("pages lock") = pages;
    }

    pub fn set_loading(&self, current: u32, loading: HashSet<u32>) {
        *self.shared.loading.lock().expect("loading lock") = (Some(current), loading);
    }

    /// Whether the page this handle acts on is loading (a click that opened another page, say).
    pub fn loading(&self) -> bool {
        let (current, loading) = &*self.shared.loading.lock().expect("loading lock");
        self.tab.or(*current).is_some_and(|tab| loading.contains(&tab))
    }

    /// The page this handle acts on.
    pub fn page(&self) -> Page {
        match self.tab {
            Some(tab) => self.shared.pages.lock().expect("pages lock").get(&tab).cloned().unwrap_or_default(),
            None => self.shared.page.lock().expect("page lock").clone(),
        }
    }

    pub fn set_labels(&self, labels: HashMap<u64, String>) {
        self.shared.labels.lock().expect("labels lock").insert(self.tab, labels);
    }

    pub fn label(&self, reference: u64) -> Option<String> {
        self.shared.labels.lock().expect("labels lock").get(&self.tab)?.get(&reference).cloned()
    }

    /// A download started (or was refused); the window calls this.
    pub fn add_download(&self, download: Download) {
        let mut downloads = self.shared.downloads.lock().expect("downloads lock");
        downloads.push(download);
        let extra = downloads.len().saturating_sub(KEEP_DOWNLOADS);
        downloads.drain(..extra);
    }

    /// A download moved on; the window calls this.
    pub fn update_download(&self, id: u64, state: DownloadState, bytes: u64) {
        let mut downloads = self.shared.downloads.lock().expect("downloads lock");
        if let Some(download) = downloads.iter_mut().find(|d| d.id == id) {
            download.state = state;
            download.bytes = bytes;
        }
    }

    /// Downloads not told to the agent yet (from any tab: the action may have opened a new one).
    pub fn new_downloads(&self) -> Vec<Value> {
        let mut downloads = self.shared.downloads.lock().expect("downloads lock");
        downloads
            .iter_mut()
            .filter(|d| !d.reported && self.tab.is_none_or(|tab| d.tab == tab))
            .map(|d| {
                d.reported = true;
                d.to_json()
            })
            .collect()
    }

    /// The last few downloads, as they stand now.
    pub fn recent_downloads(&self) -> Vec<Value> {
        let downloads = self.shared.downloads.lock().expect("downloads lock");
        downloads
            .iter()
            .rev()
            .filter(|d| self.tab.is_none_or(|tab| d.tab == tab))
            .take(5)
            .map(Download::to_json)
            .collect()
    }

    /// Runs `op` on the page. `Ok(None)` when it took longer than `wait` (a page still loading).
    pub async fn call(&self, op: Op, wait: Duration) -> Result<Option<String>, ToolError> {
        let Some((ctx, hwnd)) = self.shared.window.get() else {
            return Err(ToolError("Aureola's browser only exists while Aureola's window is open".into()));
        };
        let (reply, answer) = oneshot::channel();
        let sent = self.shared.jobs.lock().expect("jobs lock").send(Job { op, tab: self.tab, reply });
        if sent.is_err() {
            return Err(ToolError("Aureola's browser is closed".into()));
        }
        window::show_quietly(*hwnd);
        ctx.request_repaint();
        match tokio::time::timeout(wait, answer).await {
            Ok(Ok(Ok(json))) => Ok(Some(json)),
            Ok(Ok(Err(e))) => Err(ToolError(e)),
            Ok(Err(_)) => Err(ToolError("Aureola's browser closed".into())),
            Err(_) => Ok(None),
        }
    }

    /// [`Host::call`], where taking too long is a failure.
    pub async fn run(&self, op: Op, wait: Duration) -> Result<String, ToolError> {
        self.call(op, wait).await?.ok_or_else(|| {
            ToolError(format!("the page did not answer in {} s; read it again in a moment", wait.as_secs()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn download(id: u64, tab: u32, state: DownloadState) -> Download {
        Download {
            id,
            tab,
            file: format!("f{id}.pdf"),
            path: format!(r"C:\Downloads\Aureola\f{id}.pdf"),
            url: "https://x.example/f.pdf".into(),
            state,
            bytes: 10,
            total: Some(10),
            reported: false,
        }
    }

    #[test]
    fn downloads_are_told_once_and_per_tab_for_helpers() {
        let (host, _jobs) = Host::new();
        host.add_download(download(1, 1, DownloadState::Downloading));
        host.add_download(download(2, 7, DownloadState::Blocked));
        let helper = host.in_tab(7);
        let told = helper.new_downloads();
        assert_eq!(told.len(), 1);
        assert_eq!(told[0]["state"], "blocked");
        assert!(told[0].get("saved_to").is_none());
        assert!(helper.new_downloads().is_empty(), "told once");
        host.update_download(1, DownloadState::Done, 10);
        let told = host.new_downloads();
        assert_eq!(told.len(), 1);
        assert_eq!(told[0]["state"], "done");
        assert_eq!(host.recent_downloads().len(), 2);
    }

    #[test]
    fn labels_and_pages_belong_to_the_handle_s_tab() {
        let (host, _jobs) = Host::new();
        let helper = host.in_tab(3);
        host.set_labels(HashMap::from([(1, "Enviar".to_string())]));
        helper.set_labels(HashMap::from([(1, "Mais".to_string())]));
        assert_eq!(host.label(1).as_deref(), Some("Enviar"));
        assert_eq!(helper.label(1).as_deref(), Some("Mais"));
        host.set_page(Page { url: "https://web.whatsapp.com".into(), title: "WhatsApp".into() });
        host.set_pages(HashMap::from([(3, Page { url: "https://loja.example".into(), title: "Loja".into() })]));
        assert_eq!(helper.page().title, "Loja");
        assert_eq!(host.page().title, "WhatsApp");
    }
}

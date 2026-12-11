//! The browser's tabs: one WebView2 control per tab, all children of Aureola's window, sharing one
//! engine and one profile. Only the current tab is visible, over the panel's page area.
//!
//! Every call and every callback happens on the window's thread (WebView2 calls back through its
//! message loop), so the state is plain `Rc<RefCell<_>>`. No borrow is held across a call into
//! WebView2: some of them call back right away.

use std::sync::Arc;
use std::time::Instant;

use super::host::Page;

/// How far the browser got.
pub enum Status {
    Starting,
    Ready,
    Failed(String),
}

/// What the toolbar shows for a tab.
#[derive(Clone, Default)]
pub struct View {
    pub page: Page,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

/// A site's icon, as PNG bytes; `version` changes when the icon does.
#[derive(Clone)]
pub struct Favicon {
    pub version: u64,
    pub png: Arc<[u8]>,
}

/// A tab as the tab strip shows it.
#[derive(Clone)]
pub struct TabInfo {
    pub id: u32,
    pub view: View,
    pub favicon: Option<Favicon>,
    pub active: bool,
    /// When Aureola last acted in this tab.
    pub aureola_at: Option<Instant>,
}

/// A rectangle of the window's client area, in physical pixels.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[cfg(windows)]
pub use imp::Web;

#[cfg(windows)]
mod imp {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::path::Path;
    use std::rc::{Rc, Weak};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    use serde_json::json;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_COLOR, COREWEBVIEW2_DOWNLOAD_STATE, COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED,
        COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED, COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG, ICoreWebView2, ICoreWebView2_4,
        ICoreWebView2_15, ICoreWebView2Controller, ICoreWebView2Controller2, ICoreWebView2DownloadStartingEventArgs,
        ICoreWebView2Environment,
    };
    use webview2_com::{
        CallDevToolsProtocolMethodCompletedHandler, CreateCoreWebView2ControllerCompletedHandler,
        CreateCoreWebView2EnvironmentCompletedHandler, DocumentTitleChangedEventHandler, DownloadStartingEventHandler,
        ExecuteScriptCompletedHandler, FaviconChangedEventHandler, GetFaviconCompletedHandler,
        HistoryChangedEventHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
        NewWindowRequestedEventHandler, SourceChangedEventHandler, StateChangedEventHandler, take_pwstr,
    };
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, IStream};
    use windows_core::{BOOL, HSTRING, Interface, PWSTR};

    use super::super::downloads;
    use super::super::host::{Download, DownloadState, Host, Job, Op, Page, Reply};
    use super::super::loader;
    use super::{Bounds, Favicon, Status, TabInfo, View};

    /// What a new tab shows before it goes anywhere.
    const START_PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>Nova aba</title><style>
html,body{height:100%;margin:0;background:#0a0f18;color:#8a9bb0;font:15px "Segoe UI Variable","Segoe UI",sans-serif}
body{display:flex;align-items:center;justify-content:center;text-align:center}
p{max-width:320px;line-height:1.55}b{display:block;color:#e6eef6;font-weight:600;font-size:17px;margin-bottom:6px}
</style></head><body><p><b>O navegador da Auréola</b>A Auréola abre sites aqui, e você também pode usar: escreva um endereço ou uma pesquisa em cima.</p></body></html>"#;

    /// Icon versions, unique across tabs.
    static FAVICONS: AtomicU64 = AtomicU64::new(1);
    /// Download ids.
    static DOWNLOADS: AtomicU64 = AtomicU64::new(1);
    /// The size a background tab lays its page out at before the panel was ever shown.
    const UNSHOWN: Bounds = Bounds { left: 0, top: 0, right: 1100, bottom: 800 };

    #[derive(Clone)]
    struct Live {
        controller: ICoreWebView2Controller,
        view: ICoreWebView2,
    }

    enum Stage {
        Starting,
        Ready(Live),
        Failed(String),
    }

    struct Tab {
        id: u32,
        stage: Stage,
        state: View,
        favicon: Option<Favicon>,
        /// When Aureola last did anything in this tab (reading too): the tab strip marks it.
        aureola_at: Option<Instant>,
        /// When Aureola last acted in this tab (opened, clicked, typed): a download soon after is Aureola's.
        acted_at: Option<Instant>,
        /// A research helper's tab, in the background: everything it downloads is Aureola's.
        helper: bool,
        /// Jobs waiting for a page to load, before its navigation started…
        unbound: Vec<Reply>,
        /// …and once it did, with its navigation id.
        bound: Vec<(u64, Reply)>,
        /// Jobs that came while the control was starting.
        queued: Vec<Job>,
        /// Where the tab goes once its control is up (`None`: the start page).
        first_url: Option<String>,
    }

    type TabRef = Rc<RefCell<Tab>>;

    enum Env {
        Starting,
        Ready(ICoreWebView2Environment),
        Failed(String),
    }

    struct Engine {
        parent: isize,
        env: Env,
        tabs: Vec<TabRef>,
        active: u32,
        next_id: u32,
        bounds: Option<Bounds>,
        /// The last place the page was shown: background tabs lay their pages out at this size.
        last_bounds: Bounds,
        host: Host,
        on_change: Box<dyn Fn(&View)>,
    }

    impl Engine {
        fn tab(&self, id: u32) -> Option<TabRef> {
            self.tabs.iter().find(|t| t.borrow().id == id).cloned()
        }
    }

    pub struct Web(Rc<RefCell<Engine>>);

    impl Web {
        /// Starts the engine for Aureola's window `parent`, with its profile (cookies, sign-ins) in
        /// `profile`. `on_change` gets the current tab whenever anything about it changes; `host`
        /// hears about every tab's page and about Aureola's downloads.
        pub fn start(parent: isize, profile: &Path, host: Host, on_change: Box<dyn Fn(&View)>) -> Self {
            let engine = Rc::new(RefCell::new(Engine {
                parent,
                env: Env::Starting,
                tabs: Vec::new(),
                active: 0,
                next_id: 1,
                bounds: None,
                last_bounds: UNSHOWN,
                host,
                on_change,
            }));
            // SAFETY: on the window's thread, which WebView2 needs in a single-threaded apartment
            // (already so when the window set COM up: then this only counts one more use).
            let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let weak = Rc::downgrade(&engine);
            let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, env| {
                if let Some(engine) = weak.upgrade() {
                    match (result, env) {
                        (Ok(()), Some(env)) => env_ready(&engine, env),
                        (Err(e), _) => env_failed(&engine, format!("WebView2: {e}")),
                        (Ok(()), None) => env_failed(&engine, "WebView2 did not start".into()),
                    }
                }
                Ok(())
            }));
            if let Err(e) = loader::create_environment(profile, &handler) {
                env_failed(&engine, e);
            }
            Self(engine)
        }

        pub fn status(&self) -> Status {
            let engine = self.0.borrow();
            if let Env::Failed(e) = &engine.env {
                return Status::Failed(e.clone());
            }
            match engine.tab(engine.active).map(|t| match &t.borrow().stage {
                Stage::Starting => Status::Starting,
                Stage::Ready(_) => Status::Ready,
                Stage::Failed(e) => Status::Failed(e.clone()),
            }) {
                Some(status) => status,
                None if matches!(engine.env, Env::Ready(_)) => Status::Ready,
                None => Status::Starting,
            }
        }

        /// The tabs, in order.
        pub fn tabs(&self) -> Vec<TabInfo> {
            let engine = self.0.borrow();
            engine
                .tabs
                .iter()
                .map(|tab| {
                    let tab = tab.borrow();
                    TabInfo {
                        id: tab.id,
                        view: tab.state.clone(),
                        favicon: tab.favicon.clone(),
                        active: tab.id == engine.active,
                        aureola_at: tab.aureola_at,
                    }
                })
                .collect()
        }

        pub fn tab_count(&self) -> usize {
            self.0.borrow().tabs.len()
        }

        /// Opens a tab (at `url`, or the start page) and makes it the current one.
        pub fn new_tab(&self, url: Option<String>) -> u32 {
            new_tab(&self.0, url, false)
        }

        pub fn select(&self, id: u32) -> bool {
            select(&self.0, id)
        }

        /// Closes a tab; the one next to it becomes current.
        pub fn close_tab(&self, id: u32) -> bool {
            close_tab(&self.0, id)
        }

        /// Does what a tool asked, in the current tab (or with the tabs).
        pub fn serve(&self, job: Job) {
            serve(&self.0, job);
        }

        /// Where the page goes in the window; `None` hides it.
        pub fn place(&self, bounds: Option<Bounds>) {
            {
                let mut engine = self.0.borrow_mut();
                if engine.bounds == bounds {
                    return;
                }
                engine.bounds = bounds;
                if let Some(bounds) = bounds {
                    engine.last_bounds = bounds;
                }
            }
            show_active(&self.0);
        }

        /// The window moved: popups of the page (menus, pickers) follow it.
        pub fn window_moved(&self) {
            for live in self.lives() {
                // SAFETY: a live controller on its own thread.
                let _ = unsafe { live.controller.NotifyParentWindowPositionChanged() };
            }
        }

        /// The address you typed in the toolbar.
        pub fn navigate(&self, url: &str) {
            if let Some(live) = self.active_live() {
                // SAFETY: as above.
                let _ = unsafe { live.view.Navigate(&HSTRING::from(url)) };
            }
        }

        pub fn back(&self) {
            if let Some(live) = self.active_live() {
                // SAFETY: as above.
                let _ = unsafe { live.view.GoBack() };
            }
        }

        pub fn forward(&self) {
            if let Some(live) = self.active_live() {
                // SAFETY: as above.
                let _ = unsafe { live.view.GoForward() };
            }
        }

        pub fn reload(&self) {
            if let Some(live) = self.active_live() {
                // SAFETY: as above.
                let _ = unsafe { live.view.Reload() };
            }
        }

        pub fn stop(&self) {
            if let Some(live) = self.active_live() {
                // SAFETY: as above.
                let _ = unsafe { live.view.Stop() };
            }
        }

        /// Closes every tab for good (Aureola is closing).
        pub fn close(&self) {
            let lives = self.lives();
            {
                let mut engine = self.0.borrow_mut();
                engine.env = Env::Failed("Aureola's browser is closed".into());
                engine.tabs.clear();
            }
            for live in lives {
                // SAFETY: as above.
                let _ = unsafe { live.controller.Close() };
            }
        }

        fn active_live(&self) -> Option<Live> {
            let engine = self.0.borrow();
            let tab = engine.tab(engine.active)?;
            let tab = tab.borrow();
            match &tab.stage {
                Stage::Ready(live) => Some(live.clone()),
                _ => None,
            }
        }

        fn lives(&self) -> Vec<Live> {
            self.0
                .borrow()
                .tabs
                .iter()
                .filter_map(|tab| match &tab.borrow().stage {
                    Stage::Ready(live) => Some(live.clone()),
                    _ => None,
                })
                .collect()
        }
    }

    // ---- the engine ----

    fn env_ready(engine: &Rc<RefCell<Engine>>, env: ICoreWebView2Environment) {
        let starting: Vec<TabRef> = {
            let mut e = engine.borrow_mut();
            e.env = Env::Ready(env.clone());
            e.tabs.iter().filter(|t| matches!(t.borrow().stage, Stage::Starting)).cloned().collect()
        };
        for tab in starting {
            make_controller(engine, &tab, &env);
        }
        notify(engine);
    }

    fn env_failed(engine: &Rc<RefCell<Engine>>, error: String) {
        tracing::warn!("browser: {error}");
        let tabs = {
            let mut e = engine.borrow_mut();
            e.env = Env::Failed(error.clone());
            e.tabs.clone()
        };
        for tab in tabs {
            fail_tab(&tab, error.clone());
        }
        notify(engine);
    }

    /// Tells the window about the current tab, and the tools about every tab's page.
    fn notify(engine: &Rc<RefCell<Engine>>) {
        let e = engine.borrow();
        let view = e.tab(e.active).map(|t| t.borrow().state.clone()).unwrap_or_default();
        let pages = e
            .tabs
            .iter()
            .map(|t| {
                let t = t.borrow();
                (t.id, t.state.page.clone())
            })
            .collect();
        e.host.set_pages(pages);
        let loading = e.tabs.iter().filter(|t| t.borrow().state.loading).map(|t| t.borrow().id).collect();
        e.host.set_loading(e.active, loading);
        (e.on_change)(&view);
    }

    /// A new tab; the current one unless it is a research helper's (`helper`), which works in the
    /// background.
    fn new_tab(engine: &Rc<RefCell<Engine>>, url: Option<String>, helper: bool) -> u32 {
        let (tab, env) = {
            let mut e = engine.borrow_mut();
            let id = e.next_id;
            e.next_id += 1;
            let tab = Rc::new(RefCell::new(Tab {
                id,
                stage: Stage::Starting,
                state: View {
                    page: Page { url: url.clone().unwrap_or_default(), title: String::new() },
                    loading: url.is_some(),
                    ..View::default()
                },
                favicon: None,
                aureola_at: helper.then(Instant::now),
                acted_at: None,
                helper,
                unbound: Vec::new(),
                bound: Vec::new(),
                queued: Vec::new(),
                first_url: url,
            }));
            e.tabs.push(tab.clone());
            // A helper's tab stays in the background, unless nothing else is open: then the panel
            // shows it at work rather than an empty page.
            if !helper || e.tab(e.active).is_none() {
                e.active = id;
            }
            let env = match &e.env {
                Env::Ready(env) => Some(env.clone()),
                Env::Failed(error) => {
                    tab.borrow_mut().stage = Stage::Failed(error.clone());
                    None
                }
                Env::Starting => None,
            };
            (tab, env)
        };
        if let Some(env) = env {
            make_controller(engine, &tab, &env);
        }
        show_active(engine);
        notify(engine);
        tab.borrow().id
    }

    fn select(engine: &Rc<RefCell<Engine>>, id: u32) -> bool {
        {
            let mut e = engine.borrow_mut();
            if e.tab(id).is_none() {
                return false;
            }
            e.active = id;
        }
        show_active(engine);
        notify(engine);
        true
    }

    fn close_tab(engine: &Rc<RefCell<Engine>>, id: u32) -> bool {
        let tab = {
            let mut e = engine.borrow_mut();
            let Some(index) = e.tabs.iter().position(|t| t.borrow().id == id) else { return false };
            let tab = e.tabs.remove(index);
            if e.active == id {
                let next = e.tabs.get(index.min(e.tabs.len().saturating_sub(1))).map(|t| t.borrow().id);
                if let Some(next) = next {
                    e.active = next;
                }
            }
            tab
        };
        let live = match &tab.borrow().stage {
            Stage::Ready(live) => Some(live.clone()),
            _ => None,
        };
        fail_tab(&tab, "the tab was closed".into());
        if let Some(live) = live {
            // SAFETY: a live controller on its own thread.
            let _ = unsafe { live.controller.Close() };
        }
        show_active(engine);
        notify(engine);
        true
    }

    /// The current tab shows where the page goes; the others hide, keeping the page's size (a
    /// helper reads and clicks pages in the background, which need a real layout).
    fn show_active(engine: &Rc<RefCell<Engine>>) {
        let (tabs, active, bounds, size) = {
            let e = engine.borrow();
            (e.tabs.clone(), e.active, e.bounds, e.last_bounds)
        };
        for tab in tabs {
            let (live, id) = {
                let tab = tab.borrow();
                match &tab.stage {
                    Stage::Ready(live) => (live.clone(), tab.id),
                    _ => continue,
                }
            };
            let shown = if id == active { bounds } else { None };
            show(&live, shown.unwrap_or(size), shown.is_some());
        }
    }

    fn show(live: &Live, bounds: Bounds, visible: bool) {
        let rect = RECT { left: bounds.left, top: bounds.top, right: bounds.right, bottom: bounds.bottom };
        // SAFETY: a live controller on its own thread.
        unsafe {
            let _ = live.controller.SetBounds(rect);
            let _ = live.controller.SetIsVisible(visible);
        }
    }

    fn fail_tab(tab: &TabRef, error: String) {
        let (queued, unbound, bound) = {
            let mut tab = tab.borrow_mut();
            if !matches!(tab.stage, Stage::Ready(_)) {
                tab.stage = Stage::Failed(error.clone());
            }
            (std::mem::take(&mut tab.queued), std::mem::take(&mut tab.unbound), std::mem::take(&mut tab.bound))
        };
        let replies = queued.into_iter().map(|job| job.reply).chain(unbound).chain(bound.into_iter().map(|(_, r)| r));
        for reply in replies {
            let _ = reply.send(Err(error.clone()));
        }
    }

    // ---- one tab's control ----

    fn make_controller(engine: &Rc<RefCell<Engine>>, tab: &TabRef, env: &ICoreWebView2Environment) {
        let parent = engine.borrow().parent;
        let (engine_weak, tab_weak) = (Rc::downgrade(engine), Rc::downgrade(tab));
        let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |result, controller| {
            if let (Some(engine), Some(tab)) = (engine_weak.upgrade(), tab_weak.upgrade()) {
                match (result, controller) {
                    (Ok(()), Some(controller)) => {
                        if let Err(e) = ready(&engine, &tab, controller) {
                            fail_tab(&tab, format!("WebView2: {e}"));
                        }
                    }
                    (Err(e), _) => fail_tab(&tab, format!("WebView2: {e}")),
                    (Ok(()), None) => fail_tab(&tab, "WebView2 did not start".into()),
                }
                notify(&engine);
            } else if let (Ok(()), Some(controller)) = (result, controller) {
                // The tab was closed while it started.
                // SAFETY: a live controller on its own thread.
                let _ = unsafe { controller.Close() };
            }
            Ok(())
        }));
        // SAFETY: `parent` is Aureola's own window, on this thread.
        if let Err(e) = unsafe { env.CreateCoreWebView2Controller(HWND(parent as *mut c_void), &handler) } {
            fail_tab(tab, format!("WebView2: {e}"));
        }
    }

    /// The tab's control is up: dark background, events, its first page, then whatever waited.
    fn ready(
        engine: &Rc<RefCell<Engine>>,
        tab: &TabRef,
        controller: ICoreWebView2Controller,
    ) -> windows_core::Result<()> {
        // SAFETY: live COM objects on their own thread; every handler reaches the tab and the
        // engine through weak references.
        let view = unsafe {
            let view = controller.CoreWebView2()?;
            if let Ok(controller) = controller.cast::<ICoreWebView2Controller2>() {
                controller.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 255, R: 10, G: 15, B: 24 })?;
            }
            let settings = view.Settings()?;
            settings.SetIsStatusBarEnabled(false)?;
            listen(engine, tab, &view)?;
            view
        };
        let live = Live { controller, view };
        let (first_url, queued) = {
            let mut t = tab.borrow_mut();
            t.stage = Stage::Ready(live.clone());
            (t.first_url.take(), std::mem::take(&mut t.queued))
        };
        // Hidden until `show_active` places it.
        let size = engine.borrow().last_bounds;
        show(&live, size, false);
        show_active(engine);
        // SAFETY: as above.
        unsafe {
            match first_url {
                Some(url) => live.view.Navigate(&HSTRING::from(url))?,
                None => live.view.NavigateToString(&HSTRING::from(START_PAGE))?,
            }
        }
        for job in queued {
            serve_in(tab, &live, job);
        }
        Ok(())
    }

    /// Keeps the tab's address, title, icon and loading state current, wakes the jobs that wait
    /// for a page, and opens links meant for a new tab in a new tab.
    ///
    /// # Safety
    /// `view` is live and this is its thread.
    unsafe fn listen(engine: &Rc<RefCell<Engine>>, tab: &TabRef, view: &ICoreWebView2) -> windows_core::Result<()> {
        let mut token = 0i64;
        let weak = || (Rc::downgrade(engine), Rc::downgrade(tab));
        unsafe {
            let (e, t) = weak();
            view.add_SourceChanged(
                &SourceChangedEventHandler::create(Box::new(move |sender, _| {
                    refresh(&e, &t, sender, None);
                    Ok(())
                })),
                &mut token,
            )?;
            let (e, t) = weak();
            view.add_DocumentTitleChanged(
                &DocumentTitleChangedEventHandler::create(Box::new(move |sender, _| {
                    refresh(&e, &t, sender, None);
                    Ok(())
                })),
                &mut token,
            )?;
            let (e, t) = weak();
            view.add_HistoryChanged(
                &HistoryChangedEventHandler::create(Box::new(move |sender, _| {
                    refresh(&e, &t, sender, None);
                    Ok(())
                })),
                &mut token,
            )?;
            let (e, t) = weak();
            view.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |sender, args| {
                    if let (Some(tab), Some(args)) = (t.upgrade(), args) {
                        let mut id = 0u64;
                        args.NavigationId(&mut id)?;
                        let mut tab = tab.borrow_mut();
                        let waiting = std::mem::take(&mut tab.unbound);
                        tab.bound.extend(waiting.into_iter().map(|reply| (id, reply)));
                    }
                    refresh(&e, &t, sender, Some(true));
                    Ok(())
                })),
                &mut token,
            )?;
            let (e, t) = weak();
            view.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
                    let Some(args) = args else { return Ok(()) };
                    let (mut id, mut success) = (0u64, BOOL(0));
                    args.NavigationId(&mut id)?;
                    args.IsSuccess(&mut success)?;
                    let done: Vec<Reply> = match t.upgrade() {
                        Some(tab) => {
                            let mut tab = tab.borrow_mut();
                            let (done, rest) = std::mem::take(&mut tab.bound).into_iter().partition(|(n, _)| *n == id);
                            tab.bound = rest;
                            done.into_iter().map(|(_, reply)| reply).collect()
                        }
                        None => Vec::new(),
                    };
                    refresh(&e, &t, sender, Some(false));
                    let answer = json!({ "loaded": success.as_bool() }).to_string();
                    for reply in done {
                        let _ = reply.send(Ok(answer.clone()));
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            if let Ok(view15) = view.cast::<ICoreWebView2_15>() {
                let t = Rc::downgrade(tab);
                let e = Rc::downgrade(engine);
                view15.add_FaviconChanged(
                    &FaviconChangedEventHandler::create(Box::new(move |sender, _| {
                        if let Some(view) = sender.and_then(|v| v.cast::<ICoreWebView2_15>().ok()) {
                            fetch_favicon(&e, &t, &view);
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
            }
            // Links that open a new window open in a new tab; real popups (sign-in windows, which
            // need their opener) stay popups.
            let e = Rc::downgrade(engine);
            view.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                    if let (Some(engine), Some(args)) = (e.upgrade(), args) {
                        let mut sized = BOOL(0);
                        args.WindowFeatures()?.HasSize(&mut sized)?;
                        if !sized.as_bool() {
                            let mut uri = PWSTR::null();
                            args.Uri(&mut uri)?;
                            let uri = take_pwstr(uri);
                            args.SetHandled(true)?;
                            new_tab(&engine, Some(uri), false);
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            // The download guard.
            if let Ok(view4) = view.cast::<ICoreWebView2_4>() {
                let (e, t) = weak();
                view4.add_DownloadStarting(
                    &DownloadStartingEventHandler::create(Box::new(move |_, args| {
                        if let (Some(engine), Some(tab), Some(args)) = (e.upgrade(), t.upgrade(), args) {
                            download_starting(&engine, &tab, &args)?;
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
            }
        }
        Ok(())
    }

    /// A download starts. The user's own go where the browser puts them; Aureola's are guarded (see
    /// `downloads`) and reported to the tools.
    fn download_starting(
        engine: &Rc<RefCell<Engine>>,
        tab: &TabRef,
        args: &ICoreWebView2DownloadStartingEventArgs,
    ) -> windows_core::Result<()> {
        let (tab_id, by_aureola) = {
            let tab = tab.borrow();
            (tab.id, tab.helper || tab.acted_at.is_some_and(|at| at.elapsed() < downloads::AUREOLA_WINDOW))
        };
        if !by_aureola {
            return Ok(());
        }
        // SAFETY: live COM objects on their own thread (WebView2 calls back on it); the strings
        // are freed by `take_pwstr`.
        unsafe {
            let operation = args.DownloadOperation()?;
            let (mut uri, mut proposed, mut total) = (PWSTR::null(), PWSTR::null(), 0i64);
            operation.Uri(&mut uri)?;
            args.ResultFilePath(&mut proposed)?;
            let _ = operation.TotalBytesToReceive(&mut total);
            let (url, proposed) = (take_pwstr(uri), take_pwstr(proposed));
            let file = downloads::file_name(&proposed, &url);
            let host = engine.borrow().host.clone();
            let id = DOWNLOADS.fetch_add(1, Ordering::Relaxed);
            let mut download = Download {
                id,
                tab: tab_id,
                file: file.clone(),
                path: String::new(),
                url,
                state: DownloadState::Blocked,
                bytes: 0,
                total: (total > 0).then_some(total as u64),
                reported: false,
            };
            if downloads::is_program(&file) {
                tracing::warn!(file, "browser: refused a program Aureola started to download");
                args.SetCancel(true)?;
                host.add_download(download);
                return Ok(());
            }
            let folder = downloads::folder();
            let _ = std::fs::create_dir_all(&folder);
            let path = downloads::free_path(&folder, &file);
            args.SetResultFilePath(&HSTRING::from(path.as_os_str()))?;
            download.path = path.display().to_string();
            download.state = DownloadState::Downloading;
            tracing::info!(path = download.path, "browser: Aureola is downloading");
            host.add_download(download);
            let mut token = 0i64;
            operation.add_StateChanged(
                &StateChangedEventHandler::create(Box::new(move |sender, _| {
                    if let Some(operation) = sender {
                        let (mut state, mut bytes) = (COREWEBVIEW2_DOWNLOAD_STATE::default(), 0i64);
                        operation.State(&mut state)?;
                        let _ = operation.BytesReceived(&mut bytes);
                        let state = match state {
                            COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED => DownloadState::Done,
                            COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED => DownloadState::Failed,
                            _ => DownloadState::Downloading,
                        };
                        host.update_download(id, state, bytes.max(0) as u64);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        Ok(())
    }

    /// Reads the tab's address, title and history again; `loading` when that changed too.
    fn refresh(
        engine: &Weak<RefCell<Engine>>,
        tab: &Weak<RefCell<Tab>>,
        view: Option<ICoreWebView2>,
        loading: Option<bool>,
    ) {
        let (Some(engine), Some(tab), Some(view)) = (engine.upgrade(), tab.upgrade(), view) else { return };
        // SAFETY: a live view on its own thread; the strings are freed by `take_pwstr`.
        let (url, title, back, forward) = unsafe {
            let (mut url, mut title, mut back, mut forward) = (PWSTR::null(), PWSTR::null(), BOOL(0), BOOL(0));
            let _ = view.Source(&mut url);
            let _ = view.DocumentTitle(&mut title);
            let _ = view.CanGoBack(&mut back);
            let _ = view.CanGoForward(&mut forward);
            (take_pwstr(url), take_pwstr(title), back.as_bool(), forward.as_bool())
        };
        {
            let mut tab = tab.borrow_mut();
            tab.state.page = Page { url, title };
            tab.state.can_go_back = back;
            tab.state.can_go_forward = forward;
            if let Some(loading) = loading {
                tab.state.loading = loading;
            }
        }
        notify(&engine);
    }

    /// Asks for the tab's icon as PNG.
    fn fetch_favicon(engine: &Weak<RefCell<Engine>>, tab: &Weak<RefCell<Tab>>, view: &ICoreWebView2_15) {
        let (e, t) = (engine.clone(), tab.clone());
        let handler = GetFaviconCompletedHandler::create(Box::new(move |result, stream| {
            let png = result.ok().and(stream).map(|s| read_stream(&s)).filter(|bytes| !bytes.is_empty());
            if let Some(tab) = t.upgrade() {
                tab.borrow_mut().favicon =
                    png.map(|png| Favicon { version: FAVICONS.fetch_add(1, Ordering::Relaxed), png: png.into() });
            }
            if let Some(engine) = e.upgrade() {
                notify(&engine);
            }
            Ok(())
        }));
        // SAFETY: a live view on its own thread.
        let _ = unsafe { view.GetFavicon(COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG, &handler) };
    }

    fn read_stream(stream: &IStream) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let mut read = 0u32;
            // SAFETY: `chunk` is writable for its length; `read` gets the count.
            let result = unsafe { stream.Read(chunk.as_mut_ptr().cast(), chunk.len() as u32, Some(&raw mut read)) };
            if result.is_err() || read == 0 || bytes.len() > 1 << 20 {
                return bytes;
            }
            bytes.extend_from_slice(&chunk[..read as usize]);
        }
    }

    // ---- jobs ----

    fn serve(engine: &Rc<RefCell<Engine>>, job: Job) {
        let tab_list = |e: &Engine| {
            let tabs: Vec<_> = e
                .tabs
                .iter()
                .map(|t| {
                    let t = t.borrow();
                    json!({ "tab": t.id, "title": t.state.page.title, "url": t.state.page.url, "current": t.id == e.active })
                })
                .collect();
            json!({ "tabs": tabs }).to_string()
        };
        match job.op {
            Op::Tabs => {
                let _ = job.reply.send(Ok(tab_list(&engine.borrow())));
            }
            Op::SelectTab(id) => {
                let answer = if select(engine, id) { Ok(tab_list(&engine.borrow())) } else { Err(no_tab(id)) };
                let _ = job.reply.send(answer);
            }
            Op::CloseTab(id) => {
                let answer = if close_tab(engine, id) { Ok(tab_list(&engine.borrow())) } else { Err(no_tab(id)) };
                let _ = job.reply.send(answer);
            }
            Op::NewTab(url) => {
                if let Env::Failed(e) = &engine.borrow().env {
                    let _ = job.reply.send(Err(e.clone()));
                    return;
                }
                let id = new_tab(engine, Some(url), false);
                if let Some(tab) = engine.borrow().tab(id) {
                    let mut tab = tab.borrow_mut();
                    tab.aureola_at = Some(Instant::now());
                    tab.acted_at = Some(Instant::now());
                    tab.unbound.push(job.reply);
                }
            }
            Op::HelperTab => {
                if let Env::Failed(e) = &engine.borrow().env {
                    let _ = job.reply.send(Err(e.clone()));
                    return;
                }
                let id = new_tab(engine, None, true);
                let _ = job.reply.send(Ok(json!({ "tab": id }).to_string()));
            }
            _ => {
                let target = {
                    let e = engine.borrow();
                    if let Env::Failed(error) = &e.env {
                        let _ = job.reply.send(Err(error.clone()));
                        return;
                    }
                    match job.tab {
                        Some(id) => match e.tab(id) {
                            Some(tab) => Some(tab),
                            None => {
                                let _ = job.reply.send(Err(format!("tab {id} was closed")));
                                return;
                            }
                        },
                        None => e.tab(e.active),
                    }
                };
                let tab = match (target, &job.op) {
                    (Some(tab), _) => tab,
                    // No tab yet: opening a site makes one; anything else has no page to act on.
                    (None, Op::Open(url)) => {
                        let url = url.clone();
                        return serve(engine, Job { op: Op::NewTab(url), tab: None, reply: job.reply });
                    }
                    (None, _) => {
                        let _ = job.reply.send(Err("no page is open; open one with browser_open".into()));
                        return;
                    }
                };
                let live = {
                    let mut t = tab.borrow_mut();
                    t.aureola_at = Some(Instant::now());
                    if !matches!(job.op, Op::Eval(_)) {
                        t.acted_at = Some(Instant::now());
                    }
                    match &t.stage {
                        Stage::Starting => return t.queued.push(job),
                        Stage::Failed(e) => {
                            let _ = job.reply.send(Err(e.clone()));
                            return;
                        }
                        Stage::Ready(live) => live.clone(),
                    }
                };
                serve_in(&tab, &live, job);
            }
        }
    }

    fn no_tab(id: u32) -> String {
        format!("there is no tab {id}; list them with browser_tabs")
    }

    /// Does a page job in one tab.
    fn serve_in(tab: &TabRef, live: &Live, job: Job) {
        let Job { op, reply, .. } = job;
        let view = &live.view;
        // SAFETY: a live view on its own thread; the strings live across the calls.
        let failed = unsafe {
            match op {
                Op::Open(url) | Op::NewTab(url) => {
                    tab.borrow_mut().unbound.push(reply);
                    view.Navigate(&HSTRING::from(url)).err()
                }
                Op::Back => {
                    let mut back = BOOL(0);
                    let _ = view.CanGoBack(&mut back);
                    if !back.as_bool() {
                        let _ = reply.send(Err("there is no page before this one".into()));
                        return;
                    }
                    tab.borrow_mut().unbound.push(reply);
                    view.GoBack().err()
                }
                Op::Eval(script) | Op::Act(script) => {
                    let handler = ExecuteScriptCompletedHandler::create(Box::new(move |result, json| {
                        let _ = reply.send(result.map(|()| json).map_err(|e| e.message()));
                        Ok(())
                    }));
                    return report(view.ExecuteScript(&HSTRING::from(script), &handler).err());
                }
                Op::Cdp { method, params } => {
                    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, json| {
                        let _ = reply.send(match result {
                            Ok(()) => Ok(json),
                            Err(e) if json.is_empty() => Err(e.message()),
                            Err(_) => Err(json),
                        });
                        Ok(())
                    }));
                    return report(
                        view.CallDevToolsProtocolMethod(&HSTRING::from(method), &HSTRING::from(params), &handler).err(),
                    );
                }
                Op::Tabs | Op::SelectTab(_) | Op::CloseTab(_) | Op::HelperTab => {
                    let _ = reply.send(Err("not a page job".into()));
                    return;
                }
            }
        };
        // Navigation did not start: the job that waits for it gets the error.
        if let Some(e) = failed
            && let Some(reply) = tab.borrow_mut().unbound.pop()
        {
            let _ = reply.send(Err(format!("could not open it: {}", e.message())));
        }
    }

    /// A script or command that could not even start: its handler (and the job's reply) is gone,
    /// which the tool hears as a failure.
    fn report(error: Option<windows_core::Error>) {
        if let Some(e) = error {
            tracing::debug!("browser: {e}");
        }
    }
}

/// Outside Windows there is no WebView2: the panel says so.
#[cfg(not(windows))]
pub struct Web;

#[cfg(not(windows))]
impl Web {
    pub fn start(
        _parent: isize,
        _profile: &std::path::Path,
        _host: super::host::Host,
        _on_change: Box<dyn Fn(&View)>,
    ) -> Self {
        Self
    }
    pub fn status(&self) -> Status {
        Status::Failed("Aureola's browser needs Windows".into())
    }
    pub fn tabs(&self) -> Vec<TabInfo> {
        Vec::new()
    }
    pub fn tab_count(&self) -> usize {
        0
    }
    pub fn new_tab(&self, _url: Option<String>) -> u32 {
        0
    }
    pub fn select(&self, _id: u32) -> bool {
        false
    }
    pub fn close_tab(&self, _id: u32) -> bool {
        false
    }
    pub fn serve(&self, job: super::host::Job) {
        let _ = job.reply.send(Err("Aureola's browser needs Windows".into()));
    }
    pub fn place(&self, _bounds: Option<Bounds>) {}
    pub fn window_moved(&self) {}
    pub fn navigate(&self, _url: &str) {}
    pub fn back(&self) {}
    pub fn forward(&self) {}
    pub fn reload(&self) {}
    pub fn stop(&self) {}
    pub fn close(&self) {}
}

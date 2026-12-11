//! The desktop worker: one thread that does all desktop work in order (reading windows through UI
//! Automation, focusing, typing, clicking). UI Automation needs COM on a thread of its own, and
//! one thread means two tool calls never type into each other.

use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use uiautomation::UIAutomation;
use uiautomation::UIElement;

use crate::ToolError;

/// What the worker keeps between calls: the UI Automation client, and the window the last
/// `screen` call read with the elements it numbered.
pub struct State {
    automation: Option<UIAutomation>,
    pub window: Option<super::win::WinInfo>,
    pub elements: HashMap<String, UIElement>,
}

impl State {
    pub fn automation(&mut self) -> Result<&UIAutomation, ToolError> {
        if self.automation.is_none() {
            self.automation = Some(
                UIAutomation::new_direct()
                    .map_err(|e| ToolError(format!("Windows UI Automation is not available: {e}")))?,
            );
        }
        Ok(self.automation.as_ref().expect("just set"))
    }
}

/// What the last `screen` call numbered, readable from any thread (for safety checks).
#[derive(Debug, Clone)]
pub struct ElementInfo {
    pub name: String,
    pub control: String,
    pub app: String,
    pub title: String,
}

pub static ELEMENTS: Mutex<Option<HashMap<String, ElementInfo>>> = Mutex::new(None);

pub fn element_info(reference: &str) -> Option<ElementInfo> {
    ELEMENTS.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.get(reference).cloned()
}

type Job = Box<dyn FnOnce(&mut State) + Send>;

static WORKER: OnceLock<Mutex<Option<mpsc::Sender<Job>>>> = OnceLock::new();

/// Longest a single desktop step may take; a window that stops responding must not stall Aureola.
const STEP_TIMEOUT: Duration = Duration::from_secs(45);

fn start() -> mpsc::Sender<Job> {
    let (tx, rx) = mpsc::channel::<Job>();
    std::thread::Builder::new()
        .name("aureola-desktop".into())
        .spawn(move || {
            // SAFETY: plain per-thread setup calls; COM stays initialized for the thread's life.
            unsafe {
                use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                windows_sys::Win32::UI::HiDpi::SetThreadDpiAwarenessContext(
                    windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                );
            }
            let mut state = State { automation: None, window: None, elements: HashMap::new() };
            while let Ok(job) = rx.recv() {
                // A panic in one job drops its answer (the caller sees an error) but keeps the
                // worker alive.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&mut state)));
            }
        })
        .expect("start the desktop worker thread");
    tx
}

/// Runs `job` on the desktop worker and waits for it.
pub async fn run<T: Send + 'static>(
    job: impl FnOnce(&mut State) -> Result<T, ToolError> + Send + 'static,
) -> Result<T, ToolError> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let job: Job = Box::new(move |state| {
        let _ = tx.send(job(state));
    });
    {
        let mut worker = WORKER.get_or_init(|| Mutex::new(None)).lock().unwrap_or_else(|e| e.into_inner());
        let sender = worker.get_or_insert_with(start);
        if let Err(mpsc::SendError(job)) = sender.send(job) {
            let fresh = start();
            let _ = fresh.send(job);
            *worker = Some(fresh);
        }
    }
    match tokio::time::timeout(STEP_TIMEOUT, rx).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(ToolError("the desktop step crashed".into())),
        Err(_) => {
            // The worker is stuck in an app that does not answer: leave it and start a new one
            // for the next call.
            if let Some(worker) = WORKER.get() {
                *worker.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
            Err(ToolError(format!(
                "the app did not respond within {} s; it may be frozen or waiting in a dialog",
                STEP_TIMEOUT.as_secs()
            )))
        }
    }
}

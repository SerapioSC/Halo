//! Halo's window: an ordinary app window (taskbar, Alt+Tab, snap; closing it quits Halo) with its
//! own title bar: Halo's name and what it is doing, the browser's tabs, and the window's buttons,
//! all in one line. Under it the conversation, with the message box at the bottom, and the
//! browser on the right when it is open.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Id, Key, KeyboardShortcut, Layout, Margin,
    Modifiers, OutputCommand, Pos2, Rect, RichText, Sense, Stroke, Vec2, ViewportCommand, WidgetInfo, pos2, vec2,
};
use egui::text::{LayoutJob, TextWrapping};
use egui::viewport::ResizeDirection;
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use halo_protocol::methods::{KeyStatus, SessionInfo};
use halo_protocol::{Event, RunOutcome};
use serde::{Deserialize, Serialize};

use crate::browser::{self, Pane};
use crate::conversation::{Conversation, QuestionStep, Status, Step, ToolState, ToolStep, Turn, now_ms};
use crate::hands_free::{self, HandsFree};
use crate::hotkeys::{self, Hotkeys};
use crate::instance::Listener;
use crate::link::{Command, Link, Update};
use crate::orb::{Orb, Phase};
use crate::sidebar::{self, Picked, Sidebar};
use crate::theme::{self, AMBER, BG, CLOSE_RED, CYAN, FAINT, FAULT, LINE, MIST, PAPER, SURFACE, SURFACE_HI, glyph};
use crate::update::Watcher;
use crate::voice::{self, Dictation, Heard, Speaker, Wake, Woke};
use crate::{backdrop, changes, motion};
use crate::{text, window};

/// The conversation never gets wider than this, however wide the window.
const COLUMN: f32 = 720.0;
/// Space on both sides of the column.
const SIDE: f32 = 16.0;
const DEFAULT_SIZE: [f32; 2] = [1000.0, 720.0];
/// The room the conversation keeps when the browser opens (the window grows for it).
const CHAT_ROOM: f32 = 480.0;
const MIN_SIZE: [f32; 2] = [360.0, 420.0];
/// The title bar's height, and the width of each window button in it (as in Windows 11).
const TITLE: f32 = 40.0;
const CONTROL: f32 = 46.0;
/// A finished run of more steps than this folds into one line.
const FOLD_AFTER: usize = 3;
/// The microphone and send buttons: the message box's row is this tall (plus its margin).
const BUTTON: f32 = 32.0;
/// The bars that move with your voice, beside the microphone.
const WAVE: f32 = 44.0;

pub struct Start {
    pub listener: Option<Listener>,
    /// Halo's browser panel (its tools are already in the brain).
    pub browser: Pane,
    pub keys: Hotkeys,
    /// Stops every run of the brain in this process (the emergency stop hotkey).
    pub stop_all: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Where the window's position and size are kept between launches.
    pub state_file: PathBuf,
    /// How dictation works (`[voice]` in the config).
    pub voice: voice::Options,
    /// The link to the phone app (its tools are already in the brain).
    pub phone_link: Arc<crate::phone::Link>,
    /// The Gemini models the brain uses (`[gemini]` in the config), for the keys panel.
    pub gemini_models: Vec<String>,
}

pub fn run(start: Start) -> eframe::Result {
    let saved = Saved::load(&start.state_file);
    let position = saved.position.filter(|&[x, y]| window::on_screen(x, y));
    let size = saved
        .size
        .filter(|&[w, h]| (MIN_SIZE[0]..10_000.0).contains(&w) && (MIN_SIZE[1]..10_000.0).contains(&h))
        .unwrap_or(DEFAULT_SIZE);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Halo")
        .with_app_id("halo")
        // No egui logo: the window gets Halo.exe's own icon once it exists (`window::use_exe_icon`).
        .with_icon(Arc::new(egui::IconData::default()))
        // Halo draws its own title bar; Windows keeps the frame's shadow, snapping and resizing.
        .with_decorations(false)
        .with_inner_size(size)
        .with_min_inner_size(MIN_SIZE)
        .with_maximized(saved.maximized);
    if let Some(position) = position {
        viewport = viewport.with_position(position);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        centered: position.is_none(),
        persist_window: false,
        ..eframe::NativeOptions::default()
    };
    eframe::run_native("halo", options, Box::new(move |cc| Ok(Box::new(App::new(cc, start, saved)))))
}

/// The window's place between launches (`window.json`).
#[derive(Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    position: Option<[f32; 2]>,
    size: Option<[f32; 2]>,
    maximized: bool,
    /// The conversations' side was open (`None`: never chosen; it opens in a wide window).
    sidebar: Option<bool>,
    /// Halo's name starts listening (`None`: as the config says).
    wake: Option<bool>,
    /// The chat was open (`None`: never chosen; only the orb shows).
    #[serde(default)]
    chat: Option<bool>,
}

impl Saved {
    fn load(path: &Path) -> Self {
        std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    fn store(&self, path: &Path) {
        if let Ok(bytes) = serde_json::to_vec(self)
            && let Err(e) = halo_core::fs::atomic_write(path, &bytes)
        {
            tracing::warn!("could not save the window's place: {e}");
        }
    }
}

/// A message sent that has not shown up as a turn yet.
struct Pending {
    text: String,
    /// The conversation it went to (known once the brain answered, for a new one).
    session: Option<String>,
    /// How many turns that conversation had before.
    before: usize,
}

enum Action {
    Send,
    Stop,
    NewChat,
    Approve(bool),
    /// Answers Halo's question with one of its options.
    Reply(String),
    SaveKey,
    Restart,
    /// Opens or closes the browser panel.
    Browser,
    /// Starts or stops dictation.
    Mic,
    /// Listening for Halo's name: on or off.
    Wake,
    /// The phone app's panel.
    Phone,
    /// Sends this text (a suggestion picked, or a message asked again).
    Ask(String),
    /// Shows an earlier conversation from the side.
    Open(String),
    /// Removes a conversation from the side.
    Delete(String),
    /// Opens or closes the conversations' side.
    Sidebar,
    /// The orb was touched: talk (or stop talking).
    Talk,
    /// The microphone on (Halo's name is heard) or mute.
    Mute,
    /// The chat shown, or only the orb.
    Chat,
    /// The paperclip: pick files to show Halo.
    Attach,
    /// Takes this attached file off the next message.
    Unattach(usize),
}

struct App {
    link: Link,
    hwnd: Option<isize>,
    browser: Pane,
    state_file: PathBuf,
    saved: Saved,
    watcher: Watcher,
    /// Set by the emergency stop hotkey (on its own thread).
    stop_requested: Arc<AtomicBool>,
    /// The front/minimize hotkey as people read it ("Alt+Espaço").
    hotkey_label: Option<String>,
    /// The chat is shown; without it only the orb is, and you talk with Halo by voice.
    chat_open: bool,

    connected: bool,
    connecting: bool,
    offline_reason: Option<String>,
    key: Option<KeyStatus>,
    conversation: Conversation,
    pending: Option<Pending>,
    /// Enter was pressed before the link was up: send once it is.
    queued: bool,
    notice: Option<String>,
    draft: String,
    key_draft: String,
    focus_composer: bool,
    scroll_to_end: bool,

    voice: voice::Options,
    /// Speaking into the message box, while the microphone button is on.
    dictation: Option<Dictation>,
    /// What the box held when dictation started: the words heard come after it.
    dictation_before: String,
    /// Send was pressed while dictating: send once the last words are in.
    send_after_dictation: bool,
    /// The message box holds words you said (the microphone), not typed.
    spoken_draft: bool,
    /// The answer to the message just sent is said out loud.
    speak_answer: bool,
    /// Halo saying an answer.
    speaker: Option<Speaker>,
    /// Dictated words came in: the caret goes to the end of the text (and the box follows it).
    caret_to_end: bool,
    /// Waiting for Halo's name (the title bar's button), and whether it should be.
    wake: Option<Wake>,
    wake_on: bool,
    /// A dictation started by voice (the name, or after an answer): it is sent once you stop
    /// talking, and dropped if you say nothing.
    hands_free: Option<HandsFree>,
    /// When the answer being said ends, listen for what comes next (the message was spoken).
    listen_after: bool,
    /// The phone app's server, and its panel.
    phone: crate::phone::Phone,
    phone_open: bool,
    /// A phone was asking last frame (the taskbar flashes when one starts asking).
    phone_asking: bool,

    orb: Orb,
    last_frame: Instant,
    /// How bright the lights behind the conversation are (1 at rest).
    glow: f32,
    /// The orb's caption: what it says (a key) and since when (to bring each new one in softly).
    caption: (u64, f64),
    markdown: CommonMarkCache,
    /// Goes up with each new conversation: what appears in it animates again.
    round: u32,

    /// The conversations, newest first, and the side that lists them.
    sessions: Vec<SessionInfo>,
    sidebar: Sidebar,
    sidebar_open: bool,
    /// Whether the side takes room (a wide window) or floats over the conversation, last frame.
    sidebar_docked: bool,
    /// The AI keys and how much each has left.
    keys: crate::keys_panel::KeysPanel,
    /// Files to show Halo with the next message.
    tray: crate::attachments::Tray,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, start: Start, saved: Saved) -> Self {
        theme::setup(&cc.egui_ctx);
        halo_tools::desktop::cursor::attach_overlay();
        let hwnd = window_handle(cc);
        let mut browser = start.browser;
        browser.attach(&cc.egui_ctx, hwnd);
        let stop_requested = Arc::new(AtomicBool::new(false));
        let data_dir = start.state_file.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let tray = crate::attachments::Tray::new(&data_dir);
        // The side opens by itself only where it has room (a narrow window would be covered).
        let width = saved.size.map_or(DEFAULT_SIZE[0], |[w, _]| w);
        let sidebar_open = saved.sidebar.unwrap_or(true) && (width >= sidebar::DOCK_FROM || saved.maximized);
        let hotkey_label =
            start.keys.window.as_ref().map(|key| halo_core::hotkey::format(key).replace("Space", "Espaço"));
        if let Some(hwnd) = hwnd {
            window::style(
                hwnd,
                window::colorref(14, 16, 20),
                window::colorref(236, 239, 243),
                window::colorref(42, 47, 57),
            );
            if !window::use_exe_icon(hwnd)
                && let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../icons/icon.png"))
            {
                cc.egui_ctx.send_viewport_cmd(ViewportCommand::Icon(Some(Arc::new(icon))));
            }
            if let Some(listener) = start.listener {
                let ctx = cc.egui_ctx.clone();
                listener.spawn(move || {
                    window::bring_forward(hwnd);
                    ctx.request_repaint();
                });
            }
            let ctx = cc.egui_ctx.clone();
            let stop = stop_requested.clone();
            let stop_all = start.stop_all;
            // A preview of a new Halo takes no keys from the real one.
            let keys = if crate::upgrade::is_preview() {
                Hotkeys { window: None, stop: None, look: None }
            } else {
                start.keys
            };
            let (inbox, pictures, look_ctx) = (tray.inbox(), tray.dir(), cc.egui_ctx.clone());
            hotkeys::spawn(
                keys,
                move || window::toggle(hwnd),
                move || {
                    if let Some(stop_all) = &stop_all {
                        stop_all();
                    }
                    stop.store(true, Ordering::Relaxed);
                    ctx.request_repaint();
                },
                // "Olha minha tela": the screen as it is (Halo left out), then Halo comes forward.
                move || {
                    if let Some(file) = crate::attachments::screen_picture(&pictures) {
                        inbox.lock().expect("attachments lock").push(file);
                    }
                    window::bring_forward(hwnd);
                    look_ctx.request_repaint();
                },
            );
        }
        let preview = crate::upgrade::is_preview();
        let wake_on = !preview && saved.wake.unwrap_or(start.voice.wake);
        let chat_open = saved.chat.unwrap_or(false);
        let speech = start.voice.speech.clone();
        let mut app = Self {
            tray,
            keys: crate::keys_panel::KeysPanel::new(data_dir.clone(), start.gemini_models.clone()),
            link: Link::start(cc.egui_ctx.clone()),
            hwnd,
            browser,
            state_file: start.state_file,
            saved,
            watcher: Watcher::new(),
            stop_requested,
            hotkey_label,
            connected: false,
            connecting: true,
            offline_reason: None,
            key: None,
            conversation: Conversation::default(),
            pending: None,
            queued: false,
            notice: None,
            draft: String::new(),
            key_draft: String::new(),
            focus_composer: true,
            scroll_to_end: true,
            voice: start.voice,
            dictation: None,
            dictation_before: String::new(),
            send_after_dictation: false,
            spoken_draft: false,
            speak_answer: false,
            speaker: None,
            caret_to_end: false,
            wake: None,
            wake_on,
            chat_open,
            hands_free: None,
            listen_after: false,
            phone: crate::phone::Phone::start(
                cc.egui_ctx.clone(),
                &data_dir,
                start.phone_link.clone(),
                speech,
                !preview,
            ),
            phone_open: false,
            phone_asking: false,
            orb: Orb::new(cc.gl.as_ref()),
            last_frame: Instant::now(),
            glow: 1.0,
            caption: (0, 0.0),
            markdown: CommonMarkCache::default(),
            round: 0,
            sessions: Vec::new(),
            sidebar: Sidebar::default(),
            sidebar_open,
            sidebar_docked: true,
        };
        if wake_on {
            app.start_wake(&cc.egui_ctx);
        }
        // Back from an upgrade of itself: it opened, so it stays; say so here and on the phone.
        crate::upgrade::set_window(&cc.egui_ctx);
        if !preview {
            crate::upgrade::baseline(&data_dir);
            if let Some(message) = crate::upgrade::opened(&data_dir) {
                app.phone.tell("Halo", &message);
                app.notice = Some(message);
            }
        }
        app
    }

    // ---- what comes from the brain ----

    fn drain(&mut self, ctx: &egui::Context) {
        if self.stop_requested.swap(false, Ordering::Relaxed) {
            self.stop();
        }
        while let Ok(update) = self.link.updates.try_recv() {
            self.on_update(ctx, update);
        }
        self.settle_pending();
        self.hear(ctx);
        // Files dropped on the window, or from the hotkey and the open-file dialog.
        let dropped: Vec<String> = ctx.input(|i| {
            i.raw.dropped_files.iter().map(|f| f.path().display().to_string()).filter(|p| !p.is_empty()).collect()
        });
        let any_dropped = !dropped.is_empty();
        for file in dropped {
            self.tray.add(file);
        }
        if self.tray.collect() || any_dropped {
            self.focus_composer = true;
            if !self.chat_open {
                self.chat_open = true;
                self.saved.chat = Some(true);
            }
        }
    }

    // ---- dictation ----

    /// The microphone button: starts listening, or stops (the last words still come).
    fn toggle_mic(&mut self, ctx: &egui::Context) {
        match &mut self.dictation {
            Some(dictation) if dictation.state == voice::State::Finishing => {}
            Some(dictation) => dictation.finish(),
            None => {
                self.notice = None;
                self.speaker = None;
                self.listen_after = false;
                self.dictation_before = self.draft.trim_end().to_string();
                self.dictation = Some(Dictation::start(&self.voice, ctx.clone()));
                self.focus_composer = true;
            }
        }
    }

    /// What was heard goes into the box: the whole text each time, so earlier words can change
    /// (punctuation once you pause, a word heard better).
    fn hear(&mut self, ctx: &egui::Context) {
        for woke in self.wake.as_ref().map(Wake::poll).unwrap_or_default() {
            match woke {
                Woke::Called(at) => self.listen_hands_free(ctx, Some(at), false),
                Woke::Failed(error) => {
                    self.notice = Some(format!("{}: {error}", text::WAKE_FAILED));
                    self.wake = None;
                    self.wake_on = false;
                }
            }
        }
        self.watch_hands_free();
        let Some(dictation) = &mut self.dictation else { return };
        for heard in dictation.poll() {
            match heard {
                Heard::Listening => {}
                Heard::Text(text) => {
                    // Called by name: the name is not part of the message.
                    let text = if let Some(hands_free) = &mut self.hands_free {
                        let text = if hands_free.follow_up { text } else { voice::without_name(&text) };
                        if text != hands_free.words {
                            hands_free.words.clone_from(&text);
                            hands_free.last_text = Instant::now();
                        }
                        text
                    } else {
                        text
                    };
                    self.draft = voice::join(&self.dictation_before, &text);
                    self.spoken_draft = !text.is_empty() || self.spoken_draft;
                    self.caret_to_end = true;
                }
                Heard::Failed(error) => {
                    self.notice = Some(error);
                    self.send_after_dictation = false;
                    self.dictation = None;
                    self.end_hands_free();
                    return;
                }
                Heard::Done => {
                    self.dictation = None;
                    self.end_hands_free();
                    self.focus_composer = true;
                    if std::mem::take(&mut self.send_after_dictation) {
                        self.send();
                    }
                    return;
                }
            }
        }
    }

    /// Starts waiting for Halo's name; a microphone that can't open says why, and the button goes
    /// off.
    fn start_wake(&mut self, ctx: &egui::Context) {
        match Wake::start(ctx.clone()) {
            Ok(wake) => self.wake = Some(wake),
            Err(error) => {
                self.notice = Some(format!("{}: {error}", text::WAKE_FAILED));
                self.wake_on = false;
            }
        }
    }

    fn toggle_wake(&mut self, ctx: &egui::Context) {
        self.wake_on = !self.wake_on;
        self.saved.wake = Some(self.wake_on);
        if self.wake_on {
            self.notice = None;
            self.start_wake(ctx);
        } else {
            self.wake = None;
        }
    }

    /// Listens without a click: Halo was called by name (`since`: when the name started, so what
    /// came right after it is kept), or it just finished answering out loud.
    fn listen_hands_free(&mut self, ctx: &egui::Context, since: Option<std::time::SystemTime>, follow_up: bool) {
        if self.dictation.is_some() || self.needs_key() || self.offline() {
            return;
        }
        // Called while speaking: Halo stops and listens.
        self.speaker = None;
        self.listen_after = false;
        self.notice = None;
        self.dictation_before = self.draft.trim_end().to_string();
        let dictation = match &self.wake {
            Some(wake) => {
                let (audio, level) = wake.listen(since);
                Dictation::start_from(&self.voice, ctx.clone(), audio, level)
            }
            None => Dictation::start(&self.voice, ctx.clone()),
        };
        self.dictation = Some(dictation);
        let now = Instant::now();
        self.hands_free =
            Some(HandsFree { started: now, last_voice: now, last_text: now, words: String::new(), follow_up });
        voice::chime();
        tracing::info!(follow_up, "listening hands-free");
        ctx.request_repaint();
    }

    /// A hands-free dictation ends by itself: sent once you are quiet after speaking, dropped if
    /// you said nothing.
    fn watch_hands_free(&mut self) {
        let (Some(hands_free), Some(dictation)) = (&mut self.hands_free, &mut self.dictation) else {
            if self.dictation.is_none() {
                self.end_hands_free();
            }
            return;
        };
        if dictation.state == voice::State::Finishing {
            return;
        }
        let now = Instant::now();
        if dictation.loudness() > hands_free::LOUD {
            hands_free.last_voice = now;
        }
        match hands_free.decide(now) {
            hands_free::Next::Wait => {}
            hands_free::Next::Send => {
                dictation.finish();
                self.send_after_dictation = true;
            }
            hands_free::Next::Drop => {
                tracing::info!("nothing said: stopped listening");
                self.dictation = None;
                self.draft = std::mem::take(&mut self.dictation_before);
                self.spoken_draft = false;
                self.end_hands_free();
            }
        }
    }

    fn end_hands_free(&mut self) {
        if self.hands_free.take().is_some()
            && let Some(wake) = &self.wake
        {
            wake.release();
        }
    }

    fn on_update(&mut self, ctx: &egui::Context, update: Update) {
        match update {
            Update::Connected => {
                self.connected = true;
                self.connecting = false;
                self.offline_reason = None;
            }
            Update::Disconnected { error } => {
                self.connected = false;
                self.connecting = false;
                self.offline_reason = error;
                self.restore_pending();
            }
            Update::Synced { key, conversation } => {
                self.key = key;
                match conversation {
                    Some((id, events)) => {
                        self.conversation.load(&id, &events);
                        self.scroll_to_end = true;
                    }
                    None if self.conversation.session_id.is_some() => self.conversation.session_id = None,
                    None => {}
                }
                self.share_session();
                if std::mem::take(&mut self.queued) {
                    self.send();
                }
            }
            Update::Event(envelope) => {
                // Another program starts using Halo: show it, unless you are in the middle of something.
                if let Event::RunStarted { client: Some(_), session_id, .. } = &envelope.event
                    && !self.conversation.latest().is_some_and(Turn::running)
                    && self.pending.is_none()
                    && self.conversation.session_id.as_ref() != Some(session_id)
                {
                    self.conversation.session_id = Some(session_id.clone());
                    self.scroll_to_end = true;
                    self.share_session();
                }
                // A reminder: the window flashes, and its answer is said (unless the voice is off).
                if let Event::RunStarted { client: Some(client), .. } = &envelope.event
                    && halo_agent::is_notice(client)
                    && let Some(hwnd) = self.hwnd
                    && !window::is_in_front(hwnd)
                {
                    window::flash(hwnd);
                }
                self.conversation.apply(&envelope.event, Some(envelope.at_ms));
                if let Event::RunFinished { run_id, outcome: RunOutcome::Done, .. } = &envelope.event
                    && self.conversation.shows(run_id)
                {
                    let reminder = self
                        .conversation
                        .turns()
                        .rev()
                        .find(|turn| &turn.run_id == run_id)
                        .is_some_and(|turn| turn.client.as_deref().is_some_and(halo_agent::is_notice));
                    let speak = if reminder { self.voice.speaks(true) } else { std::mem::take(&mut self.speak_answer) };
                    if speak {
                        self.say(ctx, run_id.clone());
                    }
                }
                match &envelope.event {
                    Event::ApprovalRequested { run_id, .. } | Event::QuestionAsked { run_id, .. }
                        if self.conversation.shows(run_id) =>
                    {
                        if let Some(hwnd) = self.hwnd
                            && !window::is_in_front(hwnd)
                        {
                            window::flash(hwnd);
                        }
                    }
                    _ => {}
                }
            }
            Update::Sent { session_id, fresh } => {
                if let Some(pending) = &mut self.pending {
                    if fresh {
                        pending.before = 0;
                    }
                    pending.session = Some(session_id.clone());
                }
                self.conversation.session_id = Some(session_id);
                self.share_session();
            }
            Update::Key(key) => {
                self.key = Some(key);
                self.notice = None;
                self.key_draft.clear();
                self.focus_composer = true;
            }
            Update::Notice(notice) => {
                self.restore_pending();
                self.notice = Some(notice);
            }
            Update::Quit => ctx.send_viewport_cmd(ViewportCommand::Close),
            Update::Sessions(sessions) => self.sessions = sessions,
            Update::Opened { session_id, events } => {
                self.round += 1;
                self.conversation.load(&session_id, &events);
                self.pending = None;
                self.notice = None;
                self.scroll_to_end = true;
                self.focus_composer = true;
                self.share_session();
            }
        }
    }

    /// The message shows as a turn once the brain started on it.
    fn settle_pending(&mut self) {
        let Some(pending) = &self.pending else { return };
        if pending.session.is_some()
            && pending.session == self.conversation.session_id
            && self.conversation.turns().count() > pending.before
        {
            self.pending = None;
            self.scroll_to_end = true;
        }
    }

    /// Sending failed: the text goes back into the box, so nothing typed is lost.
    fn restore_pending(&mut self) {
        if let Some(pending) = self.pending.take()
            && self.draft.trim().is_empty()
        {
            self.draft = pending.text;
        }
    }

    fn share_session(&self) {
        *self.link.shared.session_id.lock().expect("session lock") = self.conversation.session_id.clone();
    }

    // ---- actions ----

    fn act(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Send => self.send(),
            Action::Stop => self.stop(),
            Action::NewChat => self.new_conversation(),
            Action::Approve(approve) => self.answer(approve),
            Action::Reply(answer) => self.reply(answer),
            Action::SaveKey => {
                let key = self.key_draft.trim().to_string();
                if key.starts_with("AIza") {
                    self.link.send(Command::SaveKey(key));
                } else if !key.is_empty() {
                    // Claude, OpenAI or DeepSeek: the keys panel finds out which, and shows it.
                    self.key_draft.clear();
                    self.keys.open = true;
                    self.keys.add(ctx, key);
                }
            }
            Action::Restart => match self.watcher.restart() {
                Ok(()) => ctx.send_viewport_cmd(ViewportCommand::Close),
                Err(e) => self.notice = Some(format!("Não consegui abrir a versão nova: {e}")),
            },
            Action::Browser => {
                if self.browser.toggle(ctx) {
                    self.make_room(ctx);
                }
            }
            Action::Mic => self.toggle_mic(ctx),
            Action::Wake => self.toggle_wake(ctx),
            Action::Phone => {
                self.phone_open = !self.phone_open;
                if self.phone_open {
                    self.phone.recheck();
                }
            }
            Action::Open(id) => {
                if self.conversation.session_id.as_deref() != Some(id.as_str()) && self.pending.is_none() {
                    self.link.send(Command::Open(id));
                }
                if !self.sidebar_docked {
                    self.set_sidebar(false);
                }
            }
            Action::Delete(id) => {
                if self.conversation.session_id.as_deref() == Some(id.as_str()) {
                    self.new_conversation();
                }
                self.sessions.retain(|s| s.session_id != id);
                self.link.send(Command::Delete(id));
            }
            Action::Sidebar => self.set_sidebar(!self.sidebar_open),
            Action::Attach => {
                let ctx = ctx.clone();
                self.tray.pick(&ctx, self.hwnd);
            }
            Action::Unattach(index) => self.tray.remove(index),
            Action::Chat => {
                self.chat_open = !self.chat_open;
                self.saved.chat = Some(self.chat_open);
                if self.chat_open {
                    self.focus_composer = true;
                    self.scroll_to_end = true;
                }
            }
            Action::Talk => {
                if let Some(dictation) = &mut self.dictation {
                    // Talking: done, send it.
                    if dictation.state != voice::State::Finishing {
                        dictation.finish();
                        self.send_after_dictation = true;
                    }
                } else {
                    self.listen_hands_free(ctx, None, true);
                }
            }
            Action::Mute => {
                if self.wake_on {
                    // Mute: nothing more is heard, not even what is being said now.
                    self.dictation = None;
                    self.send_after_dictation = false;
                    self.end_hands_free();
                    self.listen_after = false;
                    self.draft = std::mem::take(&mut self.dictation_before);
                    self.spoken_draft = false;
                }
                self.toggle_wake(ctx);
            }
            Action::Ask(text) => {
                if self.dictation.is_none() {
                    self.draft = text;
                    self.spoken_draft = false;
                    self.send();
                }
            }
        }
    }

    fn set_sidebar(&mut self, open: bool) {
        self.sidebar_open = open;
        // Only a wide window's choice is kept: in a narrow one the side never opens by itself.
        if self.sidebar_docked {
            self.saved.sidebar = Some(open);
        }
    }

    /// The browser opened: a narrow window grows (as the browser slides in) so the conversation
    /// keeps its room.
    fn make_room(&mut self, ctx: &egui::Context) {
        let (width, scale) = ctx.input(|i| (i.viewport().inner_rect.map_or(0.0, |r| r.width()), i.pixels_per_point()));
        let side = if self.sidebar_open && self.sidebar_docked { sidebar::WIDTH } else { 0.0 };
        let wanted = browser::WIDTH + CHAT_ROOM + side;
        if width > 0.0 && width < wanted {
            self.browser.grow_window(((wanted - width) * scale).round() as i32);
        }
    }

    fn send(&mut self) {
        // Still listening: stop, and send once the last words are written.
        if let Some(dictation) = &mut self.dictation {
            dictation.finish();
            self.send_after_dictation = true;
            return;
        }
        let mut text = self.draft.trim().to_string();
        // While Halo waits for an answer, what you type is that answer.
        if !text.is_empty() && self.conversation.pending_question().is_some() {
            self.draft.clear();
            self.reply(text);
            return;
        }
        if text.is_empty() && !self.tray.is_empty() {
            text = text::ATTACHED_ONLY.to_string();
        }
        if text.is_empty() || self.pending.is_some() || self.conversation.busy() || self.needs_key() {
            return;
        }
        if !self.connected {
            self.queued = self.connecting;
            return;
        }
        self.notice = None;
        self.draft.clear();
        let spoken = std::mem::take(&mut self.spoken_draft);
        // With only the orb on screen, the answer is heard (there is nothing to read).
        self.speak_answer = self.voice.speaks(spoken) || self.orb_mode();
        self.listen_after = spoken && self.speak_answer && self.voice.follow_up;
        self.speaker = None;
        self.pending = Some(Pending {
            text: text.clone(),
            session: self.conversation.session_id.clone(),
            before: self.conversation.turns().count(),
        });
        self.scroll_to_end = true;
        self.focus_composer = true;
        let files = self.tray.take();
        self.link.send(Command::Send { session_id: self.conversation.session_id.clone(), text, spoken, files });
    }

    /// Says a finished answer out loud (its last words: what Halo concluded).
    fn say(&mut self, ctx: &egui::Context, run_id: String) {
        let Some(turn) = self.conversation.turns().rev().find(|t| t.run_id == run_id) else { return };
        let words = turn.steps.iter().rev().find_map(|s| match s {
            Step::Text(text) if !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        });
        if let Some(words) = words {
            self.speaker = Some(Speaker::say(&words, &self.voice.speech, ctx.clone()));
        }
    }

    fn reply(&mut self, answer: String) {
        if let Some(question) = self.conversation.pending_question() {
            let question_id = question.question_id.clone();
            self.link.send(Command::Answer { question_id, answer });
            self.focus_composer = true;
            self.scroll_to_end = true;
        }
    }

    fn answer(&mut self, approve: bool) {
        if let Some(approval_id) = self.conversation.pending_approval().and_then(|s| s.approval_id.clone()) {
            self.link.send(Command::Approve { approval_id, approve });
        }
    }

    fn stop(&mut self) {
        self.speaker = None;
        self.listen_after = false;
        if let Some(turn) = self.conversation.latest().filter(|t| t.running()) {
            self.link.send(Command::Cancel { run_id: turn.run_id.clone() });
        }
    }

    fn new_conversation(&mut self) {
        if !self.sidebar_docked {
            self.set_sidebar(false);
        }
        self.round += 1;
        self.conversation.session_id = None;
        self.share_session();
        self.pending = None;
        self.notice = None;
        self.focus_composer = true;
    }

    // ---- state ----

    fn needs_key(&self) -> bool {
        self.connected && self.key.as_ref().is_some_and(|k| !k.configured) && !self.keys.has_other_keys()
    }

    fn offline(&self) -> bool {
        !self.connected && !self.connecting
    }

    fn empty(&self) -> bool {
        self.pending.is_none() && self.conversation.latest().is_none()
    }

    fn busy(&self) -> bool {
        self.pending.is_some() || self.conversation.busy()
    }

    fn phase(&self) -> Phase {
        if self.pending.is_some() {
            return Phase::Thinking;
        }
        Phase::of(self.conversation.activity(), self.connected || self.connecting)
    }

    /// Whether the big orb is in the middle of the window (then the title bar has no small one).
    fn hero_shown(&self) -> bool {
        self.offline() || self.needs_key() || self.empty() || self.orb_mode()
    }

    /// Only the orb is on screen (the chat is closed). The chat comes back by itself when Halo
    /// needs something only it shows: a key, an approval, a question.
    fn orb_mode(&self) -> bool {
        !self.chat_open
            && !self.offline()
            && !self.needs_key()
            && self.conversation.pending_approval().is_none()
            && self.conversation.pending_question().is_none()
    }

    // ---- keys and the window ----

    fn keys(&mut self, ctx: &egui::Context) -> Option<Action> {
        let pressed = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        if pressed(Modifiers::COMMAND, Key::Enter) {
            return Some(if self.conversation.pending_approval().is_some() {
                Action::Approve(true)
            } else {
                Action::Send
            });
        }
        if pressed(Modifiers::COMMAND, Key::N) {
            return Some(Action::NewChat);
        }
        if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::S) {
            return Some(Action::Sidebar);
        }
        if pressed(Modifiers::COMMAND, Key::Period) {
            return Some(Action::Stop);
        }
        if pressed(Modifiers::COMMAND, Key::M) {
            return Some(Action::Mic);
        }
        if pressed(Modifiers::NONE, Key::Escape) {
            if self.conversation.pending_approval().is_some() {
                return Some(Action::Approve(false));
            }
            // Halo talking: Esc quiets it.
            if self.speaker.as_ref().is_some_and(Speaker::active) {
                self.speaker = None;
                self.listen_after = false;
                return None;
            }
            // A side floating over the conversation closes first.
            if self.sidebar_open && !self.sidebar_docked {
                return Some(Action::Sidebar);
            }
            // Esc while dictating stops listening and keeps what was said.
            if let Some(dictation) = &mut self.dictation {
                dictation.finish();
                return None;
            }
            self.draft.clear();
            self.spoken_draft = false;
            self.focus_composer = true;
        }
        None
    }

    /// Remembers where the window is (not while maximized or minimized: that is not its place).
    fn track_window(&mut self, ctx: &egui::Context) {
        ctx.input(|i| {
            let viewport = i.viewport();
            if viewport.minimized == Some(true) {
                return;
            }
            self.saved.maximized = viewport.maximized == Some(true);
            if !self.saved.maximized {
                if let Some(outer) = viewport.outer_rect {
                    self.saved.position = Some([outer.min.x, outer.min.y]);
                }
                if let Some(inner) = viewport.inner_rect {
                    self.saved.size = Some([inner.width(), inner.height()]);
                }
            }
        });
    }

    /// The orb moves only while it is worth looking at: always while Halo works, at rest only
    /// while the window has the keyboard. Nothing is drawn while minimized.
    fn schedule_repaint(&self, ctx: &egui::Context, phase: Phase) {
        let (minimized, focused) =
            ctx.input(|i| (i.viewport().minimized.unwrap_or(false), i.viewport().focused.unwrap_or(true)));
        // A preview is looked at (a picture is taken of it): it moves as if it had the keyboard.
        let focused = focused || crate::upgrade::is_preview();
        let working = matches!(phase, Phase::Thinking | Phase::Writing | Phase::Acting | Phase::Approval);
        if minimized {
            return;
        }
        if self.dictation.is_some() || self.speaker.as_ref().is_some_and(Speaker::active) {
            // The microphone button follows your voice; the orb, Halo's.
            ctx.request_repaint_after(Duration::from_secs_f32(1.0 / phase.fps().max(30.0)));
        } else if working || focused {
            ctx.request_repaint_after(Duration::from_secs_f32(1.0 / phase.fps()));
        } else {
            // Unfocused and idle: only the update check.
            ctx.request_repaint_after(Duration::from_secs(3));
        }
    }

    // ---- drawing ----

    /// The one bar at the top: Halo (its orb, name and what it is doing) and its buttons over the
    /// conversation, the browser's tabs over the browser, and the window's own buttons at the end.
    /// Dragging it moves the window; a double click maximizes it.
    fn title_bar(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        let mut action = None;
        let hero = self.hero_shown();
        let maximized = ui.input(|i| i.viewport().maximized == Some(true));
        egui::Panel::top("title")
            .exact_size(TITLE)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(BG))
            .show(ui, |ui| {
                let bar = ui.max_rect();
                let ctx = ui.ctx().clone();
                // First, so everything else in the bar is on top of it.
                let drag = ui.interact(bar, Id::unique("title-drag"), Sense::click_and_drag());
                if drag.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }
                if drag.double_clicked() {
                    ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
                }
                let painter = ui.painter().clone();
                let cy = bar.center().y;
                let controls_left = bar.right() - 3.0 * CONTROL;
                let chat_right = self.browser.left().map_or(controls_left, |left| left.min(controls_left));

                // The conversations' side: open or close it.
                let side_rect = Rect::from_center_size(pos2(bar.left() + 24.0, cy), Vec2::splat(32.0));
                let (side_glyph, side_hint) = if self.sidebar_open {
                    (glyph::SIDE_CLOSE, text::SIDE_HIDE)
                } else {
                    (glyph::SIDE_OPEN, text::SIDE_SHOW)
                };
                if theme::icon_button_at(ui, side_rect, Id::unique("side-toggle"), side_glyph, side_hint, false)
                    .clicked()
                {
                    action = Some(Action::Sidebar);
                }

                // Halo: the small orb (unless the big one is in the middle), the name.
                let mut x = side_rect.right() + 8.0;
                if !hero {
                    let orb = Rect::from_center_size(pos2(x + 11.0, cy), Vec2::splat(24.0));
                    self.orb.paint(&painter, orb);
                    x = orb.right() + 8.0;
                }
                painter.text(pos2(x, cy), Align2::LEFT_CENTER, "Halo", theme::semibold(14.5), PAPER);

                // Halo's buttons, at the end of the conversation's part.
                let mut right = chat_right - 8.0;
                let mut slot = |width: f32| {
                    let rect = Rect::from_min_max(pos2(right - width, cy - 16.0), pos2(right, cy + 16.0));
                    right -= width + 2.0;
                    rect
                };
                if !self.empty()
                    && theme::icon_button_at(
                        ui,
                        slot(32.0),
                        Id::unique("new-chat"),
                        glyph::ADD,
                        text::NEW_CHAT_HINT,
                        false,
                    )
                    .clicked()
                {
                    action = Some(Action::NewChat);
                }
                let chat_hint = if self.chat_open { text::CHAT_HIDE } else { text::CHAT_SHOW };
                if theme::icon_button_at(
                    ui,
                    slot(32.0),
                    Id::unique("chat-toggle"),
                    glyph::CHAT,
                    chat_hint,
                    self.chat_open,
                )
                .clicked()
                {
                    action = Some(Action::Chat);
                }
                if theme::icon_button_at(
                    ui,
                    slot(32.0),
                    Id::unique("phone"),
                    glyph::PHONE,
                    text::PHONE_HINT,
                    self.phone_open,
                )
                .clicked()
                {
                    action = Some(Action::Phone);
                }
                let wake_hint = if self.wake_on { text::WAKE_ON_HINT } else { text::WAKE_OFF_HINT };
                if theme::icon_button_at(
                    ui,
                    slot(32.0),
                    Id::unique("wake-toggle"),
                    glyph::WAKE,
                    wake_hint,
                    self.wake_on,
                )
                .clicked()
                {
                    action = Some(Action::Wake);
                }
                let open = self.browser.is_open();
                let globe = if open { text::BROWSER_HIDE } else { text::BROWSER_SHOW };
                if theme::icon_button_at(ui, slot(32.0), Id::unique("browser-toggle"), glyph::GLOBE, globe, open)
                    .clicked()
                {
                    action = Some(Action::Browser);
                }
                if self.watcher.newer() {
                    let label = painter.layout_no_wrap(text::UPDATE.into(), theme::semibold(12.5), BG);
                    let rect = slot(label.size().x + 24.0).shrink2(vec2(0.0, 3.0));
                    let response = ui.interact(rect, Id::unique("update"), Sense::click());
                    let fill = if response.hovered() { PAPER } else { CYAN };
                    painter.rect_filled(rect, CornerRadius::same(13), fill);
                    painter.galley(rect.center() - label.size() / 2.0, label, BG);
                    if response.on_hover_text(text::UPDATE_HINT).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        action = Some(Action::Restart);
                    }
                }

                // The browser's tabs, over the browser.
                if let Some(left) = self.browser.left()
                    && left < controls_left - 60.0
                {
                    let strip = Rect::from_min_max(pos2(left, bar.top()), pos2(controls_left - 8.0, bar.bottom()));
                    self.browser.tab_strip(ui, strip);
                }

                // The window's buttons.
                let (size_glyph, size_hint) =
                    if maximized { (glyph::RESTORE, text::RESTORE) } else { (glyph::MAXIMIZE, text::MAXIMIZE) };
                let controls = [
                    (glyph::MINIMIZE, text::MINIMIZE, ViewportCommand::Minimized(true), false),
                    (size_glyph, size_hint, ViewportCommand::Maximized(!maximized), false),
                    (glyph::CLOSE, text::CLOSE, ViewportCommand::Close, true),
                ];
                for (i, (icon, hint, command, close)) in controls.into_iter().enumerate() {
                    let rect =
                        Rect::from_min_size(pos2(controls_left + i as f32 * CONTROL, bar.top()), vec2(CONTROL, TITLE));
                    let response = ui.interact(rect, Id::unique(("window-button", i)), Sense::click());
                    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, hint));
                    let hovered = response.hovered();
                    if hovered {
                        painter.rect_filled(rect, CornerRadius::ZERO, if close { CLOSE_RED } else { SURFACE_HI });
                    }
                    let ink = match (hovered, close) {
                        (true, true) => Color32::WHITE,
                        (true, false) => PAPER,
                        _ => MIST,
                    };
                    theme::paint_glyph(&painter, rect.center(), icon, 10.0, ink);
                    if response.on_hover_text(hint).clicked() {
                        ctx.send_viewport_cmd(command);
                    }
                }
            });
        action
    }

    /// The conversations' side: a panel on the left (`docked`), or floating over the conversation
    /// in a narrow window. It slides in and out.
    fn side(&mut self, ui: &mut egui::Ui, window: Rect, docked: bool) -> Option<Action> {
        let ctx = ui.ctx().clone();
        let time = if motion::reduced() { 0.0 } else { 0.24 };
        let shown = ctx.animate_bool_with_time(Id::unique("side-shown"), self.sidebar_open, time);
        if shown <= 0.0 {
            return None;
        }
        let current = self.conversation.session_id.clone();
        let now = now_ms();
        let mut picked = None;
        if docked {
            let width = (sidebar::WIDTH * motion::ease_out(shown)).round().max(1.0);
            egui::Panel::left("side")
                .exact_size(width)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    let panel = ui.max_rect();
                    let full = Rect::from_min_max(pos2(panel.right() - sidebar::WIDTH, panel.top()), panel.max);
                    ui.set_clip_rect(panel);
                    let footer = self.keys.footer_height(ui.ctx());
                    picked = self.sidebar.ui(ui, full, &self.sessions, current.as_deref(), now, footer);
                    self.keys.footer(ui, Rect::from_min_max(pos2(full.left(), full.bottom() - footer), full.max));
                });
        } else {
            let top = window.top() + TITLE;
            let (full, scrim) = sidebar::place(&ctx, window, top, shown, false);
            if let Some(scrim) = scrim {
                let click = egui::Area::new(Id::unique("side-scrim-click"))
                    .order(egui::Order::Middle)
                    .fixed_pos(scrim.min)
                    .show(&ctx, |ui| ui.allocate_response(scrim.size(), Sense::click()))
                    .inner;
                if click.clicked() {
                    picked = Some(Picked::Close);
                }
            }
            egui::Area::new(Id::unique("side-float")).order(egui::Order::Foreground).fixed_pos(full.min).show(
                &ctx,
                |ui| {
                    ui.set_clip_rect(Rect::from_min_max(pos2(window.left(), top), window.max));
                    let (rect, _) = ui.allocate_exact_size(full.size(), Sense::hover());
                    let footer = self.keys.footer_height(ui.ctx());
                    picked = self.sidebar.ui(ui, rect, &self.sessions, current.as_deref(), now, footer);
                    self.keys.footer(ui, Rect::from_min_max(pos2(rect.left(), rect.bottom() - footer), rect.max));
                },
            );
        }
        match picked? {
            Picked::New => Some(Action::NewChat),
            Picked::Open(id) => Some(Action::Open(id)),
            Picked::Delete(id) => Some(Action::Delete(id)),
            Picked::Close => self.sidebar_open.then_some(Action::Sidebar),
        }
    }

    /// The window's edges resize it (Halo draws its own frame, so it says where they are).
    fn resize_edges(ui: &mut egui::Ui, window: Rect) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().maximized == Some(true) || i.viewport().fullscreen == Some(true)) {
            return;
        }
        const EDGE: f32 = 5.0;
        const CORNER: f32 = 10.0;
        let r = window;
        let zones = [
            (
                Rect::from_min_max(pos2(r.left() + CORNER, r.top()), pos2(r.right() - CORNER, r.top() + 4.0)),
                ResizeDirection::North,
                CursorIcon::ResizeVertical,
            ),
            (
                Rect::from_min_max(pos2(r.left() + CORNER, r.bottom() - EDGE), pos2(r.right() - CORNER, r.bottom())),
                ResizeDirection::South,
                CursorIcon::ResizeVertical,
            ),
            (
                Rect::from_min_max(pos2(r.left(), r.top() + CORNER), pos2(r.left() + EDGE, r.bottom() - CORNER)),
                ResizeDirection::West,
                CursorIcon::ResizeHorizontal,
            ),
            (
                Rect::from_min_max(pos2(r.right() - EDGE, r.top() + CORNER), pos2(r.right(), r.bottom() - CORNER)),
                ResizeDirection::East,
                CursorIcon::ResizeHorizontal,
            ),
            (
                Rect::from_min_size(r.left_top(), Vec2::splat(CORNER)),
                ResizeDirection::NorthWest,
                CursorIcon::ResizeNwSe,
            ),
            (
                Rect::from_min_size(pos2(r.right() - CORNER, r.top()), Vec2::splat(CORNER)),
                ResizeDirection::NorthEast,
                CursorIcon::ResizeNeSw,
            ),
            (
                Rect::from_min_size(pos2(r.left(), r.bottom() - CORNER), Vec2::splat(CORNER)),
                ResizeDirection::SouthWest,
                CursorIcon::ResizeNeSw,
            ),
            (
                Rect::from_min_size(r.right_bottom() - Vec2::splat(CORNER), Vec2::splat(CORNER)),
                ResizeDirection::SouthEast,
                CursorIcon::ResizeNwSe,
            ),
        ];
        let pressed = ctx.input(|i| i.pointer.primary_pressed());
        for (i, (rect, direction, cursor)) in zones.into_iter().enumerate() {
            let response = ui.interact(rect, Id::unique(("window-edge", i)), Sense::drag());
            if response.hovered() {
                ctx.set_cursor_icon(cursor);
                if pressed {
                    ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
                }
            }
        }
    }

    /// The message box, at the bottom: what you write on top, and under it the microphone and
    /// send (stop while Halo works). It glows with your voice while you dictate.
    /// The files going with the next message, each with its X.
    fn chips(&self, ui: &mut egui::Ui) -> Option<Action> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for (index, file) in self.tray.files().iter().enumerate() {
                egui::Frame::new()
                    .fill(SURFACE)
                    .stroke(Stroke::new(1.0, LINE))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(Margin { left: 10, right: 4, top: 4, bottom: 4 })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(RichText::new(glyph::ATTACH.to_string()).font(theme::icon_font(12.0)).color(CYAN));
                            let name = crate::attachments::name_of(file);
                            let shown: String = if name.chars().count() > 32 {
                                name.chars().take(31).chain(['…']).collect()
                            } else {
                                name
                            };
                            ui.label(RichText::new(shown).size(13.0).color(PAPER)).on_hover_text(file);
                            let (rect, response) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                            response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, text::REMOVE_FILE));
                            if response.hovered() {
                                ui.painter().circle_filled(rect.center(), 10.0, SURFACE_HI);
                            }
                            let ink = if response.hovered() { PAPER } else { MIST };
                            theme::paint_glyph(ui.painter(), rect.center(), glyph::CANCEL, 9.0, ink);
                            if response.on_hover_text(text::REMOVE_FILE).clicked() {
                                action = Some(Action::Unattach(index));
                            }
                        });
                    });
            }
        });
        action
    }

    fn composer(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        let mut action = None;
        let id = Id::unique("halo-composer");
        let enabled = !self.needs_key() && !self.offline();
        let asking = self.conversation.pending_question().is_some();
        // While Halo waits for an answer, the button sends it once there is one.
        let busy = self.busy() && !(asking && !self.draft.trim().is_empty());
        let placeholder = match self.dictation.as_ref().map(|d| d.state) {
            // Called by voice the microphone is already open: speak at once.
            Some(voice::State::Starting) if self.hands_free.is_some() => text::LISTEN_PLACEHOLDER,
            Some(voice::State::Starting) => text::VOICE_STARTING,
            Some(voice::State::Finishing) => text::VOICE_FINISHING,
            Some(voice::State::Listening) => text::LISTEN_PLACEHOLDER,
            None if asking => text::ANSWER_PLACEHOLDER,
            None if ui.input(|i| !i.raw.hovered_files.is_empty()) => text::DROP_PLACEHOLDER,
            None => text::PLACEHOLDER,
        };
        let dropping = ui.input(|i| !i.raw.hovered_files.is_empty());
        // Ctrl+V with files or a picture on the clipboard: they are attached (text pastes as always).
        let pasting = ui.input(|i| {
            i.events.iter().any(
                |e| matches!(e, egui::Event::Key { key: Key::V, pressed: true, modifiers, .. } if modifiers.command),
            )
        });
        if pasting && enabled && self.tray.paste() {
            ui.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Paste(_))));
            self.focus_composer = true;
        }
        let listening = self.dictation.as_mut().map(|d| (d.state, d.level()));
        let time = ui.input(|i| i.time);
        egui::Panel::bottom("composer")
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().inner_margin(Margin { left: 0, right: 0, top: 4, bottom: 16 }))
            .show(ui, |ui| {
                column(ui, |ui| {
                    if !self.tray.is_empty() {
                        if let Some(chosen) = self.chips(ui) {
                            action = Some(chosen);
                        }
                        ui.add_space(6.0);
                    }
                    let focused = ui.memory(|m| m.has_focus(id));
                    // Enter sends; Shift+Enter is a new line (the edit's own return key).
                    if focused
                        && !ui.input(|i| i.modifiers.shift)
                        && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
                    {
                        action = Some(Action::Send);
                    }
                    let voice = listening.map(|(_, level)| level);
                    let border = match voice {
                        Some(level) => CYAN.gamma_multiply(0.35 + 0.55 * level),
                        None if dropping => CYAN.gamma_multiply(0.8),
                        None if focused => theme::lerp(LINE, MIST, 0.45),
                        None => LINE,
                    };
                    let shadow = match voice {
                        Some(level) => egui::Shadow {
                            offset: [0, 0],
                            blur: (12.0 + 22.0 * level) as u8,
                            spread: 0,
                            color: CYAN.gamma_multiply(0.1 + 0.3 * level),
                        },
                        None => {
                            egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(70) }
                        }
                    };
                    egui::Frame::new()
                        .fill(SURFACE)
                        .shadow(shadow)
                        .stroke(Stroke::new(1.0, border))
                        .corner_radius(CornerRadius::same(24))
                        .inner_margin(Margin { left: 6, right: 8, top: 8, bottom: 8 })
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            // One row: the text, then (while you dictate) the voice, the microphone
                            // and send. A long text grows the row; the buttons stay at its middle.
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.set_min_height(BUTTON + 6.0);
                                if attach_button(ui, enabled).clicked() {
                                    action = Some(Action::Attach);
                                }
                                ui.add_space(2.0);
                                let wave = if listening.is_some() { WAVE + 4.0 } else { 0.0 };
                                let width = (ui.available_width() - 2.0 * BUTTON - 12.0 - wave).max(40.0);
                                let font = FontId::proportional(15.0);
                                ui.allocate_ui_with_layout(
                                    vec2(width, BUTTON + 6.0),
                                    Layout::top_down_justified(Align::Center),
                                    |ui| {
                                        egui::ScrollArea::vertical()
                                            .id_salt("composer-scroll")
                                            .max_height(180.0)
                                            .auto_shrink([false, true])
                                            // A long text shows its end: the words being written.
                                            .stick_to_bottom(true)
                                            .show(ui, |ui| {
                                                let edit = egui::TextEdit::multiline(&mut self.draft)
                                                    .id(id)
                                                    .frame(egui::Frame::NONE)
                                                    .hint_text(RichText::new(placeholder).color(FAINT))
                                                    .font(font.clone())
                                                    .text_color(PAPER)
                                                    .desired_rows(1)
                                                    .desired_width(f32::INFINITY)
                                                    // One line sits at the row's middle, level with
                                                    // the microphone and send; more lines grow it.
                                                    .min_size(vec2(0.0, BUTTON + 6.0))
                                                    .align(Align2::LEFT_CENTER)
                                                    .margin(Margin { left: 0, right: 8, top: 2, bottom: 2 })
                                                    .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter));
                                                let response = ui.add_enabled(enabled, edit);
                                                // Typing while dictating: what you type wins, and the
                                                // microphone stops (nothing more is written over it).
                                                if response.changed() && self.dictation.take().is_some() {
                                                    self.send_after_dictation = false;
                                                }
                                                if std::mem::take(&mut self.caret_to_end)
                                                    && let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id)
                                                {
                                                    let end = egui::text::CCursor::new(self.draft.chars().count());
                                                    state
                                                        .cursor
                                                        .set_char_range(Some(egui::text::CCursorRange::one(end)));
                                                    state.store(ui.ctx(), id);
                                                    response.scroll_to_me(Some(Align::Max));
                                                }
                                                let nothing_focused = ui.memory(|m| m.focused().is_none());
                                                if enabled
                                                    && (std::mem::take(&mut self.focus_composer) || nothing_focused)
                                                {
                                                    response.request_focus();
                                                }
                                            });
                                    },
                                );
                                if let Some((_, level)) = listening {
                                    voice_wave(ui, level, time);
                                }
                                if mic_button(ui, listening, enabled).clicked() {
                                    action = Some(Action::Mic);
                                }
                                let (hint, can) = if busy {
                                    (text::STOP_HINT, self.conversation.busy())
                                } else {
                                    (
                                        text::SEND_HINT,
                                        enabled && (!self.draft.trim().is_empty() || !self.tray.is_empty()),
                                    )
                                };
                                if send_button(ui, busy, hint, can).clicked() {
                                    action = Some(if busy { Action::Stop } else { Action::Send });
                                }
                            });
                        });
                });
            });
        action
    }
    /// What fills the window under the title bar; `orb_t` is how far the orb alone has come in
    /// (1: only the orb; it falls to 0 as the chat comes back, which then fades in).
    fn body(&mut self, ui: &mut egui::Ui, orb_t: f32) -> Option<Action> {
        let mut action = None;
        let time = ui.input(|i| i.time);
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            if !self.orb_mode() {
                ui.multiply_opacity(1.0 - orb_t);
            }
            if self.offline() {
                self.hero(ui, 220.0, Self::offline_body);
            } else if self.needs_key() {
                action = self.hero(ui, 330.0, Self::key_body);
            } else if self.orb_mode() {
                action = self.orb_body(ui, time, orb_t);
            } else if self.empty() {
                action = self.hero(ui, 260.0, Self::greeting_body);
            } else {
                egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                    column(ui, |ui| {
                        ui.add_space(8.0);
                        let Self { conversation, markdown, pending, notice, round, .. } = self;
                        let mut count = 0;
                        for turn in conversation.turns() {
                            let said = Id::unique(("halo-said", *round, count));
                            if let Some(a) = turn_ui(ui, turn, said, markdown, time) {
                                action = Some(a);
                            }
                            count += 1;
                            ui.add_space(22.0);
                        }
                        if let Some(pending) = pending {
                            motion::appear(ui, Id::unique(("halo-said", *round, count)), |ui| {
                                user_bubble(ui, &pending.text, &[])
                            });
                            ui.add_space(12.0);
                            thinking(ui, text::THINKING, time);
                        }
                        if let Some(notice) = notice {
                            ui.add_space(6.0);
                            ui.add(egui::Label::new(RichText::new(notice.as_str()).size(13.5).color(FAULT)).wrap());
                        }
                        ui.add_space(8.0);
                    });
                    if std::mem::take(&mut self.scroll_to_end) {
                        ui.scroll_to_cursor(Some(Align::BOTTOM));
                    }
                });
            }
        });
        action
    }

    /// The big orb in the middle with something under it.
    fn hero<R>(&mut self, ui: &mut egui::Ui, height: f32, add: impl FnOnce(&mut Self, &mut egui::Ui) -> R) -> R {
        let room = ui.available_height();
        ui.add_space(((room - height) * 0.42).max(12.0));
        let t = motion::since_first_seen(ui, Id::unique(("halo-hero", self.round)), 1.3);
        ui.vertical_centered(|ui| {
            ui.set_max_width((ui.available_width() - 2.0 * SIDE).min(420.0));
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(150.0), Sense::hover());
            if t < 1.0 {
                // Two rings of light go out from the middle, one after the other.
                for (delay, width) in [(0.0, 2.0), (0.18, 1.2)] {
                    let k = ((t - delay) / 0.7).clamp(0.0, 1.0);
                    if k > 0.0 && k < 1.0 {
                        let radius = 20.0 + motion::ease_out(k) * 150.0;
                        let fade = (1.0 - k).powi(2);
                        ui.painter().circle_stroke(
                            rect.center(),
                            radius,
                            Stroke::new(width, CYAN.gamma_multiply(0.55 * fade)),
                        );
                    }
                }
            }
            let grow = motion::ease_out_back((t / 0.75).min(1.0)).max(0.0);
            self.orb.paint(ui.painter(), Rect::from_center_size(rect.center(), rect.size() * (0.35 + 0.65 * grow)));
            ui.add_space(6.0);
            let words = motion::ease_out(((t - 0.35) / 0.65).clamp(0.0, 1.0));
            if words < 1.0 {
                ui.add_space((1.0 - words) * 10.0);
            }
            ui.scope(|ui| {
                ui.multiply_opacity(words);
                add(self, ui)
            })
            .inner
        })
        .inner
    }

    fn greeting_body(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        let mut action = None;
        ui.label(RichText::new(text::GREETING).size(22.0).color(PAPER));
        if let Some(label) = &self.hotkey_label {
            ui.add_space(6.0);
            ui.label(RichText::new(format!("{label} {}", text::HINT_HOTKEY)).size(12.5).color(FAINT));
        }
        // A few things to try, as chips: a click sends it.
        ui.add_space(18.0);
        let enabled = !self.needs_key() && !self.offline();
        // As many chips per line as fit, each line centered.
        let gap = 8.0;
        let room = ui.available_width();
        let mut lines: Vec<(f32, Vec<usize>)> = Vec::new();
        for (i, (_, label, _)) in text::SUGGESTIONS.iter().enumerate() {
            let width = chip_width(ui, label);
            match lines.last_mut() {
                Some((used, items)) if *used + gap + width <= room => {
                    *used += gap + width;
                    items.push(i);
                }
                _ => lines.push((width, vec![i])),
            }
        }
        for (used, items) in lines {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                // The space counts as an item: the gap after it is taken off.
                let left = (room - used) / 2.0 - gap;
                if left > 0.0 {
                    ui.add_space(left);
                }
                for i in items {
                    let (icon, label, ask) = text::SUGGESTIONS[i];
                    if suggestion_chip(ui, icon, label, enabled).clicked() {
                        action = Some(Action::Ask(ask.to_string()));
                    }
                }
            });
            ui.add_space(4.0);
        }
        if let Some(notice) = &self.notice {
            ui.add_space(12.0);
            ui.label(RichText::new(notice.as_str()).size(13.5).color(FAULT));
        }
        action
    }

    fn offline_body(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(text::OFFLINE).size(16.0).color(PAPER));
        if let Some(reason) = &self.offline_reason {
            ui.add_space(4.0);
            ui.label(RichText::new(reason.as_str()).size(12.5).color(MIST));
        }
    }

    fn key_body(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        let mut action = None;
        ui.label(RichText::new(text::KEY_TITLE).size(19.0).color(PAPER));
        ui.add_space(6.0);
        ui.label(RichText::new(text::KEY_BODY).size(13.5).color(MIST));
        ui.add_space(4.0);
        if ui.link(RichText::new(text::KEY_GET).size(13.5).color(CYAN)).clicked() {
            open_url(text::KEY_URL);
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.key_draft)
                    .password(true)
                    .hint_text(text::KEY_PLACEHOLDER)
                    .margin(Margin::symmetric(10, 7))
                    .desired_width(ui.available_width() - 84.0),
            );
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if accent_button(ui, text::KEY_SAVE).clicked() || entered {
                action = Some(Action::SaveKey);
            }
        });
        if let Some(notice) = &self.notice {
            ui.add_space(8.0);
            ui.label(RichText::new(notice.as_str()).size(13.0).color(FAULT));
        }
        action
    }
}

impl App {
    /// Only the orb, big in the middle; under it a caption (what you say, what Halo is doing, the
    /// words it says as it says them, or what went wrong); at the bottom the microphone (on or
    /// mute) and the chat, which fade out while the mouse is away. Touching the orb talks. `fade`
    /// (0 to 1) brings it all in when the chat closes.
    fn orb_body(&mut self, ui: &mut egui::Ui, time: f64, fade: f32) -> Option<Action> {
        let mut action = None;
        let area = ui.max_rect();
        ui.multiply_opacity(fade);
        let controls_y = area.bottom() - 46.0;
        let room = (controls_y - 34.0 - area.top()).max(160.0);
        let size = (area.width().min(room) * 0.62).clamp(140.0, 360.0) * (0.94 + 0.06 * fade);
        let center = pos2(area.center().x, area.top() + room * 0.42);
        let rect = Rect::from_center_size(center, Vec2::splat(size));
        let listening = self.dictation.is_some();
        let speaking = self.speaker.as_ref().is_some_and(Speaker::active);
        let painter = ui.painter().clone();
        if listening {
            // A soft ring that breathes while Halo listens, wider as you speak up.
            let level = self.dictation.as_mut().map_or(0.0, |d| d.level());
            let pulse = 0.5 + 0.5 * (time * 2.4).sin() as f32;
            painter.circle_stroke(
                center,
                size * 0.4 + 8.0 * level + 3.0 * pulse,
                Stroke::new(1.5, CYAN.gamma_multiply(0.18 + 0.35 * level)),
            );
        }
        self.orb.paint(&painter, rect);
        let touch = ui.interact(
            Rect::from_center_size(center, Vec2::splat(size * 0.6)),
            Id::unique("orb-talk"),
            Sense::click(),
        );
        touch.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, text::ORB_TALK));
        if touch.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(text::ORB_TALK).clicked() {
            action = Some(Action::Talk);
        }

        // The caption comes in softly each time what it says changes.
        let (key, mut job) = self.orb_caption(listening, speaking);
        if key != self.caption.0 {
            self.caption = (key, time);
        }
        let k = if motion::reduced() {
            1.0
        } else {
            motion::ease_out(((time - self.caption.1) / 0.3).clamp(0.0, 1.0) as f32)
        };
        if k < 1.0 {
            ui.ctx().request_repaint();
        }
        job.wrap = TextWrapping {
            max_width: (area.width() - 2.0 * SIDE).clamp(120.0, 560.0),
            max_rows: 3,
            ..Default::default()
        };
        job.halign = Align::Center;
        let galley = painter.layout_job(job);
        let top = (center.y + size * 0.4).min(controls_y - 40.0 - galley.size().y);
        let mut caption = painter.clone();
        caption.multiply_opacity(k);
        caption.galley(pos2(center.x, top + (1.0 - k) * 6.0), galley, PAPER);

        // The microphone and the chat, at the bottom: clear while the mouse is near (or Halo is
        // busy with you), faint otherwise.
        let mic = Rect::from_center_size(pos2(center.x - 30.0, controls_y), Vec2::splat(44.0));
        let chat = Rect::from_center_size(pos2(center.x + 30.0, controls_y), Vec2::splat(44.0));
        let near = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| p.distance(pos2(center.x, controls_y)) < 150.0);
        let shown = ui.ctx().animate_bool_with_time(Id::unique("orb-controls"), near || listening || self.busy(), 0.3);
        let show_alpha = 0.16 + 0.84 * shown;
        let muted = !self.wake_on;

        let response = ui.interact(mic, Id::unique("orb-mute"), Sense::click());
        let lift = if response.hovered() { SURFACE_HI } else { SURFACE };
        let stroke = if muted { FAULT.gamma_multiply(0.6 * show_alpha) } else { LINE.gamma_multiply(show_alpha) };
        let ink = if muted { FAULT.gamma_multiply(show_alpha) } else { PAPER.gamma_multiply(show_alpha) };
        painter.circle_filled(mic.center(), 21.0, lift.gamma_multiply(show_alpha));
        painter.circle_stroke(mic.center(), 21.0, Stroke::new(1.0, stroke));
        theme::paint_glyph(&painter, mic.center(), glyph::MIC, 16.0, ink);
        if muted {
            let d = vec2(9.0, -9.0);
            painter
                .line_segment([mic.center() - d, mic.center() + d], Stroke::new(2.0, FAULT.gamma_multiply(show_alpha)));
        }
        let hint = if muted { text::UNMUTE } else { text::MUTE };
        response.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, !muted, hint));
        if response.on_hover_text(hint).on_hover_cursor(CursorIcon::PointingHand).clicked() {
            action = Some(Action::Mute);
        }

        let response = ui.interact(chat, Id::unique("orb-chat"), Sense::click());
        let lift = if response.hovered() { SURFACE_HI } else { SURFACE };
        painter.circle_filled(chat.center(), 21.0, lift.gamma_multiply(show_alpha));
        painter.circle_stroke(chat.center(), 21.0, Stroke::new(1.0, LINE.gamma_multiply(show_alpha)));
        theme::paint_glyph(&painter, chat.center(), glyph::CHAT, 16.0, PAPER.gamma_multiply(show_alpha));
        response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, text::CHAT_SHOW));
        if response.on_hover_text(text::CHAT_SHOW).on_hover_cursor(CursorIcon::PointingHand).clicked() {
            action = Some(Action::Chat);
        }
        action
    }

    /// What the caption under the orb says now, and a key that changes when it should come in
    /// anew (not with every word you say, but with each step Halo takes and each piece it says).
    fn orb_caption(&self, listening: bool, speaking: bool) -> (u64, LayoutJob) {
        use std::hash::{Hash, Hasher};
        let key = |what: &dyn Fn(&mut std::collections::hash_map::DefaultHasher)| {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            what(&mut hasher);
            hasher.finish()
        };
        let plain = |text: &str, color: Color32| {
            LayoutJob::simple(text.to_string(), FontId::proportional(16.0), color, f32::INFINITY)
        };
        if let Some(notice) = &self.notice {
            return (key(&|h| ("notice", notice).hash(h)), plain(notice, FAULT));
        }
        if listening {
            let words = self.draft.trim();
            let job =
                if words.is_empty() { plain(text::ORB_LISTENING, CYAN) } else { plain(&last_words(words, 120), PAPER) };
            return (key(&|h| "listening".hash(h)), job);
        }
        if self.busy() {
            // The step Halo is taking, in its own words ("abrir youtube.com"), or that it thinks.
            let doing = self.conversation.latest().and_then(|turn| {
                turn.steps.iter().rev().find_map(|step| match step {
                    Step::Tool(tool) if matches!(tool.state, ToolState::Running | ToolState::Waiting) => {
                        Some(tool.summary.clone())
                    }
                    _ => None,
                })
            });
            let line = match doing {
                Some(doing) if !doing.trim().is_empty() => format!("{}…", sentence_case(doing.trim())),
                _ if matches!(self.phase(), Phase::Acting) => text::ORB_WORKING.to_string(),
                _ => text::ORB_THINKING.to_string(),
            };
            return (key(&|h| ("busy", &line).hash(h)), plain(&line, MIST));
        }
        if speaking && let Some(speaker) = &self.speaker {
            // The words as they are said: what is said so far bright, the rest of the piece faint.
            let (piece, said, coming) = spoken_caption(speaker.words(), speaker.progress().unwrap_or(0.0));
            let mut job = LayoutJob::default();
            let format = |color| egui::TextFormat { font_id: FontId::proportional(17.0), color, ..Default::default() };
            job.append(&said, 0.0, format(PAPER));
            job.append(&coming, 0.0, format(FAINT));
            return (key(&|h| ("speak", speaker.words(), piece).hash(h)), job);
        }
        let failed = self
            .conversation
            .latest()
            .filter(|t| matches!(t.status, Status::Finished(RunOutcome::Failed | RunOutcome::Limit)))
            .and_then(|t| t.message.clone());
        if let Some(message) = failed {
            return (key(&|h| ("failed", &message).hash(h)), plain(&message, FAULT));
        }
        let hint = if self.wake_on { text::ORB_IDLE } else { text::ORB_MUTED };
        (key(&|h| ("idle", hint).hash(h)), plain(hint, FAINT))
    }
}

/// `text` with its first letter capital.
fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// The words said out loud split in pieces of about a sentence (a short sentence joins the next;
/// none is longer than [`PIECE`] characters, if its words allow): the caption shows one at a time.
fn caption_pieces(words: &str) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut current = String::new();
    for word in words.split_whitespace() {
        if !current.is_empty() && current.chars().count() + 1 + word.chars().count() > PIECE {
            pieces.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
        if word.ends_with(['.', '!', '?', '…', ':']) && current.chars().count() >= 40 {
            pieces.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        pieces.push(current);
    }
    pieces
}

/// The longest piece of the spoken caption, in characters.
const PIECE: usize = 150;

/// The piece of `words` being said once `progress` (0 to 1) of them is said: its number, what of
/// it is said (up to the end of the word being said) and what is still to come.
fn spoken_caption(words: &str, progress: f32) -> (usize, String, String) {
    let pieces = caption_pieces(words);
    let total: usize = pieces.iter().map(|p| p.chars().count()).sum();
    let mut at = (progress.clamp(0.0, 1.0) * total as f32).round() as usize;
    for (i, piece) in pieces.iter().enumerate() {
        let length = piece.chars().count();
        if at < length || i + 1 == pieces.len() {
            let chars: Vec<char> = piece.chars().collect();
            let mut said = at.min(length);
            if said > 0 {
                while said < length && !chars[said].is_whitespace() {
                    said += 1;
                }
            }
            return (i, chars[..said].iter().collect(), chars[said..].iter().collect());
        }
        at -= length;
    }
    (0, String::new(), String::new())
}
/// The end of a long text, for one or two lines.
fn last_words(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let tail: String = text.chars().skip(count - max).collect();
    format!("…{}", tail.split_once(' ').map_or(tail.as_str(), |(_, rest)| rest))
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain(ctx);
        self.keys.tick(ctx);
        if self.browser.logic(ctx) {
            self.make_room(ctx);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let window = ui.max_rect();
        let mut actions = Vec::new();
        actions.extend(self.keys(&ctx));
        if self.browser.shortcuts(&ctx) {
            self.make_room(&ctx);
        }
        self.track_window(&ctx);

        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32();
        self.last_frame = now;
        let phase = self.phase();
        if self.speaker.as_ref().is_some_and(|s| !s.active()) {
            self.speaker = None;
            // The answer was said: what you say next goes on the conversation.
            if std::mem::take(&mut self.listen_after) {
                self.listen_hands_free(&ctx, None, true);
            }
        }
        let voice = match (&self.dictation, &self.speaker) {
            (Some(dictation), _) => dictation.shown_level(),
            (None, Some(speaker)) => speaker.level(),
            (None, None) => 0.0,
        };
        self.orb.hear(voice, dt);
        self.orb.step(phase, dt, motion::reduced());

        // Panels: the title bar across the top, the browser on the right under it, then the
        // message box, then the conversation takes what is left. The window's edges go last, on
        // top of everything.
        actions.extend(self.title_bar(ui));
        let docked = window.width() >= sidebar::DOCK_FROM;
        if docked != self.sidebar_docked {
            self.sidebar_docked = docked;
            // The window got narrow with the side open: it would cover the conversation.
            if !docked {
                self.sidebar_open = false;
            }
        }
        if docked {
            actions.extend(self.side(ui, window, true));
        }
        self.browser.ui(ui);
        // The lights behind the conversation and the message box, brighter while Halo is at work
        // or hears you.
        let busy_glow = match phase {
            Phase::Thinking | Phase::Writing | Phase::Acting => 1.55,
            Phase::Approval => 1.3,
            _ => 1.0,
        };
        let target = busy_glow + 0.9 * voice;
        self.glow += (target - self.glow) * (1.0 - (-dt * 2.5).exp());
        let lights_time = if motion::reduced() { 0.0 } else { ui.input(|i| i.time) };
        backdrop::paint(ui.painter(), ui.available_rect_before_wrap(), lights_time, self.glow);
        // The chat and the orb alone take turns softly: what comes in fades in.
        let orb_shown = self.orb_mode();
        let orb_t = if motion::reduced() {
            if orb_shown { 1.0 } else { 0.0 }
        } else {
            ctx.animate_bool_with_time(Id::unique("halo-orb-mode"), orb_shown, 0.35)
        };
        if !orb_shown {
            let opacity = ui.opacity();
            ui.set_opacity(opacity * (1.0 - orb_t));
            actions.extend(self.composer(ui));
            ui.set_opacity(opacity);
        }
        actions.extend(self.body(ui, orb_t));
        if !docked {
            actions.extend(self.side(ui, window, false));
        }
        Self::resize_edges(ui, window);
        if self.phone_open {
            crate::phone::panel::show(&ctx, &self.phone, &mut self.phone_open);
        }
        self.keys.window(&ctx);
        let asking = crate::phone::panel::requests(&ctx, &self.phone);
        if asking
            && !self.phone_asking
            && let Some(hwnd) = self.hwnd
            && !window::is_in_front(hwnd)
        {
            window::flash(hwnd);
        }
        self.phone_asking = asking;
        for action in actions {
            self.act(&ctx, action);
        }
        crate::pointer::overlay(&ctx);

        // Links in answers come from the model: only http(s), opened by Windows.
        ctx.output_mut(|o| {
            o.commands.retain(|command| match command {
                OutputCommand::OpenUrl(url) => {
                    open_url(&url.url);
                    false
                }
                _ => true,
            });
        });
        self.schedule_repaint(&ctx, phase);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // The UI paints its own opaque panels. Keeping the clear transparent lets the separate
        // click-through cursor viewport show the desktop below it instead of a full-screen fill.
        [0.0, 0.0, 0.0, 0.0]
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        halo_tools::desktop::cursor::detach_overlay();
        self.saved.store(&self.state_file);
        self.browser.close();
        if let Some(gl) = gl {
            self.orb.destroy(gl);
        }
    }
}

// ---- pieces of the conversation ----

/// One turn: what was said (`said` keys its animation, the same as while it was being sent),
/// then Halo's steps, words and questions.
fn turn_ui(ui: &mut egui::Ui, turn: &Turn, said: Id, markdown: &mut CommonMarkCache, time: f64) -> Option<Action> {
    let mut action = None;
    motion::appear(ui, said, |ui| match &turn.client {
        Some(_) => client_line(ui, &turn.text),
        None => user_bubble(ui, &turn.text, &turn.files),
    });
    ui.add_space(12.0);
    let mut waiting = false;
    let steps = &turn.steps;
    let mut i = 0;
    while i < steps.len() {
        match &steps[i] {
            Step::Tool(_) => {
                // Steps one after another make one timeline.
                let start = i;
                let mut run = Vec::new();
                while let Some(Step::Tool(tool)) = steps.get(i) {
                    run.push(tool);
                    i += 1;
                }
                // The last steps of a run still going may get more: they stay open.
                let live = turn.running() && i == steps.len();
                let (picked, asked) = steps_ui(ui, &turn.run_id, start, &run, live, time);
                action = picked.or(action);
                waiting |= asked;
                ui.add_space(6.0);
                continue;
            }
            Step::Text(answer) => {
                motion::appear(ui, Id::unique(("halo-words", &turn.run_id, i)), |ui| {
                    ui.visuals_mut().override_text_color = Some(PAPER);
                    // Each answer its own ids (its tables and code blocks keep their state apart).
                    ui.push_id(("halo-words", &turn.run_id, i), |ui| {
                        CommonMarkViewer::new().show(ui, markdown, answer);
                    });
                });
            }
            Step::Question(question) => {
                waiting |= question.open;
                let picked = motion::appear(ui, Id::unique(("halo-question", &turn.run_id, i)), |ui| {
                    question_card(ui, question)
                });
                action = picked.or(action);
            }
        }
        i += 1;
    }
    match turn.status {
        Status::Running => {
            let acting = matches!(
                steps.last(),
                Some(Step::Tool(tool)) if matches!(tool.state, ToolState::Running | ToolState::Waiting)
            );
            if let Some(at) = turn.retry_at_ms {
                let seconds = at.saturating_sub(now_ms()).div_ceil(1000);
                ui.label(RichText::new(text::gemini_busy(seconds)).size(13.0).color(MIST));
            } else if !waiting && !acting && !matches!(steps.last(), Some(Step::Text(_))) {
                thinking(ui, text::THINKING, time);
            }
        }
        Status::Finished(RunOutcome::Done)
            if turn.model == halo_agent::instant::MODEL || turn.model == halo_agent::commands::MODEL =>
        {
            let line = if turn.model == halo_agent::instant::MODEL { text::INSTANT } else { text::LEARNED };
            ui.add_space(2.0);
            ui.label(RichText::new(line).size(12.0).color(FAINT));
        }
        Status::Finished(RunOutcome::Done) => {}
        Status::Finished(outcome) => {
            let (line, color) = match outcome {
                RunOutcome::Cancelled => (text::CANCELLED.to_string(), MIST),
                RunOutcome::Limit => (turn.message.clone().unwrap_or_else(|| text::FAILED.into()), MIST),
                _ => (turn.message.clone().unwrap_or_else(|| text::FAILED.into()), FAULT),
            };
            ui.add_space(2.0);
            ui.add(egui::Label::new(RichText::new(line).size(13.5).color(color)).wrap());
        }
    }
    if !turn.running() {
        let files = changes::summary(steps.iter().filter_map(|s| match s {
            Step::Tool(tool) => Some(tool),
            _ => None,
        }));
        if !files.is_empty() {
            ui.add_space(8.0);
            motion::appear(ui, Id::unique(("halo-changes-card", &turn.run_id)), |ui| {
                changes::summary_card(ui, &turn.run_id, &files)
            });
        }
    }
    if turn.status == Status::Finished(RunOutcome::Done) {
        ui.add_space(4.0);
        action = answer_actions(ui, turn).or(action);
    }
    action
}

/// What you said: on the right, in a soft bubble.
/// The paperclip: shows files to Halo.
fn attach_button(ui: &mut egui::Ui, enabled: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::splat(BUTTON), if enabled { Sense::click() } else { Sense::hover() });
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, enabled, text::ATTACH_HINT));
    let painter = ui.painter();
    let hovered = enabled && response.hovered();
    if hovered {
        painter.circle_filled(rect.center(), 16.0, SURFACE_HI);
    }
    let ink = if !enabled {
        FAINT
    } else if hovered {
        PAPER
    } else {
        MIST
    };
    theme::paint_glyph(painter, rect.center(), glyph::ATTACH, 14.5, ink);
    if response.has_focus() {
        painter.circle_stroke(rect.center(), 18.0, Stroke::new(1.5, CYAN));
    }
    response.on_hover_text(text::ATTACH_HINT)
}

fn user_bubble(ui: &mut egui::Ui, said: &str, files: &[String]) {
    ui.with_layout(Layout::top_down(Align::Min), |ui| {
        let max = (ui.available_width() * 0.85).max(120.0);
        egui::Frame::new()
            .fill(SURFACE_HI)
            .corner_radius(CornerRadius { nw: 18, ne: 18, sw: 6, se: 18 })
            .inner_margin(Margin::symmetric(14, 9))
            .show(ui, |ui| {
                ui.set_max_width(max);
                ui.add(egui::Label::new(RichText::new(said).size(15.0).color(PAPER)).wrap());
                for file in files {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(RichText::new(glyph::ATTACH.to_string()).font(theme::icon_font(12.0)).color(CYAN));
                        ui.add(egui::Label::new(RichText::new(file).size(13.0).color(MIST)).truncate());
                    });
                }
            });
    });
}

/// Another program is using Halo ("Claude Code está usando o Halo"): a quiet line, not a bubble,
/// since the user did not say it.
fn client_line(ui: &mut egui::Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(theme::glyph::PLUG.to_string()).font(theme::icon_font(14.0)).color(CYAN));
        ui.add_space(4.0);
        ui.label(RichText::new(text).size(14.0).color(MIST));
    });
}

/// Halo is thinking: a small spinner and the words, with a light passing over them.
fn thinking(ui: &mut egui::Ui, words: &str, time: f64) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
    let painter = ui.painter();
    let center = pos2(rect.left() + 11.0, rect.center().y);
    theme::spinner(painter, center, 6.5, CYAN, time);
    let galley =
        painter.layout_job(theme::shimmer(words, FontId::proportional(13.5), MIST.gamma_multiply(0.8), PAPER, time));
    painter.galley(pos2(rect.left() + 30.0, center.y - galley.size().y / 2.0), galley, MIST);
}

/// A run of steps, as a timeline: one line per step (its icon on the line, what Halo did, a
/// detail, how long it took). A finished run of many steps folds into one line ("6 passos · 12 s")
/// that opens with a click. Returns what was picked in an approval card, and whether one is open.
fn steps_ui(
    ui: &mut egui::Ui,
    run_id: &str,
    index: usize,
    steps: &[&ToolStep],
    live: bool,
    time: f64,
) -> (Option<Action>, bool) {
    let mut action = None;
    let mut waiting = false;
    let finished = steps.iter().all(|s| !matches!(s.state, ToolState::Running | ToolState::Waiting));
    let id = Id::unique(("halo-steps", run_id, index));
    let foldable = finished && !live && steps.len() > FOLD_AFTER;
    let mut open = !foldable || ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false));
    // The line that joins the icons goes under them: its place is kept now, drawn at the end.
    let line = ui.painter().add(egui::Shape::Noop);
    let mut centers = Vec::new();
    if foldable {
        let started = steps.iter().filter_map(|s| s.started_ms).min();
        let ended = steps.iter().filter_map(|s| s.finished_ms).max();
        let ms = started.zip(ended).map(|(a, b)| b.saturating_sub(a));
        let failed = steps.iter().filter(|s| s.state == ToolState::Error).count();
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
        let painter = ui.painter();
        let center = pos2(rect.left() + 11.0, rect.center().y);
        let hovered = response.hovered();
        painter.circle_filled(center, 11.0, SURFACE);
        painter.circle_stroke(center, 10.5, Stroke::new(1.0, if hovered { MIST } else { LINE }));
        let chevron = if open { glyph::CHEVRON_DOWN } else { glyph::CHEVRON_RIGHT };
        theme::paint_glyph(painter, center, chevron, 9.0, if hovered { PAPER } else { MIST });
        let summary = painter.text(
            pos2(rect.left() + 30.0, center.y),
            Align2::LEFT_CENTER,
            text::steps_done(steps.len(), ms),
            FontId::proportional(13.5),
            if hovered { PAPER } else { MIST },
        );
        if failed > 0 {
            let errors = if failed == 1 { "1 erro".to_string() } else { format!("{failed} erros") };
            painter.text(
                pos2(summary.right() + 8.0, center.y),
                Align2::LEFT_CENTER,
                errors,
                FontId::proportional(13.0),
                FAULT,
            );
        }
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            open = !open;
            ui.data_mut(|d| d.insert_temp(id, open));
        }
        centers.push(center);
    }
    if open {
        for tool in steps {
            centers.push(motion::appear(ui, Id::unique(("halo-step", &tool.call_id)), |ui| step_row(ui, tool, time)));
            if tool.state == ToolState::Waiting {
                waiting = true;
                ui.add_space(4.0);
                action = approval_card(ui, tool).or(action);
                ui.add_space(4.0);
            }
        }
    }
    if let (Some(first), Some(last)) = (centers.first(), centers.last())
        && centers.len() > 1
    {
        ui.painter().set(line, egui::Shape::line_segment([*first, *last], Stroke::new(1.0, LINE)));
    }
    (action, waiting)
}

/// One step of the timeline. Returns the middle of its icon (where the timeline's line passes).
fn step_row(ui: &mut egui::Ui, tool: &ToolStep, time: f64) -> Pos2 {
    let running = tool.state == ToolState::Running;
    let (icon, verb, detail) =
        text::step(&tool.tool, &tool.args, &tool.summary, running || tool.state == ToolState::Waiting);
    let change = changes::of(tool);
    let sense = if change.is_some() { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), sense);
    let painter = ui.painter().clone();
    let center = pos2(rect.left() + 11.0, rect.center().y);
    let diff_id = Id::unique(("halo-diff", &tool.call_id));
    let mut diff_open = change.is_some() && ui.data(|d| d.get_temp::<bool>(diff_id).unwrap_or(false));
    if change.is_some() && response.hovered() {
        painter.rect_filled(rect.expand2(vec2(4.0, 0.0)), CornerRadius::same(8), SURFACE_HI.gamma_multiply(0.7));
    }
    let (ring, ink, words) = match tool.state {
        ToolState::Running => (CYAN.gamma_multiply(0.35), CYAN, PAPER),
        ToolState::Waiting => (AMBER.gamma_multiply(0.6), AMBER, AMBER),
        ToolState::Ok => (LINE, MIST, MIST),
        ToolState::Error => (FAULT.gamma_multiply(0.6), FAULT, FAULT),
        ToolState::Denied => (LINE, FAINT, FAINT),
    };
    painter.circle_filled(center, 11.0, SURFACE);
    painter.circle_stroke(center, 10.5, Stroke::new(1.0, ring));
    if running {
        theme::spinner(&painter, center, 10.5, CYAN, time);
    }
    theme::paint_glyph(&painter, center, icon, 11.0, ink);

    // How long it took (or has taken so far), at the end of the line.
    let mut right = rect.right();
    let took = match (tool.started_ms, tool.finished_ms) {
        // Instant steps show no time.
        (Some(start), Some(end)) => Some(end.saturating_sub(start)).filter(|&ms| ms >= 100),
        (Some(start), None) if running => Some(now_ms().saturating_sub(start)).filter(|&ms| ms >= 1000),
        _ => None,
    };
    if let Some(ms) = took {
        let at = painter.text(
            pos2(right, center.y),
            Align2::RIGHT_CENTER,
            text::duration(ms),
            FontId::monospace(11.5),
            FAINT,
        );
        right = at.left() - 12.0;
    }
    if let Some(change) = &change {
        right = changes::paint_counts(&painter, right, center.y, change.added, change.removed) - 12.0;
    }
    let x = rect.left() + 30.0;
    let font = FontId::proportional(13.5);
    let mut job = if running {
        theme::shimmer(&verb, font, MIST.gamma_multiply(0.85), PAPER, time)
    } else {
        LayoutJob::simple_singleline(verb, font, words)
    };
    job.wrap = TextWrapping::truncate_at_width((right - x).max(0.0));
    let galley = painter.layout_job(job);
    let detail_at = x + galley.size().x + 8.0;
    painter.galley(pos2(x, center.y - galley.size().y / 2.0), galley, words);
    let detail = if tool.state == ToolState::Denied { format!("{detail} · negado") } else { detail };
    if !detail.is_empty() && detail_at < right - 24.0 {
        let room = Rect::from_min_max(pos2(detail_at, rect.top()), pos2(right, rect.bottom()));
        theme::paint_clipped(&painter, room, &detail, FontId::monospace(12.5), FAINT);
    }
    let response = if change.is_some() { response.on_hover_cursor(CursorIcon::PointingHand) } else { response };
    if response.clicked() {
        diff_open = !diff_open;
        ui.data_mut(|d| d.insert_temp(diff_id, diff_open));
    }
    if !tool.summary.is_empty() {
        response.on_hover_text(tool.summary.as_str());
    }
    if let Some(change) = &change
        && diff_open
    {
        ui.horizontal(|ui| {
            ui.add_space(30.0);
            ui.vertical(|ui| changes::diff_view(ui, diff_id.with("lines"), change));
        });
        ui.add_space(4.0);
    }
    if tool.state == ToolState::Error
        && let Some(note) = &tool.note
    {
        ui.horizontal(|ui| {
            ui.add_space(30.0);
            ui.add(egui::Label::new(RichText::new(note.as_str()).size(12.5).color(FAULT)).wrap());
        });
    }
    center
}

/// Halo's question: said like the rest of its words, with the answers to pick as buttons. Once
/// answered, the answer shows as your reply.
fn question_card(ui: &mut egui::Ui, question: &QuestionStep) -> Option<Action> {
    let mut action = None;
    ui.add_space(2.0);
    ui.add(egui::Label::new(RichText::new(question.question.as_str()).size(15.0).color(PAPER)).wrap());
    if question.open {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            for (i, option) in question.options.iter().enumerate() {
                let (fill, ink, stroke) =
                    if i == 0 { (CYAN, BG, Stroke::NONE) } else { (SURFACE_HI, PAPER, Stroke::new(1.0, LINE)) };
                let button = egui::Button::new(RichText::new(option.as_str()).size(14.0).color(ink))
                    .fill(fill)
                    .stroke(stroke)
                    .corner_radius(CornerRadius::same(16))
                    .min_size(Vec2::new(0.0, 32.0));
                if ui.add(button).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    action = Some(Action::Reply(option.clone()));
                }
            }
        });
        ui.label(RichText::new(text::ANSWER_HINT).size(12.0).color(FAINT));
    } else if let Some(answer) = &question.answer {
        ui.add_space(6.0);
        user_bubble(ui, answer, &[]);
        ui.add_space(4.0);
    }
    action
}

fn approval_card(ui: &mut egui::Ui, tool: &ToolStep) -> Option<Action> {
    let mut action = None;
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(255, 181, 71, 18))
        .stroke(Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 181, 71, 80)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(text::approval_title(&tool.tool)).size(14.0).color(AMBER));
            ui.add(egui::Label::new(RichText::new(&tool.summary).monospace().size(12.5).color(PAPER)).wrap());
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let deny = egui::Button::new(RichText::new(format!("{}  Esc", text::DENY)).size(13.0).color(PAPER))
                    .fill(SURFACE_HI);
                if ui.add(deny).clicked() {
                    action = Some(Action::Approve(false));
                }
                let allow =
                    egui::Button::new(RichText::new(format!("{}  Ctrl+Enter", text::ALLOW)).size(13.0).color(BG))
                        .fill(AMBER);
                if ui.add(allow).clicked() {
                    action = Some(Action::Approve(true));
                }
            });
        });
    action
}

// ---- small widgets ----

/// Lays `add` out in the conversation's column: centered, at most [`COLUMN`] wide.
fn column<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let full = ui.available_width();
    let width = (full - 2.0 * SIDE).clamp(0.0, COLUMN);
    let left = ((full - width) / 2.0).floor();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(left);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            ui.set_width(width);
            add(ui)
        })
        .inner
    })
    .inner
}

fn chip_width(ui: &egui::Ui, label: &str) -> f32 {
    ui.painter().layout_no_wrap(label.to_string(), FontId::proportional(13.0), PAPER).size().x + 44.0
}

/// A suggestion on the greeting screen: an icon and a few words, in a rounded chip.
fn suggestion_chip(ui: &mut egui::Ui, icon: char, label: &str, enabled: bool) -> egui::Response {
    let font = FontId::proportional(13.0);
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, PAPER);
    let size = vec2(chip_width(ui, label), 32.0);
    let (rect, response) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let hovered = enabled && response.hovered();
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(16),
        if hovered { SURFACE_HI } else { SURFACE },
        Stroke::new(1.0, if hovered { CYAN.gamma_multiply(0.5) } else { LINE }),
        egui::StrokeKind::Inside,
    );
    theme::paint_glyph(
        painter,
        pos2(rect.left() + 18.0, rect.center().y),
        icon,
        12.0,
        if hovered { CYAN } else { MIST },
    );
    let ink = if hovered { PAPER } else { MIST };
    painter.galley(pos2(rect.left() + 32.0, rect.center().y - galley.size().y / 2.0), galley, ink);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Under a finished answer: copy it, or ask the same again.
fn answer_actions(ui: &mut egui::Ui, turn: &Turn) -> Option<Action> {
    let mut action = None;
    let words: Vec<&str> = turn
        .steps
        .iter()
        .filter_map(|s| match s {
            Step::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let copied_id = Id::unique(("halo-copied", &turn.run_id));
    let now = ui.input(|i| i.time);
    let copied = ui.data(|d| d.get_temp::<f64>(copied_id)).is_some_and(|at| now - at < 1.6);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let small = |ui: &mut egui::Ui, icon: char, label: &str| {
            let galley = ui.painter().layout_no_wrap(label.to_string(), FontId::proportional(12.0), MIST);
            let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x + 30.0, 24.0), Sense::click());
            let hovered = response.hovered();
            if hovered {
                ui.painter().rect_filled(rect, CornerRadius::same(8), SURFACE_HI);
            }
            let ink = if hovered { PAPER } else { FAINT };
            theme::paint_glyph(ui.painter(), pos2(rect.left() + 12.0, rect.center().y), icon, 11.0, ink);
            ui.painter().galley(pos2(rect.left() + 24.0, rect.center().y - galley.size().y / 2.0), galley, ink);
            response.on_hover_cursor(CursorIcon::PointingHand)
        };
        if !words.is_empty() {
            let label = if copied { text::COPIED } else { text::COPY };
            if small(ui, glyph::COPY, label).clicked() {
                ui.ctx().copy_text(words.join("\n\n"));
                ui.data_mut(|d| d.insert_temp(copied_id, now));
            }
        }
        if turn.client.is_none() && small(ui, glyph::SYNC, text::ASK_AGAIN).clicked() {
            action = Some(Action::Ask(turn.text.clone()));
        }
    });
    if copied {
        ui.ctx().request_repaint_after(Duration::from_millis(400));
    }
    action
}

/// The microphone, beside send. Off: just its icon. Listening: a solid cyan disc with a ring that
/// follows your voice. Connecting or writing the last words: a turning arc.
fn mic_button(ui: &mut egui::Ui, listening: Option<(voice::State, f32)>, enabled: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::splat(BUTTON), if enabled { Sense::click() } else { Sense::hover() });
    response.widget_info(|| WidgetInfo::selected(egui::Role::Button, enabled, listening.is_some(), text::MIC));
    let painter = ui.painter();
    let center = rect.center();
    let hovered = enabled && response.hovered();
    match listening {
        None => {
            if hovered {
                painter.circle_filled(center, 16.0, SURFACE_HI);
            }
            let ink = if !enabled {
                FAINT
            } else if hovered {
                PAPER
            } else {
                MIST
            };
            theme::paint_glyph(painter, center, glyph::MIC, 14.5, ink);
        }
        Some((voice::State::Listening, level)) => {
            painter.circle_stroke(
                center,
                16.0 + level * 4.0,
                Stroke::new(1.5, CYAN.gamma_multiply(0.25 + 0.5 * level)),
            );
            painter.circle_filled(center, 15.0, if hovered { theme::lerp(CYAN, PAPER, 0.3) } else { CYAN });
            theme::paint_glyph(painter, center, glyph::MIC, 14.5, BG);
        }
        Some(_) => {
            painter.circle_filled(center, 15.0, CYAN.gamma_multiply(0.12));
            theme::spinner(painter, center, 15.0, CYAN, ui.input(|i| i.time));
            theme::paint_glyph(painter, center, glyph::MIC, 14.5, CYAN);
        }
    }
    if response.has_focus() {
        painter.circle_stroke(center, 18.0, Stroke::new(1.5, CYAN));
    }
    let hint = if listening.is_some() { text::MIC_STOP_HINT } else { text::MIC_HINT };
    let response = response.on_hover_text(hint);
    if enabled { response.on_hover_cursor(CursorIcon::PointingHand) } else { response }
}

/// Send: a white disc with an arrow once there is something to send; a stop square while Halo
/// works; a dim disc otherwise.
fn send_button(ui: &mut egui::Ui, stop: bool, hint: &str, enabled: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::splat(BUTTON), if enabled { Sense::click() } else { Sense::hover() });
    let label = if stop { text::STOP } else { text::SEND };
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let painter = ui.painter();
    let center = rect.center();
    let hovered = enabled && response.hovered();
    let (fill, ink) =
        if enabled { (if hovered { theme::lerp(PAPER, CYAN, 0.3) } else { PAPER }, BG) } else { (SURFACE_HI, FAINT) };
    painter.circle_filled(center, 15.0, fill);
    if stop {
        painter.rect_filled(Rect::from_center_size(center, Vec2::splat(10.0)), CornerRadius::same(2), ink);
    } else {
        let stroke = Stroke::new(2.0, ink);
        let tip = center + Vec2::new(0.0, -6.0);
        painter.line_segment([center + Vec2::new(0.0, 6.0), tip], stroke);
        painter.line_segment([tip + Vec2::new(-5.0, 5.0), tip], stroke);
        painter.line_segment([tip + Vec2::new(5.0, 5.0), tip], stroke);
    }
    if response.has_focus() {
        painter.circle_stroke(center, 18.0, Stroke::new(1.5, CYAN));
    }
    let response = response.on_hover_text(hint);
    if enabled { response.on_hover_cursor(CursorIcon::PointingHand) } else { response }
}

/// While dictating, beside the microphone: a few bars that move with your voice.
fn voice_wave(ui: &mut egui::Ui, level: f32, time: f64) {
    let (rect, _) = ui.allocate_exact_size(vec2(WAVE, BUTTON), Sense::hover());
    let painter = ui.painter();
    let bars = 8;
    for i in 0..bars {
        let phase = time as f32 * 7.0 + i as f32 * 0.9;
        let swing = 0.35 + 0.65 * phase.sin().abs();
        let height = 3.0 + 16.0 * level * swing;
        let x = rect.left() + 4.0 + i as f32 * 5.0;
        let bar = Rect::from_center_size(pos2(x, rect.center().y), vec2(2.5, height));
        painter.rect_filled(bar, CornerRadius::same(2), CYAN.gamma_multiply(0.45 + 0.55 * level));
    }
}
fn accent_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(13.5).color(BG))
            .fill(CYAN)
            .corner_radius(CornerRadius::same(8))
            .min_size(Vec2::new(72.0, 32.0)),
    )
}

fn window_handle(cc: &eframe::CreationContext<'_>) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

/// Opens a web link in the default browser. Only http(s): links in answers come from the model.
pub(crate) fn open_url(url: &str) {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) || url.chars().any(char::is_control) {
        return;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (verb, file) = (wide("open"), wide(url));
        // SAFETY: both strings are NUL-terminated and outlive the call; the other pointers are null.
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spoken_caption_lights_up_word_by_word() {
        let words = "Abri o YouTube pra você. Tá tocando a playlist de rock que você curte!";
        assert_eq!(caption_pieces(words).len(), 1, "two short sentences make one piece");
        let (piece, said, coming) = spoken_caption(words, 0.0);
        assert_eq!((piece, said.as_str()), (0, ""));
        assert_eq!(coming, words);
        // Partway: up to the end of the word being said ("YouTube" has begun at a tenth).
        let (_, said, coming) = spoken_caption(words, 0.08);
        assert_eq!(said, "Abri o");
        assert_eq!(format!("{said}{coming}"), words);
        let (_, said, coming) = spoken_caption(words, 0.1);
        assert_eq!(said, "Abri o YouTube");
        assert_eq!(format!("{said}{coming}"), words);
        let (_, said, coming) = spoken_caption(words, 1.0);
        assert_eq!((said.as_str(), coming.as_str()), (words, ""));
    }

    #[test]
    fn long_answers_are_said_one_piece_at_a_time() {
        let sentence = "Essa é uma frase comprida o bastante para virar um pedaço só dela mesma.";
        let words = format!("{sentence} {sentence} {sentence}");
        let pieces = caption_pieces(&words);
        assert_eq!(pieces.len(), 3);
        assert!(pieces.iter().all(|p| p.chars().count() <= PIECE));
        let (piece, said, _) = spoken_caption(&words, 0.5);
        assert_eq!(piece, 1, "halfway is in the middle piece");
        assert!(!said.is_empty() && pieces[1].starts_with(&said));
        // A run of words with no sentence end still breaks before the limit.
        let run = "palavra ".repeat(60);
        assert!(caption_pieces(&run).iter().all(|p| p.chars().count() <= PIECE));
    }

    #[test]
    fn steps_read_as_sentences() {
        assert_eq!(sentence_case("abrir youtube.com"), "Abrir youtube.com");
        assert_eq!(sentence_case("ébano"), "Ébano");
        assert_eq!(sentence_case(""), "");
    }
}

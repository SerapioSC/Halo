//! The window and what it draws. Three modes:
//! - **bar**: a compact command bar near the top of the screen under the mouse, with the latest
//!   answer under it; it goes away when it loses focus (to the corner while Halo works);
//! - **mini**: the orb alone, a small always-on-top dot in a corner, draggable;
//! - **hidden**: nothing on screen, nothing drawn.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Instant;

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Key, Layout, Margin, Modifiers,
    OutputCommand, Rect, RichText, Sense, Shadow, Stroke, UiBuilder, Vec2, ViewportCommand,
};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use halo_protocol::RunOutcome;
use halo_protocol::methods::{CostSummary, KeyStatus};
use serde::{Deserialize, Serialize};

use crate::conversation::{Conversation, Status, Step, ToolState, Turn};
use crate::instance::{Listener, Signal};
use crate::link::{Command, Link, Update};
use crate::orb::{Orb, Phase};
use crate::{place, text};

// Palette: deep ink, paper text, cyan for Halo, amber only for permission, coral for faults.
const INK: Color32 = Color32::from_rgba_premultiplied(9, 15, 26, 246);
const LINE: Color32 = Color32::from_rgba_premultiplied(18, 22, 28, 28);
const PAPER: Color32 = Color32::from_rgb(230, 238, 246);
const MIST: Color32 = Color32::from_rgb(138, 155, 176);
const FAINT: Color32 = Color32::from_rgb(88, 104, 124);
const CYAN: Color32 = Color32::from_rgb(59, 232, 255);
const AMBER: Color32 = Color32::from_rgb(255, 181, 71);
const FAULT: Color32 = Color32::from_rgb(255, 107, 120);

/// Room around the bar for its shadow.
const MARGIN: f32 = 26.0;
const BAR_WIDTH: f32 = 640.0;
const BAR_HEIGHT: f32 = 60.0;
const RESULTS_MAX: f32 = 440.0;
/// The bar's top edge, as a share of the work area's height.
const BAR_TOP_SHARE: f32 = 0.2;
const MINI_SIZE: f32 = 72.0;
const MINI_MARGIN: f32 = 16.0;

pub fn run(listener: Listener, state_file: Option<PathBuf>) -> eframe::Result {
    let viewport = egui::ViewportBuilder::default()
        .with_title("Halo")
        .with_app_id("halo-hud")
        .with_inner_size([BAR_WIDTH + 2.0 * MARGIN, BAR_HEIGHT + 2.0 * MARGIN])
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_has_shadow(false)
        .with_taskbar(false)
        .with_always_on_top()
        .with_visible(false);
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        centered: false,
        persist_window: false,
        ..eframe::NativeOptions::default()
    };
    eframe::run_native(
        "halo-hud",
        options,
        Box::new(move |cc| {
            setup_style(&cc.egui_ctx);
            let (signal_tx, signals) = mpsc::channel();
            let ctx = cc.egui_ctx.clone();
            listener.spawn(move |signal| {
                let _ = signal_tx.send(signal);
                ctx.request_repaint();
            });
            Ok(Box::new(Hud::new(cc, signals, state_file)))
        }),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Bar,
    Mini,
    Hidden,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    mini: Option<(i32, i32)>,
}

struct Hud {
    link: Link,
    signals: mpsc::Receiver<Signal>,
    state_file: Option<PathBuf>,
    hwnd: Option<isize>,

    mode: Mode,
    /// The bar had the keyboard since it was shown (so losing it means the user went elsewhere).
    had_focus: bool,
    focus_input: bool,
    /// The window's height in points, as last requested.
    height: f32,

    connected: bool,
    connecting: bool,
    offline_reason: Option<String>,
    key: Option<KeyStatus>,
    cost: Option<CostSummary>,
    conversation: Conversation,
    notice: Option<String>,
    draft: String,
    key_draft: String,
    sending: bool,

    orb: Orb,
    last_frame: Instant,
    markdown: CommonMarkCache,
}

impl Hud {
    fn new(cc: &eframe::CreationContext<'_>, signals: mpsc::Receiver<Signal>, state_file: Option<PathBuf>) -> Self {
        let mut hud = Self {
            link: Link::start(cc.egui_ctx.clone()),
            signals,
            state_file,
            hwnd: window_handle(cc).inspect(|&hwnd| place::frameless(hwnd)),
            mode: Mode::Hidden,
            had_focus: false,
            focus_input: false,
            height: BAR_HEIGHT + 2.0 * MARGIN,
            connected: false,
            connecting: true,
            offline_reason: None,
            key: None,
            cost: None,
            conversation: Conversation::default(),
            notice: None,
            draft: String::new(),
            key_draft: String::new(),
            sending: false,
            orb: Orb::new(cc.gl.as_ref()),
            last_frame: Instant::now(),
            markdown: CommonMarkCache::default(),
        };
        // This launch was itself a request to open (--mini: just the orb).
        if std::env::args().any(|a| a == "--mini") {
            hud.show_mini(&cc.egui_ctx);
        } else {
            hud.show_bar(&cc.egui_ctx);
        }
        hud
    }

    // ---- modes ----

    fn show_bar(&mut self, ctx: &egui::Context) {
        let was = self.mode;
        self.mode = Mode::Bar;
        self.had_focus = false;
        self.focus_input = true;
        if was != Mode::Bar {
            self.height = BAR_HEIGHT + 2.0 * MARGIN;
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(BAR_WIDTH + 2.0 * MARGIN, self.height)));
            if let (Some(hwnd), Some(origin)) = (self.hwnd, place::bar_origin(BAR_WIDTH + 2.0 * MARGIN, BAR_TOP_SHARE))
            {
                place::move_to(hwnd, origin);
            }
        }
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        if let Some(hwnd) = self.hwnd {
            place::bring_to_front(hwnd);
        }
        ctx.request_repaint();
    }

    fn show_mini(&mut self, ctx: &egui::Context) {
        self.mode = Mode::Mini;
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::splat(MINI_SIZE)));
        let saved = self.saved().mini.filter(|&point| place::on_screen(point));
        if let (Some(hwnd), Some(origin)) = (self.hwnd, saved.or_else(|| place::corner_origin(MINI_SIZE, MINI_MARGIN)))
        {
            place::move_to(hwnd, origin);
        }
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.request_repaint();
    }

    fn hide(&mut self, ctx: &egui::Context) {
        self.mode = Mode::Hidden;
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
    }

    /// Esc, the hotkey or a click elsewhere: to the corner while Halo works, otherwise away.
    fn dismiss(&mut self, ctx: &egui::Context) {
        if self.conversation.busy() { self.show_mini(ctx) } else { self.hide(ctx) }
    }

    fn saved(&self) -> Saved {
        self.state_file
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save_mini_position(&self) {
        let (Some(hwnd), Some(path)) = (self.hwnd, &self.state_file) else { return };
        let Some(point) = place::position(hwnd) else { return };
        if self.saved().mini == Some(point) {
            return;
        }
        if let Ok(bytes) = serde_json::to_vec(&Saved { mini: Some(point) }) {
            let _ = halo_core::fs::atomic_write(path, &bytes);
        }
    }

    // ---- input from the daemon and from later launches ----

    fn drain(&mut self, ctx: &egui::Context) {
        while let Ok(signal) = self.signals.try_recv() {
            let in_front = self.mode == Mode::Bar && ctx.input(|i| i.viewport().focused.unwrap_or(false));
            match signal {
                Signal::Toggle if in_front => self.dismiss(ctx),
                _ => self.show_bar(ctx),
            }
        }
        while let Ok(update) = self.link.updates.try_recv() {
            self.on_update(ctx, update);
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
                self.sending = false;
            }
            Update::Synced { key, cost, conversation } => {
                self.key = key;
                self.cost = cost;
                match conversation {
                    Some((id, events)) => self.conversation.load(&id, &events),
                    // The daemon restarted and forgot it: start fresh.
                    None if self.conversation.session_id.is_some() => self.set_session(None),
                    None => {}
                }
                *self.link.shared.session_id.lock().expect("session lock") = self.conversation.session_id.clone();
            }
            Update::Event(envelope) => {
                let at = Some(envelope.at_ms);
                self.conversation.apply(&envelope.event, at);
                match &envelope.event {
                    halo_protocol::Event::RunFinished { today_usd, .. } => {
                        if let Some(cost) = &mut self.cost {
                            cost.today_usd = *today_usd;
                        }
                    }
                    halo_protocol::Event::ApprovalRequested { run_id, .. }
                        if self.mode == Mode::Hidden && self.conversation.shows(run_id) =>
                    {
                        // Halo is waiting for you: at least show the orb.
                        self.show_mini(ctx);
                    }
                    _ => {}
                }
            }
            Update::Sent { session_id, fresh } => {
                self.sending = false;
                if fresh {
                    self.conversation = Conversation::default();
                }
                self.set_session(Some(session_id));
            }
            Update::Key(key) => {
                self.key = Some(key);
                self.notice = None;
                self.key_draft.clear();
            }
            Update::Notice(notice) => {
                self.sending = false;
                self.notice = Some(notice);
            }
            Update::Quit => ctx.send_viewport_cmd(ViewportCommand::Close),
        }
    }

    fn set_session(&mut self, session_id: Option<String>) {
        self.conversation.session_id.clone_from(&session_id);
        *self.link.shared.session_id.lock().expect("session lock") = session_id;
    }

    // ---- actions ----

    fn send(&mut self) {
        let text = self.draft.trim().to_string();
        if text.is_empty() || self.sending || !self.connected {
            return;
        }
        self.sending = true;
        self.notice = None;
        self.draft.clear();
        self.link.send(Command::Send { session_id: self.conversation.session_id.clone(), text });
    }

    fn answer(&mut self, approve: bool) {
        if let Some(approval_id) = self.conversation.pending_approval().and_then(|s| s.approval_id.clone()) {
            self.link.send(Command::Approve { approval_id, approve });
        }
    }

    fn stop(&mut self) {
        if let Some(turn) = self.conversation.latest().filter(|t| t.running()) {
            self.link.send(Command::Cancel { run_id: turn.run_id.clone() });
        }
    }

    fn new_conversation(&mut self) {
        self.set_session(None);
        self.notice = None;
        self.focus_input = true;
    }

    fn needs_key(&self) -> bool {
        self.connected && self.key.as_ref().is_some_and(|k| !k.configured)
    }

    fn phase(&self) -> Phase {
        Phase::of(self.conversation.activity(), self.connected || self.connecting)
    }

    // ---- drawing ----

    fn keys(&mut self, ctx: &egui::Context) {
        let pressed = |ctx: &egui::Context, modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        if pressed(ctx, Modifiers::COMMAND, Key::Enter) {
            self.answer(true);
        }
        if pressed(ctx, Modifiers::COMMAND, Key::N) {
            self.new_conversation();
        }
        if pressed(ctx, Modifiers::COMMAND, Key::Period) {
            self.stop();
        }
        if pressed(ctx, Modifiers::NONE, Key::Escape) {
            if self.conversation.pending_approval().is_some() {
                self.answer(false);
            } else if !self.draft.is_empty() {
                self.draft.clear();
            } else {
                self.dismiss(ctx);
            }
        }
    }

    fn bar_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.keys(&ctx);
        if self.mode != Mode::Bar {
            return;
        }

        // Clicking elsewhere puts the bar away.
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(false));
        if focused {
            self.had_focus = true;
        } else if self.had_focus {
            self.dismiss(&ctx);
            return;
        }

        let panel = Rect::from_min_size(ui.max_rect().min + Vec2::splat(MARGIN), Vec2::new(BAR_WIDTH, f32::INFINITY));
        let frame = egui::Frame::new()
            .fill(INK)
            .stroke(Stroke::new(1.0, LINE))
            .corner_radius(CornerRadius::same(16))
            .shadow(Shadow { offset: [0, 5], blur: 18, spread: 0, color: Color32::from_black_alpha(80) });
        let response = ui
            .scope_builder(UiBuilder::new().max_rect(panel), |ui| {
                frame.show(ui, |ui| {
                    ui.set_width(BAR_WIDTH);
                    self.command_row(ui);
                    if self.has_results() {
                        let (rect, _) = ui.allocate_exact_size(Vec2::new(BAR_WIDTH, 1.0), Sense::hover());
                        ui.painter().hline(rect.x_range().shrink(18.0), rect.center().y, Stroke::new(1.0, LINE));
                        egui::Frame::new().inner_margin(Margin { left: 22, right: 22, top: 14, bottom: 16 }).show(
                            ui,
                            |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(RESULTS_MAX)
                                    .stick_to_bottom(true)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| self.results(ui));
                            },
                        );
                    }
                })
            })
            .inner
            .response;

        // Fit the window to the panel.
        let wanted = (response.rect.height() + 2.0 * MARGIN).ceil();
        if (wanted - self.height).abs() > 0.5 {
            self.height = wanted;
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(BAR_WIDTH + 2.0 * MARGIN, wanted)));
        }
    }

    fn command_row(&mut self, ui: &mut egui::Ui) {
        let phase = self.phase();
        ui.allocate_ui_with_layout(Vec2::new(BAR_WIDTH, BAR_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
            ui.add_space(6.0);
            let (orb_rect, _) = ui.allocate_exact_size(Vec2::splat(52.0), Sense::hover());
            self.orb.paint(ui.painter(), orb_rect);
            ui.add_space(4.0);

            let status = self.status_line();
            let right = if status.is_some() || self.conversation.busy() { 170.0 } else { 18.0 };
            let enabled = self.connected && !self.needs_key();
            let edit = egui::TextEdit::singleline(&mut self.draft)
                .frame(egui::Frame::NONE)
                .hint_text(RichText::new(text::PLACEHOLDER).color(FAINT))
                .font(FontId::proportional(19.0))
                .text_color(PAPER)
                .desired_width(ui.available_width() - right)
                .margin(Margin::ZERO);
            let input = ui.add_enabled(enabled, edit);
            if self.focus_input && enabled {
                input.request_focus();
                self.focus_input = false;
            }
            if input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.send();
                input.request_focus();
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(16.0);
                if self.conversation.busy() {
                    let stop = ui
                        .add(
                            egui::Button::new(RichText::new(text::STOP).size(12.5).color(MIST))
                                .fill(Color32::TRANSPARENT),
                        )
                        .on_hover_text(text::STOP_HINT);
                    if stop.clicked() {
                        self.stop();
                    }
                }
                if let Some(status) = status {
                    let color = if phase == Phase::Approval { AMBER } else { MIST };
                    ui.add(egui::Label::new(RichText::new(status).size(12.5).color(color)).truncate());
                }
            });
        });
    }

    /// What Halo is doing, for the right side of the bar.
    fn status_line(&self) -> Option<String> {
        if self.connecting {
            return Some(text::CONNECTING.into());
        }
        if !self.connected {
            return Some(text::OFFLINE.into());
        }
        let turn = self.conversation.latest().filter(|t| t.running())?;
        if turn.retry_at_ms.is_some() {
            return Some(text::THINKING.into());
        }
        let running = turn.steps.iter().rev().find_map(|step| match step {
            Step::Tool(tool) if matches!(tool.state, ToolState::Running | ToolState::Waiting) => Some(tool),
            _ => None,
        });
        Some(match (running, matches!(turn.steps.last(), Some(Step::Text(_)))) {
            (Some(tool), _) if tool.state == ToolState::Waiting => text::WAITING_APPROVAL.into(),
            (Some(tool), _) => text::tool_name(&tool.tool).to_string(),
            (None, true) => text::WRITING.into(),
            (None, false) => text::THINKING.into(),
        })
    }

    fn has_results(&self) -> bool {
        (!self.connected && !self.connecting)
            || self.needs_key()
            || self.notice.is_some()
            || self.conversation.latest().is_some()
    }

    fn results(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 6.0;
        if !self.connected && !self.connecting {
            self.offline(ui);
        } else if self.needs_key() {
            self.key_setup(ui);
        } else if let Some(turn) = self.conversation.latest().cloned() {
            self.turn(ui, &turn);
        }
        if let Some(notice) = &self.notice {
            ui.add_space(4.0);
            ui.label(RichText::new(notice).size(13.0).color(FAULT));
        }
    }

    fn offline(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(text::OFFLINE).size(15.0).color(PAPER));
        if let Some(reason) = &self.offline_reason {
            ui.label(RichText::new(reason).size(12.5).color(MIST));
        }
        ui.add_space(4.0);
        if accent_button(ui, text::START_HALO).clicked() {
            self.connecting = true;
            self.link.send(Command::StartDaemon);
        }
    }

    fn key_setup(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(text::KEY_TITLE).size(15.0).color(PAPER));
        ui.label(RichText::new(text::KEY_BODY).size(13.0).color(MIST));
        if ui.link(RichText::new(text::KEY_GET).size(13.0).color(CYAN)).clicked() {
            open_url(text::KEY_URL);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.key_draft)
                    .password(true)
                    .hint_text(text::KEY_PLACEHOLDER)
                    .desired_width(ui.available_width() - 90.0),
            );
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if (accent_button(ui, text::KEY_SAVE).clicked() || enter) && !self.key_draft.trim().is_empty() {
                self.link.send(Command::SaveKey(self.key_draft.clone()));
            }
        });
    }

    fn turn(&mut self, ui: &mut egui::Ui, turn: &Turn) {
        ui.label(RichText::new(&turn.text).size(13.0).color(FAINT));
        ui.add_space(2.0);
        for step in &turn.steps {
            match step {
                Step::Tool(tool) => self.tool_row(ui, tool),
                Step::Text(answer) => {
                    ui.add_space(2.0);
                    ui.scope(|ui| {
                        ui.visuals_mut().override_text_color = Some(PAPER);
                        CommonMarkViewer::new().show(ui, &mut self.markdown, answer);
                    });
                }
            }
        }
        match turn.status {
            Status::Running => {
                if let Some(at) = turn.retry_at_ms {
                    let seconds = at.saturating_sub(crate::conversation::now_ms()).div_ceil(1000);
                    ui.label(RichText::new(text::gemini_busy(seconds)).size(12.5).color(MIST));
                }
            }
            Status::Finished(outcome) => {
                let line = match outcome {
                    RunOutcome::Done => None,
                    RunOutcome::Cancelled => Some((text::CANCELLED.to_string(), MIST)),
                    RunOutcome::Limit | RunOutcome::Failed => {
                        Some((turn.message.clone().unwrap_or_else(|| "Algo deu errado.".into()), FAULT))
                    }
                };
                if let Some((line, color)) = line {
                    ui.label(RichText::new(line).size(13.0).color(color));
                }
                if let Some(result) = turn.result {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let tokens = result.usage.input + result.usage.output + result.usage.thoughts;
                        let summary = text::run_summary(result.steps, tokens, result.usage.cached, result.cost);
                        ui.label(RichText::new(summary).size(11.5).color(FAINT));
                        if let Some(cost) = &self.cost {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let today = text::today(cost.today_usd, cost.max_per_day_usd);
                                ui.label(RichText::new(today).size(11.5).color(FAINT));
                            });
                        }
                    });
                }
            }
        }
    }

    fn tool_row(&mut self, ui: &mut egui::Ui, tool: &crate::conversation::ToolStep) {
        let time = ui.input(|i| i.time) as f32;
        let (dot, label) = match tool.state {
            ToolState::Running => (CYAN.gamma_multiply(0.55 + 0.45 * (time * 4.0).sin().abs()), MIST),
            ToolState::Waiting => (AMBER, AMBER),
            ToolState::Ok => (CYAN.gamma_multiply(0.5), FAINT),
            ToolState::Error => (FAULT, FAINT),
            ToolState::Denied => (FAINT, FAINT),
        };
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(10.0, 16.0), Sense::hover());
            ui.painter().circle_filled(rect.center(), 3.0, dot);
            ui.label(RichText::new(text::tool_name(&tool.tool)).size(12.5).color(label));
            ui.add(egui::Label::new(RichText::new(&tool.summary).size(12.5).color(MIST)).truncate());
        });
        if tool.state == ToolState::Error
            && let Some(note) = &tool.note
        {
            ui.label(RichText::new(note).size(12.0).color(FAULT));
        }
        if tool.state == ToolState::Waiting {
            self.approval(ui, tool);
        }
    }

    fn approval(&mut self, ui: &mut egui::Ui, tool: &crate::conversation::ToolStep) {
        egui::Frame::new()
            .fill(Color32::from_rgba_unmultiplied(255, 181, 71, 18))
            .stroke(Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 181, 71, 70)))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(text::approval_title(&tool.tool)).size(13.5).color(AMBER));
                ui.label(RichText::new(&tool.summary).monospace().size(12.5).color(PAPER));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(RichText::new(format!("{}  Esc", text::DENY)).size(13.0))).clicked() {
                        self.answer(false);
                    }
                    let allow = egui::Button::new(
                        RichText::new(format!("{}  Ctrl+Enter", text::ALLOW)).size(13.0).color(Color32::BLACK),
                    )
                    .fill(AMBER);
                    if ui.add(allow).clicked() {
                        self.answer(true);
                    }
                });
            });
    }

    fn mini_ui(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        self.orb.paint(ui.painter(), rect);
        let response =
            ui.interact(rect, ui.scope_id().with("mini"), Sense::click_and_drag()).on_hover_text(text::MINI_HINT);
        let ctx = ui.ctx().clone();
        if response.drag_started() {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if response.drag_stopped() || (response.hovered() && !ctx.input(|i| i.pointer.any_down())) {
            self.save_mini_position();
        }
        if response.clicked() {
            self.show_bar(&ctx);
        } else if response.secondary_clicked() {
            self.hide(&ctx);
        }
    }
}

impl eframe::App for Hud {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.hwnd.is_none() {
            self.hwnd = frame_handle(frame).inspect(|&hwnd| place::frameless(hwnd));
        }
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32();
        self.last_frame = now;
        let phase = self.phase();
        self.orb.step(phase, dt, false);

        match self.mode {
            Mode::Bar => self.bar_ui(ui),
            Mode::Mini => self.mini_ui(ui),
            Mode::Hidden => {}
        }

        // Links in answers come from the model: only http(s), opened by Windows.
        ui.ctx().output_mut(|o| {
            o.commands.retain(|command| match command {
                OutputCommand::OpenUrl(url) => {
                    open_url(&url.url);
                    false
                }
                _ => true,
            });
        });

        if self.mode != Mode::Hidden {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f32(1.0 / phase.fps()));
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let Some(gl) = gl {
            self.orb.destroy(gl);
        }
    }
}

fn accent_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(13.0).color(Color32::BLACK))
            .fill(CYAN)
            .corner_radius(CornerRadius::same(8)),
    )
}

fn window_handle(cc: &eframe::CreationContext<'_>) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

fn frame_handle(frame: &eframe::Frame) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match frame.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

/// Opens a web link in the default browser. Only http(s): links in answers come from the model.
fn open_url(url: &str) {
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

/// Windows' own fonts (Segoe UI Variable for text, Consolas for commands), and the dark look.
fn setup_style(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let dir = std::env::var_os("WINDIR").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from).join("Fonts");
    for (name, files, family) in [
        ("segoe", ["SegUIVar.ttf", "segoeui.ttf"], FontFamily::Proportional),
        ("consolas", ["consola.ttf", "cour.ttf"], FontFamily::Monospace),
    ] {
        if let Some(bytes) = files.iter().find_map(|file| std::fs::read(dir.join(file)).ok()) {
            fonts.font_data.insert(name.into(), std::sync::Arc::new(FontData::from_owned(bytes)));
            fonts.families.entry(family).or_default().insert(0, name.into());
        }
    }
    ctx.set_fonts(fonts);

    let mut style = (*ctx.global_style()).clone();
    style.visuals = egui::Visuals::dark();
    let visuals = &mut style.visuals;
    visuals.panel_fill = Color32::TRANSPARENT;
    visuals.window_fill = INK;
    visuals.hyperlink_color = CYAN;
    visuals.selection.bg_fill = CYAN.gamma_multiply(0.35);
    visuals.selection.stroke = Stroke::new(1.0, CYAN);
    visuals.text_cursor.stroke = Stroke::new(2.0, CYAN);
    visuals.extreme_bg_color = Color32::from_rgb(14, 22, 36);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(22, 32, 48);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);
    style.text_styles.insert(egui::TextStyle::Body, FontId::proportional(14.5));
    style.text_styles.insert(egui::TextStyle::Button, FontId::proportional(13.5));
    style.text_styles.insert(egui::TextStyle::Monospace, FontId::monospace(13.0));
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    ctx.set_global_style(style);
}

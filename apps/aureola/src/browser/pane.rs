//! The browser on the right of Aureola's window, like a small Chrome: its tabs sit in Aureola's title bar,
//! under them a toolbar (back, forward, reload, the address) and the page. It opens when Aureola goes
//! to a site, or with the globe button; you can use the page yourself (to sign in, for one) while
//! Aureola waits.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, Id, Key, Margin, Modifiers, Pos2, Rect, RichText, Sense, Stroke,
    TextureHandle, Vec2, pos2, vec2,
};

use super::host::{Host, Job, Page};
use super::web::{Bounds, Status, TabInfo, View, Web};
use crate::theme::{self, BG, FAINT, FAULT, GOLD, LINE, MIST, PAPER, SURFACE, SURFACE_HI, glyph};
use crate::{text, window};

const TOOLBAR: f32 = 44.0;
/// How wide the panel starts, and how much the window grows to make room for it.
pub const WIDTH: f32 = 620.0;
/// Room left around the page while the window is not maximized: the window's own edge stays
/// Aureola's, so it can still be resized there.
const EDGE: f32 = 6.0;
/// How long a tab shows that Aureola acted in it.
const AUREOLA_MARK: Duration = Duration::from_millis(2500);
/// How long the panel takes to slide in (and out) from the window's right edge.
const SLIDE: f32 = 0.4;
/// Frames the panel keeps its width once it is in: the window's last step lands a moment later.
const SETTLE: u8 = 6;

pub struct Pane {
    host: Host,
    jobs: mpsc::Receiver<Job>,
    /// The browser's own profile (cookies, sign-ins), kept between launches.
    profile: PathBuf,
    hwnd: Option<isize>,
    web: Option<Web>,
    open: bool,
    /// The address box: follows the current tab unless you are typing in it.
    address: String,
    /// The tab and address the box last followed.
    shown: (u32, String),
    focus_address: bool,
    window_at: Option<Pos2>,
    /// Where the panel started last frame: the tab strip lines up with it.
    left: Option<f32>,
    /// The sites' icons, per tab (with the version they were made from).
    icons: HashMap<u32, (u64, Option<TextureHandle>)>,
    /// Whether the panel was open last frame.
    was_open: bool,
    /// Frames left in which the panel keeps its width after sliding in (see [`SETTLE`]): it would
    /// remember a narrower one otherwise.
    settle: u8,
    /// The window grows with the panel as it slides in, and shrinks back as it slides out: the
    /// pixels it is to grow in all, and those it has grown so far.
    grow_to: i32,
    grown: i32,
    /// The window's width once the panel was in. Resized since, it stays as you made it when the
    /// panel closes.
    grown_width: Option<i32>,
    /// The panel's width when it was last fully in (it slides out from there).
    full_width: f32,
}

enum TabAction {
    Select(u32),
    Close(u32),
    New,
}

impl Pane {
    pub fn new(host: Host, jobs: mpsc::Receiver<Job>, profile: PathBuf) -> Self {
        Self {
            host,
            jobs,
            profile,
            hwnd: None,
            web: None,
            open: false,
            address: String::new(),
            shown: (0, String::new()),
            focus_address: false,
            window_at: None,
            left: None,
            icons: HashMap::new(),
            was_open: false,
            settle: 0,
            grow_to: 0,
            grown: 0,
            grown_width: None,
            full_width: WIDTH,
        }
    }

    /// The window is to grow by `extra` pixels as the panel slides in (it makes room for it).
    pub fn grow_window(&mut self, extra: i32) {
        self.grow_to = self.grown + extra.max(0);
        self.grown_width = None;
    }

    /// The window exists: the tools can use the page from now on.
    pub fn attach(&mut self, ctx: &egui::Context, hwnd: Option<isize>) {
        if let Some(hwnd) = hwnd {
            window::clip_children(hwnd);
            self.host.attach(ctx.clone(), hwnd);
        }
        self.hwnd = hwnd;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Where the panel starts (in points), while it is open: the title bar puts the tabs there.
    pub fn left(&self) -> Option<f32> {
        if self.open { self.left } else { None }
    }

    /// Opens or closes the panel (the globe button). Opening it with no tab opens a new one.
    /// Returns whether it is open now.
    pub fn toggle(&mut self, ctx: &egui::Context) -> bool {
        if self.open {
            self.open = false;
            return false;
        }
        self.open = true;
        let fresh = self.ensure(ctx).is_some_and(|web| {
            let none = web.tab_count() == 0;
            if none {
                web.new_tab(None);
            }
            none
        });
        self.focus_address |= fresh;
        true
    }

    /// A new tab, with the keyboard in its address box. Returns `true` when that opened the panel.
    pub fn new_tab(&mut self, ctx: &egui::Context) -> bool {
        let opened = !self.open;
        self.open = true;
        if let Some(web) = self.ensure(ctx) {
            web.new_tab(None);
        }
        self.focus_address = true;
        opened
    }

    /// Ctrl+T (new tab), Ctrl+W (close the tab), Ctrl+L (the address). Returns `true` when that
    /// opened the panel.
    pub fn shortcuts(&mut self, ctx: &egui::Context) -> bool {
        let pressed = |key| ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, key));
        if pressed(Key::T) {
            return self.new_tab(ctx);
        }
        if !self.open {
            return false;
        }
        if pressed(Key::W)
            && let Some(web) = &self.web
            && let Some(tab) = web.tabs().iter().find(|t| t.active)
        {
            web.close_tab(tab.id);
        }
        if pressed(Key::L) {
            self.focus_address = true;
        }
        false
    }

    /// Does what the tools asked. Returns `true` when that opened the panel.
    pub fn logic(&mut self, ctx: &egui::Context) -> bool {
        let mut opened = false;
        while let Ok(job) = self.jobs.try_recv() {
            if job.op.shows() && !self.open {
                self.open = true;
                opened = true;
            }
            match self.ensure(ctx) {
                Some(web) => web.serve(job),
                None => {
                    let _ = job.reply.send(Err("Aureola's browser needs Aureola's window".into()));
                }
            }
        }
        // Closing the last tab closes the panel.
        if self.open && self.web.as_ref().is_some_and(|web| web.tab_count() == 0) {
            self.open = false;
        }
        opened
    }

    /// The tabs, in `strip` (a part of the title bar over the panel), like Chrome's: the current
    /// one joins the toolbar under it.
    pub fn tab_strip(&mut self, ui: &mut egui::Ui, strip: Rect) {
        let Some(web) = &self.web else { return };
        let tabs = web.tabs();
        let ctx = ui.ctx().clone();
        let time = ui.input(|i| i.time);
        let painter = ui.painter_at(strip);
        let plus = 32.0;
        let room = (strip.width() - plus - 12.0).max(0.0);
        let width = if tabs.is_empty() { 0.0 } else { (room / tabs.len() as f32).clamp(40.0, 220.0) };
        let (top, bottom) = (strip.top() + 6.0, strip.bottom());
        let mut actions = Vec::new();
        let mut x = strip.left() + 6.0;
        for (i, tab) in tabs.iter().enumerate() {
            let rect = Rect::from_min_max(pos2(x, top), pos2((x + width).min(strip.right() - plus), bottom));
            x += width;
            if rect.width() < 24.0 {
                continue;
            }
            let id = Id::unique(("aureola-tab", tab.id));
            let over = ui.rect_contains_pointer(rect);
            // Too narrow for a title: only the icon (and the ×, on the current tab).
            let narrow = rect.width() < 88.0;
            let response = ui.interact(rect, id, Sense::click());
            if tab.active {
                painter.rect_filled(rect, CornerRadius { nw: 9, ne: 9, sw: 0, se: 0 }, SURFACE);
            } else if over {
                painter.rect_filled(
                    rect.shrink2(vec2(3.0, 0.0)).with_max_y(bottom - 5.0),
                    CornerRadius::same(8),
                    SURFACE_HI.gamma_multiply(0.75),
                );
            }
            // A thin line between two quiet tabs.
            let next_quiet = tabs.get(i + 1).is_some_and(|n| !n.active);
            if !tab.active && !over && next_quiet {
                painter.vline(rect.right(), (top + 9.0)..=(bottom - 9.0), Stroke::new(1.0, LINE));
            }

            let cy = (top + bottom) / 2.0;
            let centered = narrow && !(tab.active && rect.width() >= 64.0);
            let icon_at = if centered { pos2(rect.center().x, cy) } else { pos2(rect.left() + 18.0, cy) };
            let icon_rect = Rect::from_center_size(icon_at, Vec2::splat(16.0));
            if tab.view.loading {
                theme::spinner(&painter, icon_at, 6.0, GOLD, time);
                ctx.request_repaint();
            } else if let Some(texture) = self.icon(&ctx, tab) {
                painter.image(texture, icon_rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            } else {
                theme::paint_glyph(&painter, icon_at, glyph::GLOBE, 13.0, if tab.active { MIST } else { FAINT });
            }
            // Aureola just acted here: a gold dot on the icon.
            if let Some(at) = tab.aureola_at
                && at.elapsed() < AUREOLA_MARK
            {
                let pulse = 0.6 + 0.4 * ((time * 5.0).sin() * 0.5 + 0.5) as f32;
                let dot = icon_rect.right_bottom() + vec2(-1.0, -1.0);
                painter.circle_filled(dot, 4.2, if tab.active { SURFACE } else { BG });
                painter.circle_filled(dot, 2.8, GOLD.gamma_multiply(pulse));
                ctx.request_repaint_after(Duration::from_millis(50));
            }

            // A narrow current tab keeps its × while there is room beside the icon.
            let closable = !narrow || (tab.active && rect.width() >= 64.0);
            let show_close = closable && (tab.active || over);
            let close_rect = Rect::from_center_size(pos2(rect.right() - 17.0, cy), Vec2::splat(20.0));
            if !narrow {
                let right = if show_close { close_rect.left() - 4.0 } else { rect.right() - 12.0 };
                let title_rect = Rect::from_min_max(pos2(icon_rect.right() + 9.0, top), pos2(right, bottom));
                let ink = if tab.active { PAPER } else { MIST };
                theme::paint_clipped(&painter, title_rect, &tab_title(tab), egui::FontId::proportional(12.5), ink);
            }
            let tip = if tab.aureola_at.is_some_and(|at| at.elapsed() < AUREOLA_MARK) {
                format!("{}\n{}", tab_title(tab), text::BROWSER_AUREOLA_HERE)
            } else {
                tab_title(tab)
            };
            if response.clicked() {
                actions.push(TabAction::Select(tab.id));
            }
            if response.middle_clicked() {
                actions.push(TabAction::Close(tab.id));
            }
            response.on_hover_text(tip);
            if show_close {
                let close = ui.interact(close_rect, id.with("close"), Sense::click());
                if close.hovered() {
                    painter.circle_filled(close_rect.center(), 9.0, SURFACE_HI);
                }
                let ink = if close.hovered() { PAPER } else { MIST };
                theme::paint_glyph(&painter, close_rect.center(), glyph::CANCEL, 9.0, ink);
                if close.on_hover_text(text::BROWSER_CLOSE_TAB).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    actions.push(TabAction::Close(tab.id));
                }
            }
        }
        let plus_rect = Rect::from_center_size(
            pos2(x.min(strip.right() - plus) + 4.0 + plus / 2.0, (top + bottom) / 2.0 - 1.0),
            Vec2::splat(28.0),
        );
        if theme::icon_button_at(ui, plus_rect, Id::unique("aureola-new-tab"), glyph::ADD, text::BROWSER_NEW_TAB, false)
            .clicked()
        {
            actions.push(TabAction::New);
        }

        let live: Vec<u32> = tabs.iter().map(|t| t.id).collect();
        self.icons.retain(|id, _| live.contains(id));
        for action in actions {
            match action {
                TabAction::Select(id) => {
                    if let Some(web) = &self.web {
                        web.select(id);
                    }
                }
                TabAction::Close(id) => {
                    if let Some(web) = &self.web {
                        web.close_tab(id);
                    }
                }
                TabAction::New => {
                    self.new_tab(&ctx);
                }
            }
        }
    }

    /// The panel, when open: the toolbar and the page. Draw it after the title bar and before the
    /// conversation's panels. It slides in from the window's right edge as the window grows for
    /// it, and back out when it closes; the page comes in once the panel has.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.follow_window(&ctx);
        let time = if crate::motion::reduced() { 0.0 } else { SLIDE };
        let shown = ctx.animate_bool_with_time(Id::unique("aureola-browser-shown"), self.open, time);
        // Slow at both ends: the window's edge never jumps far ahead of what is drawn.
        let eased = shown * shown * (3.0 - 2.0 * shown);
        if self.open != std::mem::replace(&mut self.was_open, self.open) {
            if self.open {
                self.settle = SETTLE;
            } else {
                // Closing: the window gives back what it grew, unless you resized it since.
                let now = self.hwnd.and_then(window::outer_width);
                if self.grown_width.is_some_and(|w| Some(w) != now) {
                    self.grow_to = 0;
                    self.grown = 0;
                } else {
                    self.grow_to = self.grown;
                }
            }
        }
        if let Some(hwnd) = self.hwnd {
            let want = (self.grow_to as f32 * eased).round() as i32;
            if want != self.grown {
                self.grown += window::widen(hwnd, want - self.grown);
            }
        }
        if shown <= 0.0 {
            if let Some(web) = &self.web {
                web.place(None);
            }
            self.left = None;
            self.grow_to = 0;
            self.grown = 0;
            self.grown_width = None;
            return;
        }
        if shown >= 1.0 && self.open && self.settle > 0 {
            self.settle -= 1;
            if self.settle == 0 {
                // In: what the window could grow is what it gives back later.
                self.grow_to = self.grown;
                self.grown_width = self.hwnd.and_then(window::outer_width);
            }
        }
        let sliding = shown < 1.0 || (self.open && self.settle > 0);
        let tabs = self.web.as_ref().map(Web::tabs).unwrap_or_default();
        let current = tabs.iter().find(|t| t.active);
        let view = current.map(|t| t.view.clone()).unwrap_or_default();
        let aureola_here = current.and_then(|t| t.aureola_at).is_some_and(|at| at.elapsed() < AUREOLA_MARK);
        let followed = (current.map_or(0, |t| t.id), view.page.url.clone());
        if followed != self.shown {
            self.address = shown_address(&followed.1);
            self.shown = followed;
        }
        let maximized = ctx.input(|i| i.viewport().maximized == Some(true));
        let edge = if maximized { 0.0 } else { EDGE };
        let max = (ui.available_width() - 360.0).max(320.0);
        let start = WIDTH.min(max);
        // Sliding in it heads for its starting width; sliding out it leaves from where it was.
        let target = if self.open { start } else { self.full_width };
        let panel = egui::Panel::right("browser").frame(egui::Frame::new().fill(BG));
        let panel = if sliding {
            ctx.request_repaint();
            panel.resizable(false).exact_size((target * eased).round().max(1.0))
        } else {
            panel.resizable(true).default_size(start).size_range(320.0..=max)
        };
        let mut page_rect = None;
        let panel = panel.show(ui, |ui| {
            let panel_rect = ui.max_rect();
            // While it slides, what is in it keeps its full width: the moving edge uncovers it.
            let full = if sliding {
                Rect::from_min_size(panel_rect.min, vec2(panel_rect.width().max(target), panel_rect.height()))
            } else {
                panel_rect
            };
            let mut inner =
                ui.new_child(egui::UiBuilder::new().max_rect(full).layout(egui::Layout::top_down(egui::Align::Min)));
            inner.set_clip_rect(panel_rect.intersect(ui.clip_rect()));
            self.toolbar(&mut inner, &view, aureola_here);
            let rect = inner.available_rect_before_wrap();
            let rect = Rect::from_min_max(rect.min, rect.max - vec2(edge, edge));
            page_rect = Some(rect);
            self.placeholder(&inner, rect, sliding);
            ui.advance_cursor_after_rect(panel_rect);
        });
        let left = panel.response.rect.left();
        if self.left != Some(left) {
            self.left = Some(left);
            ctx.request_repaint();
        }
        let Some(web) = &self.web else { return };
        if sliding || !self.open {
            // The page is a window of its own, over anything drawn: it comes in once the panel has.
            web.place(None);
            return;
        }
        self.full_width = panel.response.rect.width();
        let Some(rect) = page_rect.filter(|r| r.width() > 8.0 && r.height() > 8.0) else {
            web.place(None);
            return;
        };
        let scale = ctx.pixels_per_point();
        web.place(Some(Bounds {
            left: (rect.left() * scale).round() as i32,
            top: (rect.top() * scale).round() as i32,
            right: (rect.right() * scale).round() as i32,
            bottom: (rect.bottom() * scale).round() as i32,
        }));
        // A click anywhere else in Aureola takes the keyboard back from the page.
        let pressed = ctx.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten());
        if let (Some(at), Some(hwnd)) = (pressed, self.hwnd)
            && !rect.contains(at)
        {
            window::take_focus(hwnd);
        }
    }
    /// Aureola is closing.
    pub fn close(&mut self) {
        if let Some(web) = self.web.take() {
            web.close();
        }
    }

    fn ensure(&mut self, ctx: &egui::Context) -> Option<&Web> {
        let hwnd = self.hwnd?;
        if self.web.is_none() {
            let (host, ctx) = (self.host.clone(), ctx.clone());
            let on_change = Box::new(move |view: &View| {
                host.set_page(Page { url: view.page.url.clone(), title: view.page.title.clone() });
                ctx.request_repaint();
            });
            self.web = Some(Web::start(hwnd, &self.profile, self.host.clone(), on_change));
        }
        self.web.as_ref()
    }

    /// Menus and pickers of the page follow the window when it moves.
    fn follow_window(&mut self, ctx: &egui::Context) {
        let at = ctx.input(|i| i.viewport().outer_rect.map(|r| r.min));
        if at != self.window_at {
            self.window_at = at;
            if let Some(web) = &self.web {
                web.window_moved();
            }
        }
    }

    /// The site's icon for a tab, made into a texture once per icon.
    fn icon(&mut self, ctx: &egui::Context, tab: &TabInfo) -> Option<egui::TextureId> {
        let favicon = tab.favicon.as_ref()?;
        let entry = self.icons.entry(tab.id).or_insert((0, None));
        if entry.0 != favicon.version {
            *entry = (favicon.version, decode_icon(ctx, &favicon.png, tab.id));
        }
        entry.1.as_ref().map(TextureHandle::id)
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, view: &View, aureola_here: bool) {
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), TOOLBAR), Sense::hover());
        ui.painter().rect_filled(bar, CornerRadius::ZERO, SURFACE);
        let cy = bar.center().y;
        let button = |x: f32| Rect::from_center_size(pos2(x + 16.0, cy), Vec2::splat(32.0));
        let web = self.web.as_ref();
        let (back, forward, reload) = (button(bar.left() + 6.0), button(bar.left() + 40.0), button(bar.left() + 74.0));
        let clicked = |ui: &mut egui::Ui, rect: Rect, salt: &str, icon: char, hint: &str, enabled: bool| {
            ui.add_enabled_ui(enabled, |ui| {
                theme::icon_button_at(ui, rect, Id::unique(("browser", salt)), icon, hint, false)
            })
            .inner
            .clicked()
        };
        if clicked(ui, back, "back", glyph::BACK, text::BROWSER_BACK, view.can_go_back)
            && let Some(web) = web
        {
            web.back();
        }
        if clicked(ui, forward, "forward", glyph::FORWARD, text::BROWSER_FORWARD, view.can_go_forward)
            && let Some(web) = web
        {
            web.forward();
        }
        let (icon, hint) =
            if view.loading { (glyph::CANCEL, text::BROWSER_STOP) } else { (glyph::RELOAD, text::BROWSER_RELOAD) };
        if clicked(ui, reload, "reload", icon, hint, web.is_some())
            && let Some(web) = web
        {
            if view.loading { web.stop() } else { web.reload() }
        }

        // Aureola at work in this tab: a small chip at the end of the bar.
        let mut right = bar.right() - 10.0;
        if aureola_here {
            let chip = Rect::from_min_max(pos2(right - 62.0, cy - 12.0), pos2(right, cy + 12.0));
            right = chip.left() - 8.0;
            let painter = ui.painter();
            painter.rect_filled(chip, CornerRadius::same(12), GOLD.gamma_multiply(0.12));
            let pulse = 0.55 + 0.45 * ((ui.input(|i| i.time) * 5.0).sin() * 0.5 + 0.5) as f32;
            painter.circle_filled(pos2(chip.left() + 13.0, cy), 3.2, GOLD.gamma_multiply(pulse));
            painter.text(
                pos2(chip.left() + 22.0, cy),
                egui::Align2::LEFT_CENTER,
                "Aureola",
                theme::semibold(12.0),
                GOLD,
            );
            ui.interact(chip, Id::unique("browser-aureola-chip"), Sense::hover())
                .on_hover_text(text::BROWSER_AUREOLA_HERE);
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }

        // The address: a pill that never runs past the bar.
        let pill = Rect::from_min_max(
            pos2(reload.right() + 8.0, cy - 15.0),
            pos2(right.max(reload.right() + 80.0), cy + 15.0),
        );
        let id = Id::unique("browser-address");
        let focused = ui.memory(|m| m.has_focus(id));
        let over = ui.rect_contains_pointer(pill);
        let painter = ui.painter();
        painter.rect_filled(pill, CornerRadius::same(15), if over && !focused { BG.gamma_multiply(0.75) } else { BG });
        let border = if focused { GOLD.gamma_multiply(0.55) } else { LINE };
        painter.rect_stroke(pill, CornerRadius::same(15), Stroke::new(1.0, border), egui::StrokeKind::Inside);
        let url = &self.shown.1;
        let lead = if focused || url.is_empty() || url.starts_with("about:") || url.starts_with("data:") {
            glyph::SEARCH
        } else if url.starts_with("https://") {
            glyph::LOCK
        } else {
            glyph::GLOBE
        };
        theme::paint_glyph(painter, pos2(pill.left() + 17.0, cy), lead, 11.5, if focused { GOLD } else { FAINT });
        let field = Rect::from_min_max(pos2(pill.left() + 32.0, pill.top()), pos2(pill.right() - 14.0, pill.bottom()));
        let response = ui.put(
            field,
            egui::TextEdit::singleline(&mut self.address)
                .id(id)
                .frame(egui::Frame::NONE)
                .hint_text(RichText::new(text::BROWSER_ADDRESS).color(FAINT))
                .text_color(if focused { PAPER } else { MIST.gamma_multiply(1.25) })
                .font(egui::FontId::proportional(13.5))
                .align(egui::Align2::LEFT_CENTER)
                .margin(Margin::ZERO)
                .desired_width(field.width()),
        );
        let response =
            if view.page.title.is_empty() { response } else { response.on_hover_text(view.page.title.as_str()) };
        if std::mem::take(&mut self.focus_address) {
            response.request_focus();
            select_all(ui.ctx(), id, &self.address);
        } else if response.gained_focus() {
            select_all(ui.ctx(), id, &self.address);
        }
        if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            if let (Some(url), Some(web)) = (address_to_url(&self.address), &self.web) {
                web.navigate(&url);
            }
        } else if response.lost_focus() {
            self.address = shown_address(&self.shown.1);
        }

        // While a page loads, a thin gold line runs along the bottom of the bar.
        let line = Rect::from_min_max(pos2(bar.left(), bar.bottom() - 1.0), bar.right_bottom());
        ui.painter().rect_filled(line, CornerRadius::ZERO, LINE);
        if view.loading {
            let t = (ui.input(|i| i.time) * 0.8).fract() as f32;
            let width = bar.width() * 0.3;
            let x = bar.left() + (bar.width() + width) * t - width;
            let run = Rect::from_min_max(
                pos2(x.max(bar.left()), bar.bottom() - 2.0),
                pos2((x + width).min(bar.right()), bar.bottom()),
            );
            ui.painter().rect_filled(run, CornerRadius::ZERO, GOLD.gamma_multiply(0.85));
            ui.ctx().request_repaint();
        }
    }

    /// Under the page (seen while it starts, or when it could not).
    fn placeholder(&self, ui: &egui::Ui, rect: Rect, sliding: bool) {
        let (line, color) = match self.web.as_ref().map(Web::status) {
            None | Some(Status::Starting) => (text::BROWSER_STARTING.to_string(), MIST),
            Some(Status::Failed(e)) => (format!("{}\n{e}", text::BROWSER_FAILED), FAULT),
            Some(Status::Ready) => {
                // Sliding: where the page will be, a quiet globe.
                if sliding {
                    theme::paint_glyph(ui.painter(), rect.center(), glyph::GLOBE, 30.0, LINE);
                }
                return;
            }
        };
        let galley =
            ui.painter().layout(line, egui::FontId::proportional(13.5), color, (rect.width() - 48.0).max(80.0));
        let at = rect.center() - galley.size() / 2.0;
        ui.painter().galley(at, galley, color);
    }
}

/// Selects all of the address box, so what you type replaces it.
fn select_all(ctx: &egui::Context, id: Id, text: &str) {
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    state.cursor.set_char_range(Some(egui::text::CCursorRange::select_all_str(text)));
    state.store(ctx, id);
}

fn decode_icon(ctx: &egui::Context, png: &[u8], tab: u32) -> Option<TextureHandle> {
    let mut image = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?.into_rgba8();
    light_if_dark(&mut image);
    // Big icons are made small here, where it looks better than in the GPU.
    let image = if image.width() > 32 || image.height() > 32 {
        image::imageops::resize(&image, 32, 32, image::imageops::FilterType::Triangle)
    } else {
        image
    };
    let size = [image.width() as usize, image.height() as usize];
    let pixels = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    Some(ctx.load_texture(format!("favicon-{tab}"), pixels, egui::TextureOptions::LINEAR))
}

/// A dark drawing on a clear background (ChatGPT's black logo, say) disappears on Aureola's dark
/// tabs: it is drawn light instead. Icons with their own background stay as they are.
fn light_if_dark(image: &mut image::RgbaImage) {
    let total = image.pixels().len().max(1);
    let (mut solid, mut light) = (0usize, 0u64);
    for p in image.pixels() {
        if p[3] > 128 {
            solid += 1;
            light += (u64::from(p[0]) * 3 + u64::from(p[1]) * 6 + u64::from(p[2])) / 10;
        }
    }
    let clear = (total - solid) * 10 > total * 3;
    if solid > 0 && clear && light / (solid as u64) < 60 {
        for p in image.pixels_mut() {
            p[0] = 255 - p[0];
            p[1] = 255 - p[1];
            p[2] = 255 - p[2];
        }
    }
}

/// A tab's name: the page's title, or its site while it has none.
fn tab_title(tab: &TabInfo) -> String {
    let page = &tab.view.page;
    if !page.title.trim().is_empty() {
        page.title.clone()
    } else if page.url.is_empty() || page.url.starts_with("about:") || page.url.starts_with("data:") {
        text::BROWSER_NEW_TAB_TITLE.to_string()
    } else {
        text::site(&page.url)
    }
}

/// What the address box shows for a page: nothing for Aureola's own start page, and no "https://"
/// (like Chrome; a plain "http://" stays, since that is worth seeing).
fn shown_address(url: &str) -> String {
    if url.starts_with("about:") || url.starts_with("data:") {
        return String::new();
    }
    let bare = url.strip_prefix("https://").unwrap_or(url);
    // A site's front page: "meta.ai", not "meta.ai/".
    let host_at = bare.find("://").map_or(0, |i| i + 3);
    match bare.strip_suffix('/') {
        Some(front) if !front[host_at..].contains('/') => front.to_string(),
        _ => bare.to_string(),
    }
}

/// What you typed, as an address: a site ("meta.ai" becomes https://meta.ai) or else a search.
fn address_to_url(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() {
        return None;
    }
    let lower = typed.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return Some(typed.to_string());
    }
    // A file on this PC (a project's index.html): opened if it is a page.
    match super::local::file_url(typed) {
        Ok(Some(url)) => return Some(url),
        Ok(None) => {}
        Err(e) => {
            tracing::info!("address box: {e}");
            return None;
        }
    }
    let host = typed.split(['/', '?', '#']).next().unwrap_or_default();
    let looks_like_site = !typed.contains(char::is_whitespace)
        && (host.contains('.') || host.starts_with("localhost"))
        && !host.starts_with('.')
        && !host.ends_with('.');
    if looks_like_site {
        let local = host.starts_with("localhost") || host.starts_with("127.0.0.1");
        return Some(format!("{}://{typed}", if local { "http" } else { "https" }));
    }
    Some(format!("https://www.google.com/search?q={}", encode(typed)))
}

/// Percent-encoding for a search query.
fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_addresses() {
        assert_eq!(address_to_url("meta.ai").as_deref(), Some("https://meta.ai"));
        assert_eq!(address_to_url(" https://x.com/a ").as_deref(), Some("https://x.com/a"));
        assert_eq!(address_to_url("localhost:3000").as_deref(), Some("http://localhost:3000"));
        assert_eq!(
            address_to_url("como usar meta ai").as_deref(),
            Some("https://www.google.com/search?q=como+usar+meta+ai")
        );
        assert_eq!(address_to_url("ação").as_deref(), Some("https://www.google.com/search?q=a%C3%A7%C3%A3o"));
        assert_eq!(address_to_url("   "), None);
    }

    #[test]
    fn shown_addresses() {
        assert_eq!(shown_address("about:blank"), "");
        assert_eq!(shown_address("https://meta.ai/"), "meta.ai");
        assert_eq!(shown_address("https://chatgpt.com/c/123"), "chatgpt.com/c/123");
        assert_eq!(shown_address("http://localhost:3000/"), "http://localhost:3000");
        // What the box shows goes back to the same place.
        assert_eq!(
            address_to_url(&shown_address("https://meta.ai/chat?x=1")).as_deref(),
            Some("https://meta.ai/chat?x=1")
        );
    }
}

//! The floating mini-orb: a second, deferred viewport (like the ghost cursor in
//! [`crate::pointer`]) that shows only the orb while the main window is minimized. A click
//! asks the app to restore the full window; dragging it moves it (the OS moves the window on
//! `StartDrag`, egui only reports where it landed, which the app saves).
//!
//! The deferred callback cannot borrow `App`, so everything it needs crosses through the
//! statics here: the app publishes the phase and voice level each pass, and polls
//! [`take_restore`] and [`position`] back. Its orb is its own, drawn with the flat-glow
//! fallback (no GL context of its own to compile the shader in): the colour still follows
//! the phase — gold breathing, amber when Aureola needs an answer, grey offline.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use eframe::egui::{self, CursorIcon, PointerButton, Sense};

use crate::motion;
use crate::orb::{Orb, Phase};
use crate::window;

/// The mini orb is on (the main window steps aside minimized).
static ON: AtomicBool = AtomicBool::new(false);
/// The orb was clicked: the app restores the full window and clears this.
static RESTORE: AtomicBool = AtomicBool::new(false);
/// The viewport has been registered since it was last hidden (so its spot is set only once).
static SHOWN: AtomicBool = AtomicBool::new(false);
/// Where the orb floats (egui points, like the main window's saved position).
static POS: Mutex<Option<[f32; 2]>> = Mutex::new(None);
/// The mini orb's own painter state (flat glow: no GL context to compile the shader in).
static ORB: Mutex<Option<Orb>> = Mutex::new(None);

/// The orb's size in points.
const SIZE: f32 = 76.0;

pub fn set_on(on: bool) {
    ON.store(on, Ordering::Relaxed);
    if !on {
        SHOWN.store(false, Ordering::Relaxed);
    }
}

pub fn is_on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Asks the app to restore the full window (from the orb's click, or the global hotkey).
pub fn request_restore() {
    RESTORE.store(true, Ordering::Relaxed);
}

pub fn take_restore() -> bool {
    RESTORE.swap(false, Ordering::Relaxed)
}

/// Where the orb floats right now (egui points), if it has been shown.
pub fn position() -> Option<[f32; 2]> {
    POS.lock().ok().and_then(|pos| *pos)
}

fn id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("aureola-mini-orb")
}

pub fn hide(ctx: &egui::Context) {
    SHOWN.store(false, Ordering::Relaxed);
    ctx.send_viewport_cmd_to(id(), egui::ViewportCommand::Visible(false));
}

/// Shows the mini orb (or keeps it showing), registering the deferred viewport. Called every
/// pass while the app decides the orb is on; the callback then repaints itself at the phase's
/// rate and moves, clicks and reports through the statics above. `saved` is the last spot
/// (egui points); without one, the orb parks at the screen's bottom-right, above the taskbar.
pub fn show(ctx: &egui::Context, phase: Phase, level: f32, saved: Option<[f32; 2]>) {
    if !is_on() {
        if SHOWN.swap(false, Ordering::Relaxed) {
            hide(ctx);
        }
        return;
    }
    let first = !SHOWN.swap(true, Ordering::Relaxed);
    let mut builder = egui::ViewportBuilder::default()
        .with_title("Aureola")
        .with_inner_size([SIZE, SIZE])
        .with_visible(true)
        .with_active(false)
        .with_decorations(false)
        .with_resizable(false)
        .with_taskbar(false)
        .with_has_shadow(false)
        .with_transparent(true)
        .with_always_on_top();
    if first {
        // Only the first registration positions it: set every frame would fight the drag.
        let pos = saved.or_else(position).unwrap_or_else(default_pos);
        builder = builder.with_position(pos);
    }
    ctx.show_viewport_deferred(id(), builder, move |ui, _class| {
        let dt = 1.0 / 60.0;
        if let Ok(mut slot) = ORB.lock() {
            let orb = slot.get_or_insert_with(|| Orb::new(None));
            orb.hear(level, dt);
            orb.step(phase, dt, motion::reduced());
            // Breathing by size: the flat fallback has no shader pulse of its own.
            let t = ui.input(|i| i.time) as f32;
            let scale = if motion::reduced() { 1.0 } else { 0.93 + 0.07 * (t * 1.8).sin() };
            let rect = egui::Rect::from_center_size(ui.max_rect().center(), egui::Vec2::splat(SIZE * scale));
            orb.paint(&ui.painter_at(rect), rect);
        }
        if let Ok(mut pos) = POS.lock()
            && let Some(outer) = ui.input(|i| i.viewport().outer_rect)
        {
            *pos = Some([outer.min.x, outer.min.y]);
        }
        let response = ui.interact(ui.max_rect(), egui::Id::unique("mini-orb"), Sense::click_and_drag());
        if response.drag_started_by(PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            request_restore();
            ui.ctx().request_repaint();
        }
        ui.ctx().request_repaint_after(Duration::from_secs_f32(1.0 / phase.fps().max(1.0)));
    });
}

/// Bottom-right of the virtual screen, above where the taskbar usually sits (points).
fn default_pos() -> [f32; 2] {
    let (left, top, width, height, scale) = window::virtual_screen();
    let scale = if scale > 0.0 { scale } else { 1.0 };
    [(left + width) / scale - SIZE - 16.0, (top + height) / scale - SIZE - 52.0]
}

//! Aureola's cursor on the desktop: a small glowing comet, drawn in a transparent, click-through window
//! over the whole screen. It flies (along a curve) to where Aureola acts, leaving a fading trail and a
//! few sparks; a click sends out a ripple; while Aureola types, it becomes a glowing caret that follows
//! the text, and each letter typed rises from it and fades. It is only a picture: it takes no clicks.
//!
//! What to draw comes from `aureola_tools::desktop::cursor` (the desktop tools write it); the trail
//! and the sparks live here, between frames.

use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use aureola_tools::desktop::cursor::{self, Action, CursorFrame, Pointer};
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, Stroke, Vec2, pos2, vec2};

use crate::theme::{FAULT, GOLD};
use crate::window;

/// How long a point of the trail lasts.
const TRAIL: f32 = 0.38;
/// How long a ripple from a click lasts.
const RIPPLE: f32 = 0.55;
/// The light at the heart of the comet.
const CORE: Color32 = Color32::from_rgb(255, 247, 225);
/// A thin deep-teal edge, so the comet still reads on white windows.
const EDGE: Color32 = Color32::from_rgb(70, 48, 8);

struct Spark {
    at: Pos2,
    velocity: Vec2,
    born: Instant,
    life: f32,
    size: f32,
    /// A letter typed (it rises and fades), or a plain spark.
    glyph: Option<char>,
}

#[derive(Default)]
struct Comet {
    trail: VecDeque<(Instant, Pos2)>,
    sparks: Vec<Spark>,
    last: Option<(Instant, Pos2)>,
    strokes_seen: Option<u32>,
    last_stroke: Option<Instant>,
    seed: u32,
}

impl Comet {
    /// A small random number in -1..1 (no need for a real generator).
    fn jitter(&mut self) -> f32 {
        self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
    }

    fn busy(&self) -> bool {
        !self.trail.is_empty() || !self.sparks.is_empty()
    }
}

static COMET: Mutex<Option<Comet>> = Mutex::new(None);

/// Tells the tools where Aureola's cursor comes from (the orb on Aureola's window), then shows the
/// overlay while there is something to draw. Call every frame of Aureola's window.
pub fn overlay(ctx: &egui::Context) {
    let home = ctx.input(|i| {
        let viewport = i.viewport();
        if viewport.minimized == Some(true) {
            return None;
        }
        let scale = i.pixels_per_point();
        viewport.outer_rect.map(|r| [((r.min.x + 25.0) * scale) as i32, ((r.min.y + 20.0) * scale) as i32])
    });
    cursor::set_home(home);

    let id = egui::ViewportId::from_hash_of("aureola-agent-cursor");
    let lingering = COMET.lock().ok().is_some_and(|comet| comet.as_ref().is_some_and(Comet::busy));
    if cursor::frame().is_none() && !lingering {
        ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Visible(false));
        return;
    }
    let (left, top, width, height, scale) = window::virtual_screen();
    let viewport = egui::ViewportBuilder::default()
        .with_title("Aureola cursor")
        .with_position([left, top])
        .with_inner_size([width, height])
        .with_visible(true)
        .with_active(false)
        .with_decorations(false)
        .with_resizable(false)
        .with_taskbar(false)
        .with_has_shadow(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_mouse_passthrough(true);
    ctx.show_viewport_deferred(id, viewport, move |ui, _class| {
        let painter = ui.painter_at(ui.max_rect());
        let to_points = |p: [f32; 2]| pos2(p[0] / scale - left, p[1] / scale - top);
        if let Ok(mut comet) = COMET.lock() {
            let comet = comet.get_or_insert_with(Comet::default);
            paint(&painter, comet, cursor::frame().as_ref(), to_points, ui.input(|i| i.time));
        }
        ui.ctx().request_repaint_after(Duration::from_millis(16));
    });
    ctx.request_repaint_after(Duration::from_millis(16));
}

fn paint(
    painter: &Painter,
    comet: &mut Comet,
    frame: Option<&CursorFrame>,
    to_points: impl Fn([f32; 2]) -> Pos2,
    time: f64,
) {
    let now = Instant::now();
    let fade = frame.map_or(0.0, |frame| {
        let idle = now.saturating_duration_since(frame.last_active).as_secs_f32();
        (1.0 - (idle - 1.1) / 0.7).clamp(0.0, 1.0)
    });

    // Where the comet is, and what it left behind.
    let head = frame.map(|frame| to_points(frame.position(now)));
    if let Some(at) = head {
        let moved = comet.last.map_or(f32::INFINITY, |(_, last)| last.distance(at));
        // A jump (it came back somewhere else) leaves no streak across the screen.
        if moved > 300.0 {
            comet.trail.clear();
            comet.last = None;
        }
        let moved = if comet.last.is_some() { moved } else { f32::INFINITY };
        if moved > 0.4 {
            comet.trail.push_back((now, at));
        }
        // Sparks fly off while it moves fast.
        if let Some((then, last)) = comet.last {
            let dt = now.saturating_duration_since(then).as_secs_f32().max(1e-3);
            let speed = moved.min(400.0) / dt;
            if speed > 90.0 && moved.is_finite() {
                let back = (last - at).normalized();
                let side = vec2(-back.y, back.x);
                let (j1, j2, j3) = (comet.jitter(), comet.jitter(), comet.jitter());
                comet.sparks.push(Spark {
                    at: at + side * j1 * 3.0,
                    velocity: back * 24.0 + side * j2 * 18.0,
                    born: now,
                    life: 0.42 + 0.18 * j3.abs(),
                    size: 1.3 + 0.8 * j1.abs(),
                    glyph: None,
                });
            }
        }
        comet.last = Some((now, at));
    } else {
        comet.last = None;
    }
    comet.trail.retain(|(born, _)| now.saturating_duration_since(*born).as_secs_f32() < TRAIL);

    // Each letter typed rises from the caret.
    if let (Some(frame), Some(at)) = (frame, head) {
        let seen = *comet.strokes_seen.get_or_insert(frame.strokes);
        let new = frame.strokes.wrapping_sub(seen).min(4) as usize;
        if new > 0 {
            comet.last_stroke = Some(now);
            let typed: Vec<char> = frame.recent.chars().collect();
            for (i, ch) in typed.iter().rev().take(new).rev().enumerate() {
                let (j1, j2) = (comet.jitter(), comet.jitter());
                let delay = i as f32 * 0.02;
                if ch.is_whitespace() || ch.is_control() {
                    for _ in 0..3 {
                        let (a, b) = (comet.jitter(), comet.jitter());
                        comet.sparks.push(Spark {
                            at: at + vec2(4.0, 0.0),
                            velocity: vec2(16.0 + 20.0 * a.abs(), b * 26.0),
                            born: now,
                            life: 0.38,
                            size: 1.4,
                            glyph: None,
                        });
                    }
                } else {
                    comet.sparks.push(Spark {
                        at: at + vec2(7.0 + j1 * 2.0, -6.0),
                        velocity: vec2(10.0 + j2 * 6.0, -30.0),
                        born: now - Duration::from_secs_f32(delay),
                        life: 0.8,
                        size: 13.0,
                        glyph: Some(*ch),
                    });
                }
            }
        }
        comet.strokes_seen = Some(frame.strokes);
    }
    comet.sparks.retain(|spark| now.saturating_duration_since(spark.born).as_secs_f32() < spark.life);

    paint_trail(painter, &comet.trail, now, fade.max(0.35));
    for spark in &comet.sparks {
        paint_spark(painter, spark, now);
    }
    let (Some(frame), Some(at)) = (frame, head) else { return };
    let tint = if frame.pointer == Pointer::NotAllowed { FAULT } else { GOLD };
    let arrived = now.saturating_duration_since(frame.started + frame.duration).as_secs_f32();
    let moving = frame.progress(now) < 1.0;
    let writing = frame.action == Action::Type || frame.pointer == Pointer::Text;
    if writing {
        let since_stroke = comet.last_stroke.map_or(f32::INFINITY, |t| now.saturating_duration_since(t).as_secs_f32());
        paint_caret(painter, at, fade, since_stroke, time);
    } else {
        // A click presses the head in, briefly.
        let press = match frame.action {
            Action::Click | Action::DoubleClick if (0.0..0.16).contains(&arrived) => {
                1.0 - 0.3 * (arrived / 0.16 * std::f32::consts::PI).sin()
            }
            _ => 1.0,
        };
        paint_head(painter, at, fade, press, moving, tint, time);
    }
    let ripples = match frame.action {
        Action::Click | Action::Scroll => 1,
        Action::DoubleClick => 2,
        _ => 0,
    };
    for ripple in 0..ripples {
        paint_ripple(painter, at, arrived - ripple as f32 * 0.18, fade, tint);
    }
}

/// The trail: a ribbon that thins and fades with age, with a bright thread down its newest part.
fn paint_trail(painter: &Painter, trail: &VecDeque<(Instant, Pos2)>, now: Instant, fade: f32) {
    let points: Vec<(f32, Pos2)> =
        trail.iter().map(|(born, at)| (now.saturating_duration_since(*born).as_secs_f32() / TRAIL, *at)).collect();
    for pair in points.windows(2) {
        let [(age_a, a), (age_b, b)] = [pair[0], pair[1]];
        let life = 1.0 - (age_a + age_b) / 2.0;
        let width = 0.6 + 6.0 * life;
        let glow = GOLD.gamma_multiply(life.powf(1.6) * 0.42 * fade);
        painter.line_segment([a, b], Stroke::new(width, glow));
        painter.circle_filled(b, width / 2.0, glow);
        if life > 0.45 {
            painter.line_segment([a, b], Stroke::new(width * 0.32, CORE.gamma_multiply((life - 0.45) * 1.3 * fade)));
        }
    }
}

fn paint_spark(painter: &Painter, spark: &Spark, now: Instant) {
    let age = now.saturating_duration_since(spark.born).as_secs_f32();
    let t = (age / spark.life).clamp(0.0, 1.0);
    let at = spark.at + spark.velocity * age;
    match spark.glyph {
        Some(ch) => {
            // The letter: bright as it appears, gold as it rises, gone at the end.
            let alpha = if t < 0.12 { t / 0.12 } else { (1.0 - t) / 0.88 };
            let color = crate::theme::lerp(CORE, GOLD, (t * 1.6).min(1.0)).gamma_multiply(alpha);
            painter.circle_filled(at, 9.0, GOLD.gamma_multiply(0.07 * alpha));
            let font = FontId::proportional(spark.size);
            for offset in [vec2(1.0, 0.0), vec2(-1.0, 0.0), vec2(0.0, 1.0), vec2(0.0, -1.0)] {
                painter.text(at + offset, Align2::CENTER_CENTER, ch, font.clone(), EDGE.gamma_multiply(0.55 * alpha));
            }
            painter.text(at, Align2::CENTER_CENTER, ch, font, color);
        }
        None => {
            let alpha = (1.0 - t).powf(1.4);
            painter.circle_filled(at, spark.size * (1.0 - 0.5 * t), CORE.gamma_multiply(0.85 * alpha));
            painter.circle_filled(at, spark.size * 2.4, GOLD.gamma_multiply(0.12 * alpha));
        }
    }
}

/// The head: a soft glow, a bright core and a thin ring around it (a small aureola). While it flies,
/// the ring is an open arc that turns.
fn paint_head(painter: &Painter, at: Pos2, fade: f32, press: f32, moving: bool, tint: Color32, time: f64) {
    for (radius, alpha) in [(17.0, 0.045), (12.0, 0.09), (8.0, 0.2)] {
        painter.circle_filled(at, radius * press, tint.gamma_multiply(alpha * fade));
    }
    painter.circle_filled(at, 5.8 * press, EDGE.gamma_multiply(0.45 * fade));
    painter.circle_filled(at, 4.6 * press, CORE.gamma_multiply(fade));
    painter.circle_filled(at, 2.2 * press, Color32::WHITE.gamma_multiply(fade));
    let breathe = (time * 2.6).sin() as f32 * 0.6;
    let radius = (9.5 + breathe) * press;
    let ring = Stroke::new(1.3, tint.gamma_multiply(0.75 * fade));
    if moving {
        let start = (time * 7.0) as f32;
        let arc: Vec<Pos2> =
            (0..=20).map(|i| at + Vec2::angled(start + i as f32 / 20.0 * TAU * 0.7) * radius).collect();
        painter.add(egui::Shape::line(arc, ring));
    } else {
        painter.circle_stroke(at, radius, ring);
    }
}

/// Writing: the head becomes a glowing caret; it flares with each letter and breathes between them.
fn paint_caret(painter: &Painter, at: Pos2, fade: f32, since_stroke: f32, time: f64) {
    let flare = (1.0 - since_stroke / 0.18).clamp(0.0, 1.0);
    let breathe = if since_stroke > 0.5 { 0.7 + 0.3 * ((time * 4.0).sin() as f32 * 0.5 + 0.5) } else { 1.0 };
    let alpha = fade * breathe;
    let caret = Rect::from_center_size(at, vec2(2.6, 20.0));
    for (grow, glow) in [(9.0, 0.05), (5.0, 0.1), (2.5, 0.22)] {
        let grow = grow + flare * 3.0;
        painter.rect_filled(caret.expand(grow), CornerRadius::same(grow as u8 + 2), GOLD.gamma_multiply(glow * alpha));
    }
    painter.rect_filled(caret.expand(1.2), CornerRadius::same(3), EDGE.gamma_multiply(0.7 * alpha));
    painter.rect_filled(caret, CornerRadius::same(2), CORE.gamma_multiply(alpha));
    painter.circle_filled(caret.center_top(), 1.6, GOLD.gamma_multiply(alpha));
    painter.circle_filled(caret.center_bottom(), 1.6, GOLD.gamma_multiply(alpha));
}

/// A click: two rings that open out and fade, and a flash.
fn paint_ripple(painter: &Painter, at: Pos2, age: f32, fade: f32, tint: Color32) {
    if !(0.0..RIPPLE).contains(&age) {
        return;
    }
    let t = age / RIPPLE;
    let out = 1.0 - (1.0 - t).powi(3);
    if t < 0.4 {
        painter.circle_filled(at, 14.0 + 6.0 * t, tint.gamma_multiply((1.0 - t / 0.4) * 0.22 * fade));
    }
    painter.circle_stroke(
        at,
        6.0 + 26.0 * out,
        Stroke::new(2.2 - 1.6 * t, tint.gamma_multiply((1.0 - t) * 0.85 * fade)),
    );
    if t > 0.15 {
        let t2 = (t - 0.15) / 0.85;
        painter.circle_stroke(at, 6.0 + 16.0 * t2, Stroke::new(1.0, CORE.gamma_multiply((1.0 - t2) * 0.5 * fade)));
    }
}

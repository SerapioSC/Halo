//! The opening: the window starts black; a small golden halo lights up in the middle with
//! Auréola's name, breathes once, then rushes toward the user, growing until it swallows the
//! screen, and the app shows through its middle. A soft golden flash closes it. About 2.6 s; a click
//! or a key skips it, and with Windows' animation effects off it is a short fade.

use std::f32::consts::TAU;
use std::time::Instant;

use eframe::egui::{self, Align2, Color32, Id, LayerId, Mesh, Order, Pos2, Rect, Shape, Stroke, pos2};

use crate::theme::{self, GOLD, GOLD_HI};

/// The times of each part, in seconds from the start.
const LIGHT_UP: f32 = 0.45;
const RUSH_FROM: f32 = 1.25;
const RUSH_TO: f32 = 2.15;
const END: f32 = 2.6;
/// The short fade instead, with animation effects off.
const REDUCED_END: f32 = 0.35;
const SEGMENTS: usize = 120;

pub struct Intro {
    start: Option<Instant>,
    reduced: bool,
}

impl Intro {
    pub fn new(reduced: bool) -> Self {
        Self { start: Some(Instant::now()), reduced }
    }

    /// Off from the start (a preview, a window opened for a reminder…).
    pub fn none() -> Self {
        Self { start: None, reduced: true }
    }

    pub fn running(&self) -> bool {
        self.start.is_some()
    }

    /// Paints the opening over everything, while it runs; ends it when done or skipped.
    pub fn paint(&mut self, ctx: &egui::Context, window: Rect) {
        let Some(start) = self.start else { return };
        let t = start.elapsed().as_secs_f32();
        let skipped = ctx.input(|i| {
            i.pointer.any_pressed() || i.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. }))
        });
        let end = if self.reduced { REDUCED_END } else { END };
        if t >= end || (skipped && t > 0.15) {
            self.start = None;
            return;
        }
        ctx.request_repaint();
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::new("aureola-intro")));
        if self.reduced {
            let a = 1.0 - t / REDUCED_END;
            painter.rect_filled(window, egui::CornerRadius::ZERO, Color32::from_black_alpha(alpha(a)));
            return;
        }
        let center = window.center();
        // The farthest corner: once the halo is past it, the screen is swallowed.
        let far = window.width().hypot(window.height()) * 0.5 + 40.0;
        let small = window.width().min(window.height()) * 0.11;

        // The halo's radius: born small, breathing, then rushing out (faster and faster, like something
        // coming at you).
        let radius = if t < RUSH_FROM {
            let born = ease_out((t / LIGHT_UP).min(1.0));
            small * (0.35 + 0.65 * born) * (1.0 + 0.04 * (t * 5.0).sin() * born)
        } else {
            let p = ((t - RUSH_FROM) / (RUSH_TO - RUSH_FROM)).clamp(0.0, 1.0);
            small * (far / small).powf(p * p)
        };
        let light = (t / LIGHT_UP).min(1.0);

        // Black everywhere outside the halo (the app shows inside it once it rushes).
        let hole = if t < RUSH_FROM { 0.0 } else { radius };
        painter.add(Shape::mesh(outside(center, hole, far * 1.5)));

        // The halo: a bright core line with a soft glow around it, thicker as it comes closer.
        let width = 2.5 + radius * 0.035;
        let fade = if t > RUSH_TO { 1.0 - (t - RUSH_TO) / (END - RUSH_TO) } else { 1.0 };
        for (spread, strength) in [(9.0, 0.06), (5.0, 0.12), (2.6, 0.25), (1.4, 0.5)] {
            painter.circle_stroke(
                center,
                radius,
                Stroke::new(width * spread, GOLD.gamma_multiply(strength * light * fade)),
            );
        }
        painter.circle_stroke(center, radius, Stroke::new(width, GOLD_HI.gamma_multiply(light * fade)));

        // Before the rush: the name and a greeting under the halo.
        if t < RUSH_FROM + 0.15 {
            let words = (((t - 0.25) / 0.5).clamp(0.0, 1.0)) * (1.0 - ((t - RUSH_FROM + 0.1) / 0.25).clamp(0.0, 1.0));
            let below = center.y + small * 1.55;
            painter.text(
                pos2(center.x, below),
                Align2::CENTER_CENTER,
                "Auréola",
                theme::semibold(30.0),
                theme::PAPER.gamma_multiply(words),
            );
            painter.text(
                pos2(center.x, below + 32.0),
                Align2::CENTER_CENTER,
                "Paz seja contigo",
                egui::FontId::proportional(15.0),
                GOLD.gamma_multiply(words * 0.85),
            );
        }

        // As it passes the edges: a soft golden flash that fades.
        if t > RUSH_TO - 0.2 {
            let f = ((t - (RUSH_TO - 0.2)) / (END - RUSH_TO + 0.2)).clamp(0.0, 1.0);
            let flash = (1.0 - f) * (f * 6.0).min(1.0) * 0.28;
            painter.rect_filled(window, egui::CornerRadius::ZERO, GOLD_HI.gamma_multiply(flash));
        }
    }
}

fn alpha(a: f32) -> u8 {
    (a.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn ease_out(x: f32) -> f32 {
    1.0 - (1.0 - x).powi(3)
}

/// A black ring from `inner` to `outer` around `center`, with a soft inner edge.
fn outside(center: Pos2, inner: f32, outer: f32) -> Mesh {
    let mut mesh = Mesh::default();
    let soft = if inner > 0.0 { 24.0 } else { 0.0 };
    let radii = [(inner, 0u8), (inner + soft, 255u8), (outer, 255u8)];
    for i in 0..=SEGMENTS {
        let angle = i as f32 / SEGMENTS as f32 * TAU;
        let dir = egui::vec2(angle.cos(), angle.sin());
        for (r, a) in radii {
            mesh.colored_vertex(center + dir * r, Color32::from_black_alpha(a));
        }
    }
    let row = radii.len() as u32;
    for i in 0..SEGMENTS as u32 {
        let (a, b) = (i * row, (i + 1) * row);
        for k in 0..row - 1 {
            mesh.add_triangle(a + k, b + k, a + k + 1);
            mesh.add_triangle(a + k + 1, b + k, b + k + 1);
        }
    }
    mesh
}

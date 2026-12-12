//! The opening, kept quiet: the window starts as a plain graphite page; a thin golden halo lights up
//! in the middle, then comes toward the user, growing until it passes the edges, and the app shows
//! through its middle. About 1.7 s; a click or a key skips it, and with Windows' animation effects
//! off it is a short fade.

use std::f32::consts::TAU;
use std::time::Instant;

use eframe::egui::{self, Color32, Id, LayerId, Mesh, Order, Pos2, Rect, Shape, Stroke};

use crate::theme::{BG, GOLD, GOLD_HI};

/// The times of each part, in seconds from the start.
const LIGHT_UP: f32 = 0.35;
const RUSH_FROM: f32 = 0.85;
const RUSH_TO: f32 = 1.5;
const END: f32 = 1.7;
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
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("aureola-intro")));
        if self.reduced {
            let a = 1.0 - t / REDUCED_END;
            painter.rect_filled(window, egui::CornerRadius::ZERO, BG.gamma_multiply(a.clamp(0.0, 1.0)));
            return;
        }
        let center = window.center();
        // The farthest corner: once the halo is past it, the screen is swallowed.
        let far = window.width().hypot(window.height()) * 0.5 + 40.0;
        let small = window.width().min(window.height()) * 0.11;

        // The halo's radius: born small, then rushing out (faster and faster, like something coming at
        // you).
        let radius = if t < RUSH_FROM {
            let born = ease_out((t / LIGHT_UP).min(1.0));
            small * (0.6 + 0.4 * born)
        } else {
            let p = ((t - RUSH_FROM) / (RUSH_TO - RUSH_FROM)).clamp(0.0, 1.0);
            small * (far / small).powf(p * p)
        };
        let light = (t / LIGHT_UP).min(1.0);

        // The page everywhere outside the halo (the app shows inside it once it rushes).
        let hole = if t < RUSH_FROM { 0.0 } else { radius };
        painter.add(Shape::mesh(outside(center, hole, far * 1.5)));

        // The halo: a bright core line with a soft glow around it, thicker as it comes closer.
        let width = 1.5 + radius * 0.012;
        let fade = if t > RUSH_TO { 1.0 - (t - RUSH_TO) / (END - RUSH_TO) } else { 1.0 };
        for (spread, strength) in [(9.0, 0.05), (4.5, 0.12), (2.2, 0.3)] {
            painter.circle_stroke(
                center,
                radius,
                Stroke::new(width * spread, GOLD.gamma_multiply(strength * light * fade)),
            );
        }
        painter.circle_stroke(center, radius, Stroke::new(width * 1.6, GOLD_HI.gamma_multiply(light * fade)));

        // Two sparks of lightning running along the halo's edge, each with a crackling tail.
        for k in 0..2 {
            let head = t * 5.0 + k as f32 * std::f32::consts::PI;
            let points: Vec<Pos2> = (0..=28)
                .map(|i| {
                    let back = i as f32 / 28.0 * 1.3;
                    let angle = head - back;
                    let jag = (crackle(i as f32 + k as f32 * 31.0, t) - 0.5) * (4.0 + width * 2.0) * (1.0 - back / 1.6);
                    center + egui::vec2(angle.cos(), angle.sin()) * (radius + jag)
                })
                .collect();
            let alpha = light * fade;
            painter.add(Shape::line(points.clone(), Stroke::new(width * 3.0, GOLD.gamma_multiply(0.18 * alpha))));
            painter.add(Shape::line(points, Stroke::new(width * 0.9, Color32::WHITE.gamma_multiply(0.85 * alpha))));
        }
    }
}

/// A flicker between 0 and 1 that changes many times a second, different for each point.
fn crackle(i: f32, t: f32) -> f32 {
    ((i * 12.9898 + (t * 30.0).floor() * 78.233).sin() * 43_758.547).fract().abs()
}

fn ease_out(x: f32) -> f32 {
    1.0 - (1.0 - x).powi(3)
}

/// A ring of the page's color from `inner` to `outer` around `center`, with a soft inner edge.
fn outside(center: Pos2, inner: f32, outer: f32) -> Mesh {
    let mut mesh = Mesh::default();
    let soft = if inner > 0.0 { 24.0 } else { 0.0 };
    let radii = [(inner, 0u8), (inner + soft, 255u8), (outer, 255u8)];
    for i in 0..=SEGMENTS {
        let angle = i as f32 / SEGMENTS as f32 * TAU;
        let dir = egui::vec2(angle.cos(), angle.sin());
        for (r, a) in radii {
            mesh.colored_vertex(center + dir * r, Color32::from_rgba_unmultiplied(BG.r(), BG.g(), BG.b(), a));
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

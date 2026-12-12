//! The opening, in one motion with no pause: the window starts as a plain graphite page; a small golden
//! halo appears in the middle and works like a loader (a bright arc runs around it while it grows a
//! little), then, without stopping, it opens out past the edges and the app shows through its
//! middle. About 1.6 s; a click or a key skips it, and with Windows' animation effects off it is a
//! short fade.

use std::f32::consts::TAU;
use std::time::Instant;

use eframe::egui::{self, Color32, Id, LayerId, Mesh, Order, Pos2, Rect, Shape, Stroke};

use crate::theme::{BG, GOLD, GOLD_HI};

/// When the halo starts opening out, and when it has passed the edges, in seconds.
const OPEN_FROM: f32 = 0.85;
const OPEN_TO: f32 = 1.45;
const END: f32 = 1.6;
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
        // The farthest corner: once the halo is past it, the page is gone.
        let far = window.width().hypot(window.height()) * 0.5 + 40.0;
        let small = window.width().min(window.height()) * 0.1;

        // The radius never stops: it grows slowly while loading, then faster and faster outward.
        let loading = small * (0.7 + 0.45 * ease_out((t / OPEN_FROM).min(1.0)));
        let radius = if t < OPEN_FROM {
            loading
        } else {
            let p = ((t - OPEN_FROM) / (OPEN_TO - OPEN_FROM)).clamp(0.0, 1.0);
            let start = small * 1.15;
            start * (far / start).powf(p * p)
        };
        let light = ease_out((t / 0.25).min(1.0));
        let fade = if t > OPEN_TO { 1.0 - (t - OPEN_TO) / (END - OPEN_TO) } else { 1.0 };

        // The page everywhere outside the halo (the app shows inside it once it opens out).
        let hole = if t < OPEN_FROM { 0.0 } else { radius };
        painter.add(Shape::mesh(outside(center, hole, far * 1.5)));

        // The halo: a gold line with a soft glow around it.
        let width = 2.0 + radius * 0.012;
        let alpha = light * fade;
        for (spread, strength) in [(5.0, 0.05), (2.5, 0.14)] {
            painter.circle_stroke(center, radius, Stroke::new(width * spread, GOLD.gamma_multiply(strength * alpha)));
        }
        painter.circle_stroke(center, radius, Stroke::new(width, GOLD.gamma_multiply(alpha)));

        // The loader: a brighter arc running around the halo, a little longer as it goes.
        let head = t * 7.0;
        let length = 0.9 + 0.6 * (t / OPEN_TO).min(1.0);
        let arc: Vec<Pos2> = (0..=32)
            .map(|i| {
                let angle = head - i as f32 / 32.0 * length;
                center + egui::vec2(angle.cos(), angle.sin()) * radius
            })
            .collect();
        painter.add(Shape::line(arc, Stroke::new(width * 1.2, GOLD_HI.gamma_multiply(alpha))));
    }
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

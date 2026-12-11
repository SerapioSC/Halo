//! The window's golden border: a thin line of gold around the black page that brightens and flickers
//! with the voice (yours while Auréola listens, hers while she speaks) and glows a little while she
//! works. Painted over everything, inside the window's edge.

use eframe::egui::{self, CornerRadius, Id, LayerId, Order, Rect, Stroke, StrokeKind};

use crate::theme::{GOLD, GOLD_HI};

/// Windows 11's own corner.
const CORNER: u8 = 8;

#[derive(Default)]
pub struct Border {
    /// The light now, eased toward the target so it pulses instead of jumping.
    light: f32,
}

impl Border {
    /// `voice`: 0..1, the level heard or said now; `busy`: Auréola is at work; `dt`: seconds since
    /// the last frame. Returns whether it is still moving (to keep repainting).
    pub fn paint(
        &mut self,
        ctx: &egui::Context,
        window: Rect,
        voice: f32,
        busy: bool,
        dt: f32,
        maximized: bool,
    ) -> bool {
        let rest = if busy { 0.42 } else { 0.28 };
        let target = (rest + voice.clamp(0.0, 1.0) * 1.1).min(1.0);
        // Up fast (a flash on each syllable), down slower (a glow that lingers).
        let speed = if target > self.light { 18.0 } else { 4.0 };
        self.light += (target - self.light) * (1.0 - (-dt * speed).exp());
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("aureola-border")));
        let corner = if maximized { CornerRadius::ZERO } else { CornerRadius::same(CORNER) };
        let light = self.light;
        // The glow inside the edge: a few wider, fainter lines.
        for (inset, strength) in [(1.0, 0.55), (3.0, 0.22), (6.0, 0.1), (10.0, 0.045)] {
            painter.rect_stroke(
                window.shrink(inset),
                corner,
                Stroke::new(2.0 + inset * 0.6, GOLD.gamma_multiply(strength * light)),
                StrokeKind::Inside,
            );
        }
        // The line itself, from gold to pale gold at its brightest.
        let line = lerp_color(GOLD, GOLD_HI, ((light - 0.5) * 2.0).clamp(0.0, 1.0));
        painter.rect_stroke(
            window,
            corner,
            Stroke::new(1.5, line.gamma_multiply(0.45 + 0.55 * light)),
            StrokeKind::Inside,
        );
        (target - self.light).abs() > 0.01
    }
}

fn lerp_color(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let mix = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    egui::Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

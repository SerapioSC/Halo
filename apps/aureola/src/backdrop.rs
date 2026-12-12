//! Behind the conversation: three large, soft lights that drift slowly, like light seen through
//! frosted glass: mostly slate, a little warm gold. They glow a little more while Aureola works, listens or speaks.
//!
//! Cheap on purpose: three meshes of a few hundred triangles, no textures, no shaders. With
//! Windows' animation effects off they stand still.

use eframe::egui::{Color32, Mesh, Painter, Pos2, Rect, pos2};

/// One light: its color, how strong it is, its size (a share of the window's longer side), and
/// where it drifts (a share of the room, a slow loop around it).
struct Light {
    rgb: [u8; 3],
    alpha: f32,
    size: f32,
    home: [f32; 2],
    reach: [f32; 2],
    speed: [f32; 2],
    offset: f32,
}

const LIGHTS: [Light; 3] = [
    // Aureola's gold, high on the left.
    Light {
        rgb: [226, 188, 112],
        alpha: 0.06,
        size: 0.62,
        home: [0.22, 0.24],
        reach: [0.14, 0.12],
        speed: [0.11, 0.083],
        offset: 0.0,
    },
    // A deep slate blue, low on the right.
    Light {
        rgb: [52, 70, 120],
        alpha: 0.12,
        size: 0.72,
        home: [0.8, 0.72],
        reach: [0.12, 0.14],
        speed: [0.071, 0.097],
        offset: 2.1,
    },
    // A touch of grey violet that wanders across the bottom.
    Light {
        rgb: [96, 92, 140],
        alpha: 0.07,
        size: 0.5,
        home: [0.5, 1.0],
        reach: [0.3, 0.08],
        speed: [0.053, 0.061],
        offset: 4.4,
    },
];

/// Rings of a light, from its middle out: (distance, strength). Most of the light is near the
/// middle and it fades to nothing at the edge, so no edge is ever seen.
const RINGS: [(f32, f32); 5] = [(0.0, 1.0), (0.22, 0.78), (0.48, 0.42), (0.74, 0.14), (1.0, 0.0)];
const SEGMENTS: usize = 48;

/// Paints the lights in `room`. `time` in seconds (stand still: pass 0); `glow` 1 at rest, up to
/// about 2 while Aureola is busy or hears you.
pub fn paint(painter: &Painter, room: Rect, time: f64, glow: f32) {
    if room.width() < 1.0 || room.height() < 1.0 {
        return;
    }
    let painter = painter.with_clip_rect(room.intersect(painter.clip_rect()));
    let longest = room.width().max(room.height());
    let t = time as f32;
    for light in &LIGHTS {
        let x = light.home[0] + light.reach[0] * (t * light.speed[0] + light.offset).sin();
        let y = light.home[1] + light.reach[1] * (t * light.speed[1] + light.offset * 0.7).cos();
        let center = pos2(room.left() + x * room.width(), room.top() + y * room.height());
        // Each light also breathes a little, out of step with the others.
        let breath = 1.0 + 0.06 * (t * 0.31 + light.offset).sin();
        let radius = light.size * longest * breath;
        let alpha = (light.alpha * glow).min(0.42);
        painter.add(soft_disc(center, radius, light.rgb, alpha));
    }
}

/// A disc whose light fades from `alpha` in the middle to nothing at `radius`.
fn soft_disc(center: Pos2, radius: f32, rgb: [u8; 3], alpha: f32) -> Mesh {
    let mut mesh = Mesh::default();
    let color = |strength: f32| {
        let a = (alpha * strength * 255.0).round().clamp(0.0, 255.0) as u8;
        Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], a)
    };
    mesh.colored_vertex(center, color(RINGS[0].1));
    for &(distance, strength) in &RINGS[1..] {
        for i in 0..SEGMENTS {
            let angle = i as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
            let at = center + egui_vec(angle) * radius * distance;
            mesh.colored_vertex(at, color(strength));
        }
    }
    let n = SEGMENTS as u32;
    // The middle to the first ring.
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    // Ring to ring.
    for ring in 0..(RINGS.len() as u32 - 2) {
        let inner = 1 + ring * n;
        let outer = inner + n;
        for i in 0..n {
            let j = (i + 1) % n;
            mesh.add_triangle(inner + i, outer + i, outer + j);
            mesh.add_triangle(inner + i, outer + j, inner + j);
        }
    }
    mesh
}

fn egui_vec(angle: f32) -> eframe::egui::Vec2 {
    eframe::egui::vec2(angle.cos(), angle.sin())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_light_fades_to_nothing_at_its_edge() {
        let mesh = soft_disc(pos2(0.0, 0.0), 100.0, [64, 220, 255], 0.1);
        assert_eq!(mesh.vertices.len(), 1 + (RINGS.len() - 1) * SEGMENTS);
        assert!(mesh.vertices[0].color.a() > 0);
        assert!(mesh.vertices.last().is_some_and(|v| v.color.a() == 0));
        assert_eq!(mesh.indices.len(), 3 * SEGMENTS * (1 + 2 * (RINGS.len() - 2)));
    }
}

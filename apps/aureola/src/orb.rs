//! The orb: a lit sphere of slowly churning light drawn by one OpenGL fragment shader, with orbit
//! rings (thinking), outgoing ripples (acting) and breathing (idle, approval). Each state has a
//! look; the drawn parameters ease toward it (about 0.4 s), so changes never jump.

use std::sync::{Arc, Mutex};

use eframe::egui::{self, Color32, Rect};
use eframe::egui_glow;
use eframe::glow::{self, HasContext};

use crate::conversation::Activity;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Thinking,
    Writing,
    Acting,
    Approval,
    Error,
    Offline,
}

impl Phase {
    pub fn of(activity: Activity, connected: bool) -> Self {
        if !connected {
            return Self::Offline;
        }
        match activity {
            Activity::Idle => Self::Idle,
            Activity::Thinking => Self::Thinking,
            Activity::Writing => Self::Writing,
            Activity::Acting => Self::Acting,
            Activity::Approval => Self::Approval,
            Activity::Error => Self::Error,
        }
    }

    /// Frames per second worth drawing in this state.
    pub fn fps(self) -> f32 {
        match self {
            Self::Idle => 24.0,
            Self::Offline => 10.0,
            Self::Error => 30.0,
            Self::Approval => 45.0,
            Self::Thinking | Self::Writing | Self::Acting => 60.0,
        }
    }

    fn look(self) -> Look {
        // Gold: the halo's light.
        const GOLD: [f32; 3] = [0.89, 0.74, 0.44];
        let (color, energy, rings, pulse, breath, dim, speed) = match self {
            Self::Idle => (GOLD, 0.12, 0.18, 0.0, 1.0, 0.0, 0.45),
            Self::Thinking => (GOLD, 0.75, 1.0, 0.0, 0.4, 0.0, 1.3),
            Self::Writing => (GOLD, 0.55, 0.45, 0.0, 0.6, 0.0, 1.0),
            Self::Acting => ([0.98, 0.86, 0.6], 1.0, 0.55, 1.0, 0.3, 0.0, 1.4),
            Self::Approval => ([1.0, 0.59, 0.32], 0.45, 0.2, 0.55, 2.2, 0.0, 0.8),
            Self::Error => ([1.0, 0.42, 0.47], 0.35, 0.0, 0.0, 0.6, 0.0, 0.6),
            Self::Offline => ([0.55, 0.64, 0.72], 0.04, 0.0, 0.0, 0.3, 1.0, 0.2),
        };
        Look { color, energy, rings, pulse, breath, dim, speed }
    }
}

#[derive(Debug, Clone, Copy)]
struct Look {
    color: [f32; 3],
    energy: f32,
    rings: f32,
    pulse: f32,
    breath: f32,
    dim: f32,
    speed: f32,
}

impl Look {
    fn ease(&mut self, target: Look, k: f32) {
        let step = |a: &mut f32, b: f32| *a += (b - *a) * k;
        for i in 0..3 {
            step(&mut self.color[i], target.color[i]);
        }
        step(&mut self.energy, target.energy);
        step(&mut self.rings, target.rings);
        step(&mut self.pulse, target.pulse);
        step(&mut self.breath, target.breath);
        step(&mut self.dim, target.dim);
        step(&mut self.speed, target.speed);
    }
}

pub struct Orb {
    program: Option<Arc<Mutex<Program>>>,
    now: Look,
    time: f32,
    /// How loud you are while dictating (0 when not): the orb swells and churns with your voice.
    voice: f32,
}

impl Orb {
    /// `gl` is `None` without the OpenGL renderer: the orb is then a flat glow.
    pub fn new(gl: Option<&Arc<glow::Context>>) -> Self {
        let program = gl.and_then(|gl| match Program::new(gl) {
            Ok(program) => Some(Arc::new(Mutex::new(program))),
            Err(e) => {
                tracing::warn!("orb shader: {e}");
                None
            }
        });
        Self { program, now: Phase::Idle.look(), time: 100.0 * fastrand_seed(), voice: 0.0 }
    }

    /// Advances the animation by `dt` seconds toward `phase`.
    pub fn step(&mut self, phase: Phase, dt: f32, reduced_motion: bool) {
        let dt = dt.min(0.1);
        self.now.ease(phase.look(), 1.0 - (-dt * 6.0).exp());
        self.time += dt * self.now.speed * if reduced_motion { 0.25 } else { 1.0 };
    }

    /// Follows your voice while dictating (`level` 0 to 1; 0 when the microphone is off).
    pub fn hear(&mut self, level: f32, dt: f32) {
        let k = 1.0 - (-dt.min(0.1) * 14.0).exp();
        self.voice += (level.clamp(0.0, 1.0) - self.voice) * k;
    }

    /// Paints the orb at the painter's opacity (for coming in and going out: the shader draws
    /// itself, so it gets that opacity on its own).
    pub fn paint(&self, painter: &egui::Painter, rect: Rect) {
        let fade = painter.opacity().clamp(0.0, 1.0);
        if fade <= 0.0 {
            return;
        }
        let Some(program) = &self.program else {
            let c = self.now.color;
            let alpha = (200.0 * fade) as u8;
            let color = Color32::from_rgba_unmultiplied(
                (c[0] * 255.0) as u8,
                (c[1] * 255.0) as u8,
                (c[2] * 255.0) as u8,
                alpha,
            );
            painter.circle_filled(rect.center(), rect.width() * 0.25, color);
            return;
        };
        let program = program.clone();
        let (mut look, time) = (self.now, self.time);
        if self.voice > 0.01 {
            look.energy = (look.energy + 0.85 * self.voice).min(1.0);
            look.pulse = (look.pulse + 0.7 * self.voice).min(1.0);
            look.rings = (look.rings + 0.4 * self.voice).min(1.0);
        }
        let callback = egui_glow::CallbackFn::new(move |info, painter| {
            if let Ok(program) = program.lock() {
                program.draw(painter.gl(), &info, look, time, fade);
            }
        });
        painter.add(egui::PaintCallback { rect, callback: Arc::new(callback) });
    }

    pub fn destroy(&self, gl: &glow::Context) {
        if let Some(program) = &self.program
            && let Ok(program) = program.lock()
        {
            program.destroy(gl);
        }
    }
}

/// A start time that differs per launch, so two orbs never look the same.
fn fastrand_seed() -> f32 {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    (nanos % 1000) as f32 / 1000.0
}

const VERTEX: &str = r"
const vec2 corners[3] = vec2[3](vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
void main() { gl_Position = vec4(corners[gl_VertexID], 0.0, 1.0); }
";

// Output is premultiplied by alpha, which is how egui blends.
const FRAGMENT: &str = r"
uniform vec2 uRes;
uniform vec2 uOrigin;
uniform float uTime, uEnergy, uRings, uPulse, uBreath, uDim, uFade;
uniform vec3 uColor;
out vec4 outColor;

float hash(vec2 p) { p = fract(p * vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x * p.y); }
float noise(vec2 p) {
  vec2 i = floor(p), f = fract(p), u = f * f * (3.0 - 2.0 * f);
  return mix(mix(hash(i), hash(i + vec2(1, 0)), u.x), mix(hash(i + vec2(0, 1)), hash(i + vec2(1, 1)), u.x), u.y);
}
float fbm(vec2 p) {
  float v = 0.0, a = 0.5;
  for (int i = 0; i < 4; i++) { v += a * noise(p); p = p * 2.03 + vec2(1.7, 9.2); a *= 0.5; }
  return v;
}
float ring(vec2 p, float r, float tilt, float turn, float width) {
  float c = cos(turn), s = sin(turn);
  vec2 q = vec2(c * p.x - s * p.y, s * p.x + c * p.y);
  q.y /= tilt;
  return smoothstep(width, 0.0, abs(length(q) - r));
}

void main() {
  vec2 uv = (gl_FragCoord.xy - uOrigin - 0.5 * uRes) / (0.5 * min(uRes.x, uRes.y));
  float t = uTime;
  // Just the halo: a thick ring of light with nothing inside, like the icon.
  float R = 0.6 * (1.0 + uBreath * 0.03 * sin(t * 1.7));
  float d = length(uv);
  float off = abs(d - R);
  float ang = atan(uv.y, uv.x);
  // Light that runs around the ring, quicker at work.
  float a = ang - t * (0.2 + 0.9 * uEnergy);
  float n = fbm(vec2(cos(a), sin(a)) * 1.8 + vec2(t * 0.11, -t * 0.07));
  float shimmer = 0.7 + 0.6 * n;
  float w = 0.045 + 0.03 * uEnergy;
  vec3 col = uColor * exp(-(off * off) / (w * w)) * 0.55 * shimmer;
  col += mix(uColor, vec3(1.0), 0.4) * smoothstep(0.028, 0.004, off) * (0.7 + 0.3 * shimmer);
  col += uColor * exp(-off * (9.0 - 4.0 * uEnergy)) * (0.14 + 0.22 * uEnergy);

  // Two sparks of lightning chase each other along the ring's edge, each with a crackling tail.
  for (int k = 0; k < 2; k++) {
    float head = t * (1.6 + 1.4 * uEnergy) + float(k) * 3.14159;
    float behind = mod(head - ang, 6.28318);
    float tail = exp(-behind * 2.2);
    if (tail > 0.003) {
      float jag = (noise(vec2(ang * 18.0 + float(k) * 7.0, t * 24.0)) - 0.5) * 0.055 * (0.4 + tail);
      float bolt = smoothstep(0.012, 0.0, abs(d - R - jag));
      col += mix(uColor, vec3(1.0), 0.7) * bolt * tail * 1.4;
      col += uColor * exp(-abs(d - R) * 16.0) * tail * 0.35;
    }
  }

  // At work, a fainter second ring.
  col += uColor * ring(uv, R * 1.22, 1.0, 0.0, 0.01) * uRings * 0.3;

  float phase = fract(t * 0.6);
  col += uColor * smoothstep(0.02, 0.0, abs(d - (R + phase * 0.35))) * (1.0 - phase) * uPulse * 0.7;

  float grey = dot(col, vec3(0.3, 0.45, 0.25));
  col = mix(col, vec3(grey), uDim * 0.8) * (1.0 - uDim * 0.45);
  float alpha = clamp(max(max(col.r, col.g), col.b) * 1.15, 0.0, 1.0);
  outColor = vec4(min(col, vec3(alpha)), alpha) * uFade;
}
";

struct Program {
    program: glow::Program,
    vertex_array: glow::VertexArray,
}

impl Program {
    fn new(gl: &glow::Context) -> Result<Self, String> {
        let version = egui_glow::ShaderVersion::get(gl);
        if !version.is_new_shader_interface() {
            return Err(format!("needs GLSL 1.30+ / ES 3.0 ({version:?})"));
        }
        let header = format!(
            "{}\n{}",
            version.version_declaration(),
            if version.is_embedded() { "precision highp float;" } else { "" }
        );
        // SAFETY: plain OpenGL calls on the context eframe made current for this thread; every
        // object created here is deleted in `destroy` or on the error paths.
        unsafe {
            let program = gl.create_program()?;
            let mut shaders = Vec::new();
            for (kind, source) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, FRAGMENT)] {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, &format!("{header}\n{source}"));
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    let log = gl.get_shader_info_log(shader);
                    gl.delete_shader(shader);
                    gl.delete_program(program);
                    return Err(log);
                }
                gl.attach_shader(program, shader);
                shaders.push(shader);
            }
            gl.link_program(program);
            for shader in shaders {
                gl.detach_shader(program, shader);
                gl.delete_shader(shader);
            }
            if !gl.get_program_link_status(program) {
                let log = gl.get_program_info_log(program);
                gl.delete_program(program);
                return Err(log);
            }
            let vertex_array = gl.create_vertex_array()?;
            Ok(Self { program, vertex_array })
        }
    }

    fn draw(&self, gl: &glow::Context, info: &egui::PaintCallbackInfo, look: Look, time: f32, fade: f32) {
        let viewport = info.viewport_in_pixels();
        // SAFETY: as in `new`; egui_glow set the viewport and scissor to this rect before calling.
        unsafe {
            gl.use_program(Some(self.program));
            let u = |name: &str| gl.get_uniform_location(self.program, name);
            gl.uniform_2_f32(u("uRes").as_ref(), viewport.width_px as f32, viewport.height_px as f32);
            gl.uniform_2_f32(u("uOrigin").as_ref(), viewport.left_px as f32, viewport.from_bottom_px as f32);
            gl.uniform_1_f32(u("uTime").as_ref(), time);
            gl.uniform_1_f32(u("uEnergy").as_ref(), look.energy);
            gl.uniform_1_f32(u("uRings").as_ref(), look.rings);
            gl.uniform_1_f32(u("uPulse").as_ref(), look.pulse);
            gl.uniform_1_f32(u("uBreath").as_ref(), look.breath);
            gl.uniform_1_f32(u("uDim").as_ref(), look.dim);
            gl.uniform_1_f32(u("uFade").as_ref(), fade);
            gl.uniform_3_f32(u("uColor").as_ref(), look.color[0], look.color[1], look.color[2]);
            gl.bind_vertex_array(Some(self.vertex_array));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        }
    }

    fn destroy(&self, gl: &glow::Context) {
        // SAFETY: the objects were created on this context and are not used afterwards.
        unsafe {
            gl.delete_program(self.program);
            gl.delete_vertex_array(self.vertex_array);
        }
    }
}

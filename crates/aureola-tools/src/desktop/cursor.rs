//! Aureola's own cursor on the desktop: what the desktop tools tell Aureola's transparent overlay to draw
//! (a glowing comet that flies to where Aureola acts, and writes there). The user's mouse stays theirs:
//! this is only a picture of what Aureola is doing.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

static OVERLAY_READY: AtomicBool = AtomicBool::new(false);
static CURRENT: OnceLock<Mutex<Option<CursorFrame>>> = OnceLock::new();
static HOME: Mutex<Option<[i32; 2]>> = Mutex::new(None);
/// How long the cursor stays after Aureola's last action.
const VISIBLE_FOR: Duration = Duration::from_millis(1_800);
/// Within this, the next move starts where Aureola's cursor is, not back at home.
const RESUME_WITHIN: Duration = Duration::from_secs(6);
/// How many of the last typed characters a frame keeps (the overlay shows them as they come).
const RECENT: usize = 32;
/// How fast the head follows the text caret while typing.
const CARET_GLIDE: Duration = Duration::from_millis(70);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Move,
    Click,
    DoubleClick,
    Scroll,
    Drag,
    Type,
    Key,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pointer {
    Arrow,
    Text,
    Hand,
    Move,
    HorizontalResize,
    VerticalResize,
    NwSeResize,
    NeSwResize,
    NotAllowed,
}

#[derive(Debug, Clone)]
pub struct CursorFrame {
    pub from: [i32; 2],
    pub to: [i32; 2],
    pub started: Instant,
    pub duration: Duration,
    pub last_active: Instant,
    pub action: Action,
    pub pointer: Pointer,
    /// Characters typed so far (it only grows): the overlay shows each new one.
    pub strokes: u32,
    /// The last characters typed, newest last.
    pub recent: String,
}

impl CursorFrame {
    /// Progress from 0 to 1 along the glide.
    pub fn progress(&self, now: Instant) -> f32 {
        let duration = self.duration.as_secs_f32().max(0.001);
        (now.saturating_duration_since(self.started).as_secs_f32() / duration).clamp(0.0, 1.0)
    }

    /// Where the glide is at `progress`: along a gentle curve, slow at both ends.
    pub fn position_at(&self, progress: f32) -> [f32; 2] {
        let t = ease(progress.clamp(0.0, 1.0));
        let (a, b) = ([self.from[0] as f32, self.from[1] as f32], [self.to[0] as f32, self.to[1] as f32]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        // The curve bends to one side by a fraction of the distance (none for short hops).
        let bend = if dx.hypot(dy) > 40.0 { 0.16 } else { 0.0 };
        let control = [(a[0] + b[0]) / 2.0 - dy * bend, (a[1] + b[1]) / 2.0 + dx * bend];
        let u = 1.0 - t;
        [u * u * a[0] + 2.0 * u * t * control[0] + t * t * b[0], u * u * a[1] + 2.0 * u * t * control[1] + t * t * b[1]]
    }

    pub fn position(&self, now: Instant) -> [f32; 2] {
        self.position_at(self.progress(now))
    }

    fn rounded(&self, now: Instant) -> [i32; 2] {
        let [x, y] = self.position(now);
        [x.round() as i32, y.round() as i32]
    }
}

/// Ease in and out (cubic).
fn ease(t: f32) -> f32 {
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
}

fn current() -> &'static Mutex<Option<CursorFrame>> {
    CURRENT.get_or_init(|| Mutex::new(None))
}

pub fn attach_overlay() {
    OVERLAY_READY.store(true, Ordering::Release);
}

pub fn detach_overlay() {
    OVERLAY_READY.store(false, Ordering::Release);
}

pub fn overlay_ready() -> bool {
    OVERLAY_READY.load(Ordering::Acquire)
}

/// Where Aureola's cursor comes from when it has been away a while (Aureola's orb, on its window), in
/// physical desktop pixels. `None` while the window is hidden.
pub fn set_home(point: Option<[i32; 2]>) {
    if let Ok(mut home) = HOME.lock() {
        *home = point;
    }
}

fn home() -> Option<[i32; 2]> {
    HOME.lock().ok().and_then(|home| *home)
}

/// Sends Aureola's cursor gliding to `to`, from wherever it is now (or from Aureola's window, or from
/// `from` when neither is known; a drag always starts at `from`, what it grabs). Returns how long
/// the glide takes: wait that long before acting there, so the cursor arrives first.
pub fn move_to(from: [i32; 2], to: [i32; 2], action: Action, pointer: Pointer) -> Duration {
    let now = Instant::now();
    let Ok(mut current) = current().lock() else { return Duration::ZERO };
    let previous = current.as_ref();
    let resume = previous.filter(|frame| now.duration_since(frame.last_active) < RESUME_WITHIN);
    let start = if action == Action::Drag {
        from
    } else {
        resume.map(|frame| frame.rounded(now)).or_else(home).unwrap_or(from)
    };
    let duration = duration_for(start, to);
    *current = Some(CursorFrame {
        from: start,
        to,
        started: now,
        duration,
        last_active: now,
        action,
        pointer,
        strokes: previous.map_or(0, |frame| frame.strokes),
        recent: previous.map(|frame| frame.recent.clone()).unwrap_or_default(),
    });
    duration
}

/// Shows Aureola's cursor where it is (or at `point` if it is not on screen) doing `action`.
pub fn stay_at(point: [i32; 2], action: Action, pointer: Pointer) {
    let now = Instant::now();
    let Ok(mut current) = current().lock() else { return };
    let previous = current.as_ref();
    let at =
        previous.filter(|frame| now.duration_since(frame.last_active) < VISIBLE_FOR).map(|frame| frame.rounded(now));
    *current = Some(CursorFrame {
        from: at.unwrap_or(point),
        to: at.unwrap_or(point),
        started: now,
        duration: Duration::from_millis(1),
        last_active: now,
        action,
        pointer,
        strokes: previous.map_or(0, |frame| frame.strokes),
        recent: previous.map(|frame| frame.recent.clone()).unwrap_or_default(),
    });
}

/// One character typed. With `caret` (where the app's text caret is now), the cursor follows the
/// text as it is written.
pub fn typed(ch: char, caret: Option<[i32; 2]>) {
    let now = Instant::now();
    let Ok(mut current) = current().lock() else { return };
    let Some(frame) = current.as_mut() else { return };
    frame.strokes = frame.strokes.wrapping_add(1);
    frame.recent.push(ch);
    let extra = frame.recent.chars().count().saturating_sub(RECENT);
    if extra > 0 {
        frame.recent = frame.recent.chars().skip(extra).collect();
    }
    frame.last_active = now;
    if let Some(caret) = caret {
        glide_to_caret(frame, caret, now);
    }
}

/// Moves the cursor onto the text caret (when typing ends, say), without a letter.
pub fn follow(caret: [i32; 2]) {
    if let Ok(mut current) = current().lock()
        && let Some(frame) = current.as_mut()
    {
        glide_to_caret(frame, caret, Instant::now());
    }
}

fn glide_to_caret(frame: &mut CursorFrame, caret: [i32; 2], now: Instant) {
    if caret != frame.to {
        frame.from = frame.rounded(now);
        frame.to = caret;
        frame.started = now;
        frame.duration = CARET_GLIDE;
    }
}

/// Keeps the cursor visible through the gaps between input events.
pub fn ping() {
    if let Ok(mut current) = current().lock()
        && let Some(frame) = current.as_mut()
    {
        frame.last_active = Instant::now();
    }
}

pub fn frame() -> Option<CursorFrame> {
    let now = Instant::now();
    current().lock().ok()?.as_ref().filter(|frame| now.duration_since(frame.last_active) < VISIBLE_FOR).cloned()
}

/// A glide long enough to follow with the eye: short hops are quick, long flights take longer.
pub fn duration_for(from: [i32; 2], to: [i32; 2]) -> Duration {
    let dx = (to[0] - from[0]) as f32;
    let dy = (to[1] - from[1]) as f32;
    let distance = dx.hypot(dy);
    Duration::from_millis((320.0 + distance.sqrt() * 22.0).clamp(320.0, 1_100.0) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(from: [i32; 2], to: [i32; 2]) -> CursorFrame {
        let now = Instant::now();
        CursorFrame {
            from,
            to,
            started: now,
            duration: Duration::from_millis(500),
            last_active: now,
            action: Action::Move,
            pointer: Pointer::Arrow,
            strokes: 0,
            recent: String::new(),
        }
    }

    #[test]
    fn the_glide_starts_and_ends_on_its_points() {
        let f = frame([0, 0], [400, 300]);
        assert_eq!(f.position_at(0.0), [0.0, 0.0]);
        assert_eq!(f.position_at(1.0), [400.0, 300.0]);
        // Halfway it is off the straight line (it curves).
        let [x, y] = f.position_at(0.5);
        assert!((x * 300.0 - y * 400.0).abs() > 1_000.0);
    }

    #[test]
    fn short_hops_go_straight_and_quick() {
        let f = frame([10, 10], [30, 10]);
        assert_eq!(f.position_at(0.5)[1], 10.0);
        assert!(duration_for([0, 0], [20, 0]) < duration_for([0, 0], [1500, 900]));
        assert!(duration_for([0, 0], [5000, 5000]) <= Duration::from_millis(1_100));
    }

    #[test]
    fn easing_is_slow_at_both_ends() {
        assert!(ease(0.1) < 0.1 && ease(0.9) > 0.9);
        assert!((ease(0.5) - 0.5).abs() < 1e-6);
    }
}

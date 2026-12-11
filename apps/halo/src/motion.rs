//! Motion: things that appear (a message, a step, an answer) rise into place and fade in; the
//! window opens with the orb swelling out of a ripple. Short, and only when something changes.
//! With Windows' "Animation effects" off, everything is simply there.

use std::sync::OnceLock;

use eframe::egui::{self, Id};

/// How long an appearing piece takes (seconds), and how far it rises (points).
const APPEAR: f64 = 0.32;
const RISE: f32 = 10.0;

/// Windows' "Animation effects" setting (Settings > Accessibility > Visual effects) is off.
pub fn reduced() -> bool {
    static REDUCED: OnceLock<bool> = OnceLock::new();
    *REDUCED.get_or_init(|| {
        #[cfg(windows)]
        {
            use windows::Win32::UI::WindowsAndMessaging::{
                SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
            };
            let mut on = windows::core::BOOL(1);
            // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL to the pointer given.
            let read = unsafe {
                SystemParametersInfoW(
                    SPI_GETCLIENTAREAANIMATION,
                    0,
                    Some(&mut on as *mut _ as *mut _),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                )
            };
            read.is_ok() && !on.as_bool()
        }
        #[cfg(not(windows))]
        false
    })
}

/// 0 → 1 over `seconds` since `id` was first drawn (1 at once when motion is reduced). Keeps
/// the window drawing until it gets there.
pub fn since_first_seen(ui: &egui::Ui, id: Id, seconds: f64) -> f32 {
    if reduced() {
        return 1.0;
    }
    let now = ui.input(|i| i.time);
    let born = ui.data_mut(|d| *d.get_temp_mut_or_insert_with(id, || now));
    let t = ((now - born) / seconds).clamp(0.0, 1.0) as f32;
    if t < 1.0 {
        ui.ctx().request_repaint();
    }
    t
}

pub fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// Overshoots a little, then settles: for things that pop into being.
pub fn ease_out_back(t: f32) -> f32 {
    let c = 1.6;
    1.0 + (c + 1.0) * (t - 1.0).powi(3) + c * (t - 1.0).powi(2)
}

/// Draws `add` rising into place and fading in, the first time `id` is seen.
pub fn appear<R>(ui: &mut egui::Ui, id: Id, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let t = ease_out(since_first_seen(ui, id, APPEAR));
    if t < 1.0 {
        ui.add_space((1.0 - t) * RISE);
    }
    ui.scope(|ui| {
        ui.multiply_opacity(t);
        add(ui)
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easings_start_at_0_and_end_at_1() {
        for f in [ease_out, ease_out_back] {
            assert!(f(0.0).abs() < 1e-6);
            assert!((f(1.0) - 1.0).abs() < 1e-6);
        }
        assert!(ease_out_back(0.8) > 1.0, "it overshoots before settling");
    }
}

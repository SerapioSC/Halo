//! Aureola's look: the palette, the fonts (Windows' own: Segoe UI Variable for text, Segoe Fluent Icons
//! for icons, Consolas for code), and the small pieces every part of the window uses.

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily, FontId, Rect, Sense, Stroke, Vec2,
    WidgetInfo,
};
use egui::text::{LayoutJob, TextFormat};

// Graphite, paper-white text; a soft gold only where Auréola is alive (the halo, listening, at work),
// amber for permission, coral for faults. Gold is the accent, never the page.
pub const BG: Color32 = Color32::from_rgb(14, 16, 20);
/// The conversations' side, a shade off the page.
pub const SIDE_BG: Color32 = Color32::from_rgb(18, 20, 25);
pub const SURFACE: Color32 = Color32::from_rgb(24, 27, 33);
pub const SURFACE_HI: Color32 = Color32::from_rgb(33, 37, 45);
pub const LINE: Color32 = Color32::from_rgb(42, 47, 57);
pub const PAPER: Color32 = Color32::from_rgb(236, 239, 243);
pub const MIST: Color32 = Color32::from_rgb(152, 160, 174);
pub const FAINT: Color32 = Color32::from_rgb(100, 108, 122);
pub const GOLD: Color32 = Color32::from_rgb(226, 188, 112);
/// A lighter gold, for the border's peak while the user speaks.
pub const GOLD_HI: Color32 = Color32::from_rgb(246, 222, 166);
pub const AMBER: Color32 = Color32::from_rgb(255, 150, 82);
pub const FAULT: Color32 = Color32::from_rgb(255, 107, 120);
/// Lines added to a file.
pub const GROW: Color32 = Color32::from_rgb(87, 227, 137);
/// Windows' own red for a close button under the mouse.
pub const CLOSE_RED: Color32 = Color32::from_rgb(196, 43, 28);

pub const SEMIBOLD: &str = "semibold";
const ICONS: &str = "icons";

/// Segoe Fluent Icons (Windows 11) / Segoe MDL2 Assets (Windows 10) code points.
pub mod glyph {
    pub const BACK: char = '\u{E72B}';
    pub const FORWARD: char = '\u{E72A}';
    pub const RELOAD: char = '\u{E72C}';
    pub const CANCEL: char = '\u{E711}';
    pub const ADD: char = '\u{E710}';
    pub const GLOBE: char = '\u{E774}';
    pub const LOCK: char = '\u{E72E}';
    pub const SEARCH: char = '\u{E721}';
    pub const EYE: char = '\u{E7B3}';
    pub const POINTER: char = '\u{E7C9}';
    pub const KEYBOARD: char = '\u{E765}';
    pub const DOWN: char = '\u{E74B}';
    pub const UP: char = '\u{E74A}';
    pub const TABS: char = '\u{E737}';
    pub const FOLDER: char = '\u{E8B7}';
    pub const DOCUMENT: char = '\u{E8A5}';
    pub const EDIT: char = '\u{E70F}';
    pub const COPY: char = '\u{E8C8}';
    pub const MOVE: char = '\u{E8AB}';
    pub const DELETE: char = '\u{E74D}';
    pub const UNDO: char = '\u{E7A7}';
    pub const TERMINAL: char = '\u{E756}';
    pub const CODE: char = '\u{E943}';
    pub const PLAY: char = '\u{E768}';
    pub const SYNC: char = '\u{E895}';
    pub const LIBRARY: char = '\u{E8F1}';
    pub const PLUG: char = '\u{E83E}';
    pub const MIC: char = '\u{E720}';
    /// A microphone with waves: listening for Aureola's name.
    pub const WAKE: char = '\u{EC71}';
    pub const PHONE: char = '\u{E8EA}';
    pub const WINDOW: char = '\u{E7F4}';
    pub const OPEN: char = '\u{E8A7}';
    pub const SETTINGS: char = '\u{E713}';
    pub const POWER: char = '\u{E7E8}';
    pub const VOLUME: char = '\u{E767}';
    pub const CHEVRON_RIGHT: char = '\u{E76C}';
    pub const CHEVRON_DOWN: char = '\u{E70D}';
    pub const MINIMIZE: char = '\u{E921}';
    pub const MAXIMIZE: char = '\u{E922}';
    pub const RESTORE: char = '\u{E923}';
    pub const CLOSE: char = '\u{E8BB}';
    pub const SIDE_OPEN: char = '\u{E8A0}';
    pub const SIDE_CLOSE: char = '\u{E89F}';
    pub const CHAT: char = '\u{E8BD}';
    pub const ATTACH: char = '\u{E723}';
}

pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(ICONS.into()))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// Draws `glyph` centered on `center`.
pub fn paint_glyph(painter: &egui::Painter, center: egui::Pos2, glyph: char, size: f32, color: Color32) {
    painter.text(center, egui::Align2::CENTER_CENTER, glyph, icon_font(size), color);
}

/// A quiet square button with an icon, at `rect` (`id` tells it apart): a soft fill under the
/// mouse, a gold ring with the keyboard, gold when `on`.
pub fn icon_button_at(
    ui: &mut egui::Ui,
    rect: Rect,
    id: egui::Id,
    glyph: char,
    hint: &str,
    on: bool,
) -> egui::Response {
    let enabled = ui.is_enabled();
    let response = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, enabled, hint));
    let painter = ui.painter();
    let hovered = enabled && response.hovered();
    if hovered || on {
        let fill = if on { GOLD.gamma_multiply(0.14) } else { SURFACE_HI };
        painter.rect_filled(rect.shrink(2.0), CornerRadius::same(7), fill);
    }
    if response.has_focus() {
        painter.rect_stroke(rect.shrink(2.0), CornerRadius::same(7), Stroke::new(1.5, GOLD), egui::StrokeKind::Inside);
    }
    let ink = if !enabled {
        FAINT.gamma_multiply(0.7)
    } else if on {
        GOLD
    } else if hovered {
        PAPER
    } else {
        MIST
    };
    paint_glyph(painter, rect.center(), glyph, 13.0, ink);
    let response = response.on_hover_text(hint);
    if enabled { response.on_hover_cursor(CursorIcon::PointingHand) } else { response }
}

/// Text with a soft light passing over it, left to right: Aureola at work.
pub fn shimmer(text: &str, font: FontId, base: Color32, light: Color32, time: f64) -> LayoutJob {
    let count = text.chars().count().max(1) as f32;
    // The light crosses the text, then rests a moment off its end.
    let head = ((time * 0.9).fract() as f32) * (count + 8.0) - 4.0;
    let mut job = LayoutJob::default();
    for (i, c) in text.chars().enumerate() {
        let distance = (i as f32 - head).abs();
        let glow = (1.0 - distance / 4.0).clamp(0.0, 1.0);
        let color = lerp(base, light, glow * glow);
        let mut buffer = [0u8; 4];
        job.append(c.encode_utf8(&mut buffer), 0.0, TextFormat::simple(font.clone(), color));
    }
    job
}

pub fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let mix = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgba_unmultiplied(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()), mix(a.a(), b.a()))
}

/// A small spinning arc (a page loading).
pub fn spinner(painter: &egui::Painter, center: egui::Pos2, radius: f32, color: Color32, time: f64) {
    let start = (time * 6.0) as f32;
    let points: Vec<egui::Pos2> = (0..=16)
        .map(|i| {
            let angle = start + i as f32 / 16.0 * 4.4;
            center + Vec2::new(angle.cos(), angle.sin()) * radius
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(1.6, color)));
}

/// Truncates `text` to fit `width` (with an ellipsis) and paints it left-aligned at `rect`'s
/// vertical middle.
pub fn paint_clipped(painter: &egui::Painter, rect: Rect, text: &str, font: FontId, color: Color32) {
    let mut job = LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width().max(0.0));
    let galley = painter.layout_job(job);
    let at = egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
    painter.galley(at, galley, color);
}

/// Windows' own fonts and the dark look.
pub fn setup(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let dir = std::env::var_os("WINDIR").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from).join("Fonts");
    let read = |files: &[&str]| files.iter().find_map(|file| std::fs::read(dir.join(file)).ok());
    if let Some(bytes) = read(&["SegUIVar.ttf", "segoeui.ttf"]) {
        fonts.font_data.insert("segoe".into(), Arc::new(FontData::from_owned(bytes)));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "segoe".into());
    }
    if let Some(bytes) = read(&["consola.ttf", "cour.ttf"]) {
        fonts.font_data.insert("consolas".into(), Arc::new(FontData::from_owned(bytes)));
        fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "consolas".into());
    }
    // The named families always exist (egui panics on an unknown one); without their files they
    // fall back to the regular face.
    let proportional = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut semibold = proportional.clone();
    if let Some(bytes) = read(&["seguisb.ttf"]) {
        fonts.font_data.insert(SEMIBOLD.into(), Arc::new(FontData::from_owned(bytes)));
        semibold.insert(0, SEMIBOLD.into());
    }
    fonts.families.insert(FontFamily::Name(SEMIBOLD.into()), semibold);
    let mut icons = proportional;
    if let Some(bytes) = read(&["SegoeIcons.ttf", "segmdl2.ttf"]) {
        fonts.font_data.insert(ICONS.into(), Arc::new(FontData::from_owned(bytes)));
        icons.insert(0, ICONS.into());
    }
    fonts.families.insert(FontFamily::Name(ICONS.into()), icons);
    ctx.set_fonts(fonts);

    let mut style = (*ctx.global_style()).clone();
    style.visuals = egui::Visuals::dark();
    let visuals = &mut style.visuals;
    visuals.panel_fill = BG;
    visuals.window_fill = SURFACE;
    visuals.extreme_bg_color = SURFACE;
    visuals.hyperlink_color = GOLD;
    visuals.selection.bg_fill = GOLD.gamma_multiply(0.3);
    visuals.selection.stroke = Stroke::new(1.0, PAPER);
    visuals.text_cursor.stroke = Stroke::new(2.0, GOLD);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, PAPER);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    visuals.widgets.inactive.weak_bg_fill = SURFACE_HI;
    visuals.widgets.inactive.bg_fill = SURFACE_HI;
    visuals.widgets.hovered.weak_bg_fill = LINE;
    for widgets in [&mut visuals.widgets.inactive, &mut visuals.widgets.hovered, &mut visuals.widgets.active] {
        widgets.corner_radius = CornerRadius::same(8);
    }
    style.text_styles.insert(egui::TextStyle::Body, FontId::proportional(15.0));
    style.text_styles.insert(egui::TextStyle::Button, FontId::proportional(14.0));
    style.text_styles.insert(egui::TextStyle::Monospace, FontId::monospace(13.5));
    style.text_styles.insert(egui::TextStyle::Small, FontId::proportional(12.0));
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    ctx.set_global_style(style);
}

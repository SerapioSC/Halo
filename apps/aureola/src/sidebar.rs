//! The conversations, on the left: a new one at the top, then every earlier one, by day ("Hoje",
//! "Ontem", …), newest first. A click opens one; the bin under the mouse removes it (a second
//! click confirms). The side opens and closes with the button at the top left (Ctrl+Shift+S); in a
//! narrow window it slides over the conversation instead of pushing it aside.

use aureola_protocol::methods::{ConversationSearchHit, SessionInfo};
use eframe::egui::{self, Align2, Color32, CornerRadius, CursorIcon, FontId, Id, Rect, Sense, Stroke, pos2, vec2};

use crate::motion;
use crate::text;
use crate::theme::{self, FAINT, FAULT, GOLD, LINE, MIST, PAPER, SIDE_BG, SURFACE, SURFACE_HI, glyph};

/// How wide the side is.
pub const WIDTH: f32 = 264.0;
/// Below this window width the side floats over the conversation.
pub const DOCK_FROM: f32 = 760.0;
const ROW: f32 = 34.0;

pub enum Picked {
    New,
    Open(String),
    Delete(String),
    /// Search the conversations for this (Enter in the box; empty clears the hits).
    Search(String),
    Close,
}

/// How long "Apagar?" waits for its second click.
const CONFIRM_FOR: f64 = 4.0;

#[derive(Default)]
pub struct Sidebar {
    /// The conversation whose bin was clicked once, and when (a second click soon after removes
    /// it).
    confirm: Option<(String, f64)>,
    /// What is typed in the search box; while it is not empty, the list shows the hits instead.
    query: String,
}

impl Sidebar {
    /// Draws the side's content in `rect` (its full size, even while it slides: what is out of
    /// view is clipped). `current` is the conversation shown.
    #[allow(clippy::too_many_arguments)] // rect, list, hits, current, time and footer: one each.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        sessions: &[SessionInfo],
        hits: &[ConversationSearchHit],
        current: Option<&str>,
        now_ms: u64,
        footer: f32,
    ) -> Option<Picked> {
        let mut picked = None;
        let time = ui.input(|i| i.time);
        if let Some((_, at)) = &self.confirm {
            let left = CONFIRM_FOR - (time - at);
            if left <= 0.0 {
                self.confirm = None;
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left));
            }
        }
        let painter = ui.painter().clone();
        painter.rect_filled(rect, CornerRadius::ZERO, SIDE_BG);
        painter.vline(rect.right() - 0.5, rect.y_range(), Stroke::new(1.0, LINE));
        let inner = rect.shrink2(vec2(10.0, 0.0));

        // A new conversation.
        let new_rect = Rect::from_min_size(pos2(inner.left(), rect.top() + 8.0), vec2(inner.width(), 38.0));
        let response = ui.interact(new_rect, Id::unique("side-new"), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text::NEW_CHAT));
        let hovered = response.hovered() || response.has_focus();
        painter.rect(
            new_rect,
            CornerRadius::same(10),
            if hovered { SURFACE_HI } else { SURFACE },
            Stroke::new(1.0, LINE),
            egui::StrokeKind::Inside,
        );
        theme::paint_glyph(&painter, pos2(new_rect.left() + 18.0, new_rect.center().y), glyph::ADD, 12.0, PAPER);
        painter.text(
            pos2(new_rect.left() + 36.0, new_rect.center().y),
            Align2::LEFT_CENTER,
            text::NEW_CHAT,
            FontId::proportional(13.5),
            PAPER,
        );
        painter.text(
            pos2(new_rect.right() - 12.0, new_rect.center().y),
            Align2::RIGHT_CENTER,
            "Ctrl+N",
            FontId::proportional(11.5),
            FAINT,
        );
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            picked = Some(Picked::New);
        }

        // Search what was said before: Enter asks the brain, which answers with the hits;
        // clearing the box goes back to the list.
        let search_rect = Rect::from_min_size(pos2(inner.left(), new_rect.bottom() + 8.0), vec2(inner.width(), 30.0));
        let mut search_ui = ui.new_child(
            egui::UiBuilder::new().max_rect(search_rect).layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let response = search_ui.add(
            egui::TextEdit::singleline(&mut self.query).hint_text(text::SEARCH_HINT).desired_width(search_rect.width()),
        );
        if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            picked = Some(Picked::Search(self.query.clone()));
        } else if response.changed() && self.query.is_empty() {
            picked = Some(Picked::Search(String::new()));
        }

        // The list.
        let list = Rect::from_min_max(pos2(rect.left(), search_rect.bottom() + 10.0), rect.max - vec2(0.0, footer));
        let mut child =
            ui.new_child(egui::UiBuilder::new().max_rect(list).layout(egui::Layout::top_down(egui::Align::Min)));
        child.set_clip_rect(list.intersect(ui.clip_rect()));
        egui::ScrollArea::vertical().id_salt("side-list").auto_shrink([false, false]).show(&mut child, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            if !self.query.is_empty() {
                if hits.is_empty() {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.add_space(20.0);
                        ui.label(egui::RichText::new(text::NO_MATCHES).size(12.5).color(FAINT));
                    });
                } else {
                    for hit in hits {
                        if let Some(p) = hit_row(ui, hit, current == Some(hit.session_id.as_str())) {
                            picked = Some(p);
                        }
                    }
                }
                ui.add_space(12.0);
                return;
            }
            if sessions.is_empty() {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.add_space(20.0);
                    ui.label(egui::RichText::new(text::NO_CHATS).size(12.5).color(FAINT));
                });
                return;
            }
            let today = local_day(now_ms);
            let mut last_group = None;
            for session in sessions {
                let group = group(today, local_day(session.updated_ms));
                if last_group != Some(group) {
                    if last_group.is_some() {
                        ui.add_space(10.0);
                    }
                    let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
                    ui.painter().text(
                        pos2(head.left() + 20.0, head.center().y),
                        Align2::LEFT_CENTER,
                        group,
                        theme::semibold(11.5),
                        FAINT,
                    );
                    last_group = Some(group);
                }
                if let Some(p) = self.row(ui, session, current == Some(session.session_id.as_str())) {
                    picked = Some(p);
                }
            }
            ui.add_space(12.0);
        });
        picked
    }

    fn row(&mut self, ui: &mut egui::Ui, session: &SessionInfo, current: bool) -> Option<Picked> {
        let mut picked = None;
        let time = ui.input(|i| i.time);
        let (full, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        let rect = full.shrink2(vec2(10.0, 1.0));
        let id = Id::unique(("side-row", &session.session_id));
        let response = ui.interact(rect, id, Sense::click());
        let title = if session.title.is_empty() { text::UNTITLED } else { session.title.as_str() };
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
        let bin_id = id.with("bin");
        // The bin shows under the mouse, and for the keyboard on the row (or on the bin itself).
        // "Under the mouse" is the row's area, not the row's own hover: the bin sits on top of the
        // row, so over the bin the row is not hovered, and the bin would hide and show each frame.
        let hovered = ui.rect_contains_pointer(rect) || response.has_focus() || ui.memory(|m| m.has_focus(bin_id));
        let confirming = self.confirm.as_ref().is_some_and(|(c, _)| c == &session.session_id);
        let painter = ui.painter();
        if current || hovered || confirming {
            let fill = if current { SURFACE_HI } else { SURFACE };
            painter.rect_filled(rect, CornerRadius::same(8), fill);
        }
        if current {
            // A thin gold mark: the conversation on screen.
            let mark = Rect::from_min_size(pos2(rect.left(), rect.center().y - 7.0), vec2(2.5, 14.0));
            painter.rect_filled(mark, CornerRadius::same(2), GOLD);
        }

        // The bin (or its confirmation), under the mouse.
        let mut right = rect.right() - 8.0;
        let show_bin = (hovered || confirming) && !session.running;
        let mut bin_clicked = false;
        if show_bin {
            let (label, width) = if confirming { (Some(text::DELETE_CONFIRM), 70.0) } else { (None, 26.0) };
            let bin = Rect::from_min_max(pos2(right - width, rect.top() + 5.0), pos2(right, rect.bottom() - 5.0));
            let bin_response = ui.interact(bin, bin_id, Sense::click());
            let bin_label = if confirming { text::DELETE_CONFIRM_HINT } else { text::DELETE_HINT };
            bin_response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, bin_label));
            let over = bin_response.hovered() || bin_response.has_focus();
            if confirming {
                painter.rect_filled(bin, CornerRadius::same(6), FAULT.gamma_multiply(if over { 0.32 } else { 0.2 }));
            } else if over {
                painter.rect_filled(bin, CornerRadius::same(6), SURFACE_HI);
            }
            match label {
                Some(label) => {
                    painter.text(bin.center(), Align2::CENTER_CENTER, label, FontId::proportional(12.0), FAULT);
                }
                None => theme::paint_glyph(painter, bin.center(), glyph::DELETE, 11.5, if over { FAULT } else { MIST }),
            }
            let hint = if confirming { text::DELETE_CONFIRM_HINT } else { text::DELETE_HINT };
            if bin_response.on_hover_text(hint).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                bin_clicked = true;
                if confirming {
                    self.confirm = None;
                    picked = Some(Picked::Delete(session.session_id.clone()));
                } else {
                    self.confirm = Some((session.session_id.clone(), time));
                }
            }
            right = bin.left() - 4.0;
        } else if session.running {
            // At work: a small breathing gold dot.
            let glow = 0.55 + 0.45 * ((time * 3.0).sin() as f32);
            painter.circle_filled(pos2(right - 6.0, rect.center().y), 3.5, GOLD.gamma_multiply(glow));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
            right -= 18.0;
        }
        let ink = if current || hovered { PAPER } else { theme::lerp(MIST, PAPER, 0.35) };
        let room = Rect::from_min_max(pos2(rect.left() + 12.0, rect.top()), pos2(right, rect.bottom()));
        theme::paint_clipped(painter, room, title, FontId::proportional(13.5), ink);

        if !bin_clicked && response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            picked = Some(Picked::Open(session.session_id.clone()));
        }
        picked
    }
}

/// One search hit: the conversation's title over the text that matched. A click opens it.
fn hit_row(ui: &mut egui::Ui, hit: &ConversationSearchHit, current: bool) -> Option<Picked> {
    let (full, _) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::hover());
    let rect = full.shrink2(vec2(10.0, 2.0));
    let id = Id::unique(("side-hit", &hit.session_id));
    let response = ui.interact(rect, id, Sense::click());
    let title = hit.title.as_deref().filter(|t| !t.is_empty()).unwrap_or(text::UNTITLED);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
    let hovered = ui.rect_contains_pointer(rect) || response.has_focus();
    let painter = ui.painter();
    if current || hovered {
        painter.rect_filled(rect, CornerRadius::same(8), if current { SURFACE_HI } else { SURFACE });
    }
    if current {
        let mark = Rect::from_min_size(pos2(rect.left(), rect.center().y - 7.0), vec2(2.5, 14.0));
        painter.rect_filled(mark, CornerRadius::same(2), GOLD);
    }
    let ink = if current || hovered { PAPER } else { theme::lerp(MIST, PAPER, 0.35) };
    let room =
        Rect::from_min_max(pos2(rect.left() + 12.0, rect.top() + 7.0), pos2(rect.right() - 8.0, rect.top() + 26.0));
    theme::paint_clipped(painter, room, title, FontId::proportional(13.5), ink);
    let room =
        Rect::from_min_max(pos2(rect.left() + 12.0, rect.top() + 27.0), pos2(rect.right() - 8.0, rect.bottom() - 4.0));
    theme::paint_clipped(painter, room, &hit.snippet, FontId::proportional(12.0), FAINT);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked().then(|| Picked::Open(hit.session_id.clone()))
}

/// Draws the side: docked on the left (it takes room from the conversation) or, in a narrow
/// window, floating over it with the rest dimmed. `shown` goes 0 → 1 as it opens.
pub fn place(ctx: &egui::Context, window: Rect, top: f32, shown: f32, docked: bool) -> (Rect, Option<Rect>) {
    let eased = motion::ease_out(shown);
    let width = WIDTH * eased;
    let full =
        Rect::from_min_max(pos2(window.left() + width - WIDTH, top), pos2(window.left() + width, window.bottom()));
    if docked {
        return (full, None);
    }
    // Floating: the conversation behind is dimmed, and a click there closes the side.
    let scrim = Rect::from_min_max(pos2(full.right(), top), window.max);
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, Id::unique("side-scrim")));
    painter.rect_filled(scrim, CornerRadius::ZERO, Color32::from_black_alpha((110.0 * eased) as u8));
    // Its shadow on the conversation.
    for (spread, alpha) in [(18.0, 0.10), (8.0, 0.18), (3.0, 0.3)] {
        let shade = Rect::from_min_max(pos2(full.right(), top), pos2(full.right() + spread, window.bottom()));
        painter.rect_filled(shade, CornerRadius::ZERO, Color32::from_black_alpha((255.0 * alpha * eased) as u8));
    }
    (full, Some(scrim))
}

/// Which day `ms` (Unix ms) is, in Windows' time zone.
pub fn local_day(ms: u64) -> i64 {
    (ms as i64 / 1000 + aureola_core::time::local_offset_secs()).div_euclid(86_400)
}

fn group(today: i64, day: i64) -> &'static str {
    match today - day {
        ..=0 => text::GROUP_TODAY,
        1 => text::GROUP_YESTERDAY,
        2..=6 => text::GROUP_WEEK,
        7..=29 => text::GROUP_MONTH,
        _ => text::GROUP_OLDER,
    }
}

/// Seconds Windows' clock is ahead of UTC (negative in Brazil).
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversations_group_by_day() {
        assert_eq!(group(100, 100), text::GROUP_TODAY);
        assert_eq!(group(100, 99), text::GROUP_YESTERDAY);
        assert_eq!(group(100, 95), text::GROUP_WEEK);
        assert_eq!(group(100, 80), text::GROUP_MONTH);
        assert_eq!(group(100, 10), text::GROUP_OLDER);
        let offset = aureola_core::time::local_offset_secs();
        assert_eq!(offset % 900, 0);
        assert!(offset.abs() <= 14 * 3600);
    }
}

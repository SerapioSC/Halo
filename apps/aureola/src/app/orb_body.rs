//! The orb alone, big in the middle: what Aureola is doing, what it heard, and the caption of
//! what it is saying, word by word in step with its voice. Moved out of `app.rs` verbatim.

use super::*;

impl App {
    /// Only the orb, big in the middle; under it a caption (what you say, what Aureola is doing, the
    /// words it says as it says them, or what went wrong); at the bottom the microphone (on or
    /// mute) and the chat, which fade out while the mouse is away. Touching the orb talks. `fade`
    /// (0 to 1) brings it all in when the chat closes.
    pub(super) fn orb_body(&mut self, ui: &mut egui::Ui, time: f64, fade: f32) -> Option<Action> {
        let mut action = None;
        let area = ui.max_rect();
        ui.multiply_opacity(fade);
        let controls_y = area.bottom() - 46.0;
        let room = (controls_y - 34.0 - area.top()).max(160.0);
        let size = (area.width().min(room) * 0.62).clamp(140.0, 360.0) * (0.94 + 0.06 * fade);
        let center = pos2(area.center().x, area.top() + room * 0.42);
        let rect = Rect::from_center_size(center, Vec2::splat(size));
        let listening = self.dictation.is_some();
        let speaking = self.speaker.as_ref().is_some_and(Speaker::active);
        let painter = ui.painter().clone();
        if listening {
            // A soft ring that breathes while Aureola listens, wider as you speak up.
            let level = self.dictation.as_mut().map_or(0.0, |d| d.level());
            let pulse = 0.5 + 0.5 * (time * 2.4).sin() as f32;
            painter.circle_stroke(
                center,
                size * 0.4 + 8.0 * level + 3.0 * pulse,
                Stroke::new(1.5, GOLD.gamma_multiply(0.18 + 0.35 * level)),
            );
        }
        self.orb.paint(&painter, rect);
        let touch = ui.interact(
            Rect::from_center_size(center, Vec2::splat(size * 0.6)),
            Id::unique("orb-talk"),
            Sense::click(),
        );
        touch.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, text::ORB_TALK));
        if touch.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(text::ORB_TALK).clicked() {
            action = Some(Action::Talk);
        }

        // The caption comes in softly each time what it says changes.
        let (key, mut job) = self.orb_caption(listening, speaking);
        if key != self.caption.0 {
            self.caption = (key, time);
        }
        let k = if motion::reduced() {
            1.0
        } else {
            motion::ease_out(((time - self.caption.1) / 0.3).clamp(0.0, 1.0) as f32)
        };
        if k < 1.0 {
            ui.ctx().request_repaint();
        }
        job.wrap = TextWrapping {
            max_width: (area.width() - 2.0 * SIDE).clamp(120.0, 560.0),
            max_rows: 3,
            ..Default::default()
        };
        job.halign = Align::Center;
        let galley = painter.layout_job(job);
        let top = (center.y + size * 0.4).min(controls_y - 40.0 - galley.size().y);
        let mut caption = painter.clone();
        caption.multiply_opacity(k);
        caption.galley(pos2(center.x, top + (1.0 - k) * 6.0), galley, PAPER);

        // The microphone and the chat, at the bottom: clear while the mouse is near (or Aureola is
        // busy with you), faint otherwise.
        let mic = Rect::from_center_size(pos2(center.x - 30.0, controls_y), Vec2::splat(44.0));
        let chat = Rect::from_center_size(pos2(center.x + 30.0, controls_y), Vec2::splat(44.0));
        let near = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| p.distance(pos2(center.x, controls_y)) < 150.0);
        let shown = ui.ctx().animate_bool_with_time(Id::unique("orb-controls"), near || listening || self.busy(), 0.3);
        let show_alpha = 0.16 + 0.84 * shown;
        let muted = !self.wake_on;

        let response = ui.interact(mic, Id::unique("orb-mute"), Sense::click());
        let lift = if response.hovered() { SURFACE_HI } else { SURFACE };
        let stroke = if muted { FAULT.gamma_multiply(0.6 * show_alpha) } else { LINE.gamma_multiply(show_alpha) };
        let ink = if muted { FAULT.gamma_multiply(show_alpha) } else { PAPER.gamma_multiply(show_alpha) };
        painter.circle_filled(mic.center(), 21.0, lift.gamma_multiply(show_alpha));
        painter.circle_stroke(mic.center(), 21.0, Stroke::new(1.0, stroke));
        theme::paint_glyph(&painter, mic.center(), glyph::MIC, 16.0, ink);
        if muted {
            let d = vec2(9.0, -9.0);
            painter
                .line_segment([mic.center() - d, mic.center() + d], Stroke::new(2.0, FAULT.gamma_multiply(show_alpha)));
        }
        let hint = if muted { text::UNMUTE } else { text::MUTE };
        response.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, !muted, hint));
        if response.on_hover_text(hint).on_hover_cursor(CursorIcon::PointingHand).clicked() {
            action = Some(Action::Mute);
        }

        let response = ui.interact(chat, Id::unique("orb-chat"), Sense::click());
        let lift = if response.hovered() { SURFACE_HI } else { SURFACE };
        painter.circle_filled(chat.center(), 21.0, lift.gamma_multiply(show_alpha));
        painter.circle_stroke(chat.center(), 21.0, Stroke::new(1.0, LINE.gamma_multiply(show_alpha)));
        theme::paint_glyph(&painter, chat.center(), glyph::CHAT, 16.0, PAPER.gamma_multiply(show_alpha));
        response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, text::CHAT_SHOW));
        if response.on_hover_text(text::CHAT_SHOW).on_hover_cursor(CursorIcon::PointingHand).clicked() {
            action = Some(Action::Chat);
        }
        action
    }

    /// What the caption under the orb says now, and a key that changes when it should come in
    /// anew (not with every word you say, but with each step Aureola takes and each piece it says).
    fn orb_caption(&self, listening: bool, speaking: bool) -> (u64, LayoutJob) {
        use std::hash::{Hash, Hasher};
        let key = |what: &dyn Fn(&mut std::collections::hash_map::DefaultHasher)| {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            what(&mut hasher);
            hasher.finish()
        };
        let plain = |text: &str, color: Color32| {
            LayoutJob::simple(text.to_string(), FontId::proportional(16.0), color, f32::INFINITY)
        };
        if let Some(notice) = &self.notice {
            return (key(&|h| ("notice", notice).hash(h)), plain(notice, FAULT));
        }
        if listening {
            let words = self.draft.trim();
            let job =
                if words.is_empty() { plain(text::ORB_LISTENING, GOLD) } else { plain(&last_words(words, 120), PAPER) };
            return (key(&|h| "listening".hash(h)), job);
        }
        if self.busy() {
            // The step Aureola is taking, in its own words ("abrir youtube.com"), or that it thinks.
            let doing = self.conversation.latest().and_then(|turn| {
                turn.steps.iter().rev().find_map(|step| match step {
                    Step::Tool(tool) if matches!(tool.state, ToolState::Running | ToolState::Waiting) => {
                        Some(tool.summary.clone())
                    }
                    _ => None,
                })
            });
            let line = match doing {
                Some(doing) if !doing.trim().is_empty() => format!("{}…", sentence_case(doing.trim())),
                _ if matches!(self.phase(), Phase::Acting) => text::ORB_WORKING.to_string(),
                _ => text::ORB_THINKING.to_string(),
            };
            return (key(&|h| ("busy", &line).hash(h)), plain(&line, MIST));
        }
        if speaking && let Some(speaker) = &self.speaker {
            // The words as they are said: what is said so far bright, the rest of the piece faint.
            let (piece, said, coming) = spoken_caption(speaker.words(), speaker.progress().unwrap_or(0.0));
            let mut job = LayoutJob::default();
            let format = |color| egui::TextFormat { font_id: FontId::proportional(17.0), color, ..Default::default() };
            job.append(&said, 0.0, format(PAPER));
            job.append(&coming, 0.0, format(FAINT));
            return (key(&|h| ("speak", speaker.words(), piece).hash(h)), job);
        }
        let failed = self
            .conversation
            .latest()
            .filter(|t| matches!(t.status, Status::Finished(RunOutcome::Failed | RunOutcome::Limit)))
            .and_then(|t| t.message.clone());
        if let Some(message) = failed {
            return (key(&|h| ("failed", &message).hash(h)), plain(&message, FAULT));
        }
        let hint = if self.wake_on { text::ORB_IDLE } else { text::ORB_MUTED };
        (key(&|h| ("idle", hint).hash(h)), plain(hint, FAINT))
    }
}

/// `text` with its first letter capital.
fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// The words said out loud split in pieces of about a sentence (a short sentence joins the next;
/// none is longer than [`PIECE`] characters, if its words allow): the caption shows one at a time.
fn caption_pieces(words: &str) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut current = String::new();
    for word in words.split_whitespace() {
        if !current.is_empty() && current.chars().count() + 1 + word.chars().count() > PIECE {
            pieces.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
        if word.ends_with(['.', '!', '?', '…', ':']) && current.chars().count() >= 40 {
            pieces.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        pieces.push(current);
    }
    pieces
}

/// The longest piece of the spoken caption, in characters.
const PIECE: usize = 150;

/// The piece of `words` being said once `progress` (0 to 1) of them is said: its number, what of
/// it is said (up to the end of the word being said) and what is still to come.
fn spoken_caption(words: &str, progress: f32) -> (usize, String, String) {
    let pieces = caption_pieces(words);
    let total: usize = pieces.iter().map(|p| p.chars().count()).sum();
    let mut at = (progress.clamp(0.0, 1.0) * total as f32).round() as usize;
    for (i, piece) in pieces.iter().enumerate() {
        let length = piece.chars().count();
        if at < length || i + 1 == pieces.len() {
            let chars: Vec<char> = piece.chars().collect();
            let mut said = at.min(length);
            if said > 0 {
                while said < length && !chars[said].is_whitespace() {
                    said += 1;
                }
            }
            return (i, chars[..said].iter().collect(), chars[said..].iter().collect());
        }
        at -= length;
    }
    (0, String::new(), String::new())
}
/// The end of a long text, for one or two lines.
fn last_words(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let tail: String = text.chars().skip(count - max).collect();
    format!("…{}", tail.split_once(' ').map_or(tail.as_str(), |(_, rest)| rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spoken_caption_lights_up_word_by_word() {
        let words = "Abri o YouTube pra você. Tá tocando a playlist de rock que você curte!";
        assert_eq!(caption_pieces(words).len(), 1, "two short sentences make one piece");
        let (piece, said, coming) = spoken_caption(words, 0.0);
        assert_eq!((piece, said.as_str()), (0, ""));
        assert_eq!(coming, words);
        // Partway: up to the end of the word being said ("YouTube" has begun at a tenth).
        let (_, said, coming) = spoken_caption(words, 0.08);
        assert_eq!(said, "Abri o");
        assert_eq!(format!("{said}{coming}"), words);
        let (_, said, coming) = spoken_caption(words, 0.1);
        assert_eq!(said, "Abri o YouTube");
        assert_eq!(format!("{said}{coming}"), words);
        let (_, said, coming) = spoken_caption(words, 1.0);
        assert_eq!((said.as_str(), coming.as_str()), (words, ""));
    }

    #[test]
    fn long_answers_are_said_one_piece_at_a_time() {
        let sentence = "Essa é uma frase comprida o bastante para virar um pedaço só dela mesma.";
        let words = format!("{sentence} {sentence} {sentence}");
        let pieces = caption_pieces(&words);
        assert_eq!(pieces.len(), 3);
        assert!(pieces.iter().all(|p| p.chars().count() <= PIECE));
        let (piece, said, _) = spoken_caption(&words, 0.5);
        assert_eq!(piece, 1, "halfway is in the middle piece");
        assert!(!said.is_empty() && pieces[1].starts_with(&said));
        // A run of words with no sentence end still breaks before the limit.
        let run = "palavra ".repeat(60);
        assert!(caption_pieces(&run).iter().all(|p| p.chars().count() <= PIECE));
    }

    #[test]
    fn steps_read_as_sentences() {
        assert_eq!(sentence_case("abrir youtube.com"), "Abrir youtube.com");
        assert_eq!(sentence_case("ébano"), "Ébano");
        assert_eq!(sentence_case(""), "");
    }
}

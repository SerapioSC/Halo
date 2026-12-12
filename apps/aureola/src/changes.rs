//! What Aureola changed in files, like a code review shows it: "+12 −3" on each step that wrote a
//! file, its lines in green and red under it, and at the end of an answer one card with every file
//! it touched ("Alterou 3 arquivos +120 −4").
//!
//! Everything comes from the tool calls' arguments (`edit_file`'s old and new text, `write_file`'s
//! content), so it works for a conversation replayed from its transcript too.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Id, Margin, Rect, Sense, Stroke, pos2, vec2,
};

use crate::conversation::{ToolState, ToolStep};
use crate::theme::{self, FAINT, GROW, LINE, MIST, PAPER, SURFACE, glyph};

/// Bigger texts are not compared line by line (it would cost too much): all old, then all new.
const MAX_COMPARED: usize = 1500;
/// Lines shown of one file's change; the rest is counted.
const MAX_SHOWN: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Same,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    pub text: String,
}

/// One file's change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    /// Written whole (`write_file`): a new file, or one replaced.
    pub whole: bool,
    pub added: usize,
    pub removed: usize,
    pub lines: Vec<Line>,
}

impl FileChange {
    fn new(path: &str, whole: bool, lines: Vec<Line>) -> Self {
        let added = lines.iter().filter(|l| l.kind == Kind::Added).count();
        let removed = lines.iter().filter(|l| l.kind == Kind::Removed).count();
        FileChange { path: path.to_string(), whole, added, removed, lines }
    }

    /// The file's name, and the folder it is in.
    pub fn name(&self) -> (&str, &str) {
        let cut = self.path.rfind(['\\', '/']).map_or(0, |i| i + 1);
        (&self.path[cut..], self.path[..cut].trim_end_matches(['\\', '/']))
    }

    /// The folder's last two parts ("…\projeto\src"): the part that tells files apart.
    pub fn short_folder(&self) -> String {
        let folder = self.name().1;
        let parts: Vec<&str> = folder.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
        if parts.len() <= 3 { folder.to_string() } else { format!("…\\{}", parts[parts.len() - 2..].join("\\")) }
    }
}

/// The change a step made, if it changed a file (and did it).
pub fn of(step: &ToolStep) -> Option<FileChange> {
    if step.state != ToolState::Ok {
        return None;
    }
    let path = step.args["path"].as_str()?;
    match step.tool.as_str() {
        "edit_file" => {
            let old = step.args["old_text"].as_str().unwrap_or_default();
            let new = step.args["new_text"].as_str().unwrap_or_default();
            Some(FileChange::new(path, false, diff(old, new)))
        }
        "write_file" => {
            let content = step.args["content"].as_str().unwrap_or_default();
            let lines = split(content).map(|text| Line { kind: Kind::Added, text: text.to_string() }).collect();
            Some(FileChange::new(path, true, lines))
        }
        _ => None,
    }
}

/// Every file a run changed, once each (in the order first touched), with its changes put together.
pub fn summary<'a>(steps: impl IntoIterator<Item = &'a ToolStep>) -> Vec<FileChange> {
    let mut files: Vec<FileChange> = Vec::new();
    for change in steps.into_iter().filter_map(of) {
        match files.iter_mut().find(|f| f.path.eq_ignore_ascii_case(&change.path)) {
            Some(file) if change.whole => *file = change,
            Some(file) => {
                file.added += change.added;
                file.removed += change.removed;
                file.lines.push(Line { kind: Kind::Same, text: "⋯".into() });
                file.lines.extend(change.lines);
            }
            None => files.push(change),
        }
    }
    files
}

fn split(text: &str) -> impl Iterator<Item = &str> {
    text.strip_suffix('\n').unwrap_or(text).split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l))
}

/// `old` to `new`, line by line (the longest common lines stay; the rest goes or comes).
pub fn diff(old: &str, new: &str) -> Vec<Line> {
    let a: Vec<&str> = if old.is_empty() { Vec::new() } else { split(old).collect() };
    let b: Vec<&str> = if new.is_empty() { Vec::new() } else { split(new).collect() };
    // Lines the same at the start and the end need no comparing.
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..].iter().rev().zip(b[head..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (mid_a, mid_b) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let line = |kind, text: &str| Line { kind, text: text.to_string() };
    let mut out: Vec<Line> = a[..head].iter().map(|t| line(Kind::Same, t)).collect();
    if mid_a.len() * mid_b.len() > MAX_COMPARED * MAX_COMPARED / 4 {
        out.extend(mid_a.iter().map(|t| line(Kind::Removed, t)));
        out.extend(mid_b.iter().map(|t| line(Kind::Added, t)));
    } else {
        // lcs[i][j]: common lines of mid_a[i..] and mid_b[j..].
        let (n, m) = (mid_a.len(), mid_b.len());
        let mut lcs = vec![0u32; (n + 1) * (m + 1)];
        let at = |i: usize, j: usize| i * (m + 1) + j;
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                lcs[at(i, j)] = if mid_a[i] == mid_b[j] {
                    lcs[at(i + 1, j + 1)] + 1
                } else {
                    lcs[at(i + 1, j)].max(lcs[at(i, j + 1)])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n || j < m {
            if i < n && j < m && mid_a[i] == mid_b[j] {
                out.push(line(Kind::Same, mid_a[i]));
                i += 1;
                j += 1;
            } else if j < m && (i == n || lcs[at(i, j + 1)] >= lcs[at(i + 1, j)]) {
                out.push(line(Kind::Added, mid_b[j]));
                j += 1;
            } else {
                out.push(line(Kind::Removed, mid_a[i]));
                i += 1;
            }
        }
    }
    out.extend(a[a.len() - tail..].iter().map(|t| line(Kind::Same, t)));
    // Removed lines before added ones in each block, as reviews show them.
    let mut k = 0;
    while k < out.len() {
        let end = out[k..].iter().position(|l| l.kind == Kind::Same).map_or(out.len(), |p| k + p);
        out[k..end].sort_by_key(|l| l.kind != Kind::Removed);
        k = end.max(k + 1);
    }
    out
}

// ---- on screen ----

/// "+12 −3", right-aligned at `right`; returns where it starts.
pub fn paint_counts(painter: &egui::Painter, right: f32, y: f32, added: usize, removed: usize) -> f32 {
    let font = FontId::monospace(11.5);
    let mut x = right;
    if removed > 0 {
        x = painter.text(pos2(x, y), Align2::RIGHT_CENTER, format!("−{removed}"), font.clone(), theme::FAULT).left()
            - 6.0;
    }
    if added > 0 || removed == 0 {
        x = painter.text(pos2(x, y), Align2::RIGHT_CENTER, format!("+{added}"), font, GROW).left();
    }
    x
}

/// One file's lines, in green and red, in a dark box (it scrolls when long).
pub fn diff_view(ui: &mut egui::Ui, id: Id, change: &FileChange) {
    egui::Frame::new()
        .fill(Color32::from_rgb(11, 13, 17))
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(0, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical().id_salt(id).max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let font = FontId::monospace(12.0);
                for line in change.lines.iter().take(MAX_SHOWN) {
                    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 17.0), Sense::hover());
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    let painter = ui.painter();
                    let (fill, sign, ink) = match line.kind {
                        Kind::Added => (GROW.gamma_multiply(0.12), "+", Color32::from_rgb(190, 245, 205)),
                        Kind::Removed => (theme::FAULT.gamma_multiply(0.12), "−", Color32::from_rgb(255, 200, 205)),
                        Kind::Same => (Color32::TRANSPARENT, " ", MIST),
                    };
                    painter.rect_filled(rect, 0.0, fill);
                    let sign_ink = match line.kind {
                        Kind::Added => GROW,
                        Kind::Removed => theme::FAULT,
                        Kind::Same => FAINT,
                    };
                    painter.text(
                        pos2(rect.left() + 10.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        sign,
                        font.clone(),
                        sign_ink,
                    );
                    let text = line.text.replace('\t', "    ");
                    let room = Rect::from_min_max(
                        pos2(rect.left() + 24.0, rect.top()),
                        pos2(rect.right() - 8.0, rect.bottom()),
                    );
                    theme::paint_clipped(painter, room, &text, font.clone(), ink);
                }
                let more = change.lines.len().saturating_sub(MAX_SHOWN);
                if more > 0 {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        ui.label(egui::RichText::new(crate::text::more_lines(more)).size(12.0).color(FAINT));
                    });
                }
            });
        });
}

/// The card at the end of an answer: every file changed, each opening to its lines.
pub fn summary_card(ui: &mut egui::Ui, run_id: &str, files: &[FileChange]) {
    let id = Id::unique(("aureola-changes", run_id));
    let mut open = ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false));
    let added: usize = files.iter().map(|f| f.added).sum();
    let removed: usize = files.iter().map(|f| f.removed).sum();
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(12, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
            let hovered = response.hovered();
            let painter = ui.painter();
            let y = rect.center().y;
            theme::paint_glyph(painter, pos2(rect.left() + 8.0, y), glyph::CODE, 13.0, theme::GOLD);
            painter.text(
                pos2(rect.left() + 26.0, y),
                Align2::LEFT_CENTER,
                crate::text::files_changed(files.len()),
                theme::semibold(13.5),
                PAPER,
            );
            let chevron = if open { glyph::CHEVRON_DOWN } else { glyph::CHEVRON_RIGHT };
            theme::paint_glyph(painter, pos2(rect.right() - 6.0, y), chevron, 9.0, if hovered { PAPER } else { MIST });
            let label = if open { crate::text::HIDE_CHANGES } else { crate::text::SHOW_CHANGES };
            let label_at = painter.text(
                pos2(rect.right() - 20.0, y),
                Align2::RIGHT_CENTER,
                label,
                FontId::proportional(12.5),
                if hovered { PAPER } else { MIST },
            );
            paint_counts(painter, label_at.left() - 14.0, y, added, removed);
            if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                open = !open;
                ui.data_mut(|d| d.insert_temp(id, open));
            }
            if open {
                for (i, file) in files.iter().enumerate() {
                    let file_id = id.with(i);
                    file_row(ui, file_id, file);
                }
                ui.add_space(4.0);
            }
        });
}

/// One file in the card: its name and folder, its counts; a click shows its lines.
fn file_row(ui: &mut egui::Ui, id: Id, file: &FileChange) {
    let mut open = ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false));
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
    let hovered = response.hovered();
    let painter = ui.painter();
    if hovered {
        painter.rect_filled(rect.expand2(vec2(6.0, 0.0)), CornerRadius::same(6), theme::SURFACE_HI);
    }
    let y = rect.center().y;
    let chevron = if open { glyph::CHEVRON_DOWN } else { glyph::CHEVRON_RIGHT };
    theme::paint_glyph(painter, pos2(rect.left() + 8.0, y), chevron, 8.0, MIST);
    let right = paint_counts(painter, rect.right() - 4.0, y, file.added, file.removed) - 12.0;
    let (name, _) = file.name();
    let folder = file.short_folder();
    let name_at = painter.text(pos2(rect.left() + 24.0, y), Align2::LEFT_CENTER, name, FontId::monospace(12.5), PAPER);
    if !folder.is_empty() && name_at.right() + 10.0 < right {
        let room = Rect::from_min_max(pos2(name_at.right() + 10.0, rect.top()), pos2(right, rect.bottom()));
        theme::paint_clipped(painter, room, &folder, FontId::proportional(12.0), FAINT);
    }
    if response.on_hover_text(file.path.as_str()).on_hover_cursor(CursorIcon::PointingHand).clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    if open {
        diff_view(ui, id.with("lines"), file);
        ui.add_space(4.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn kinds(lines: &[Line]) -> String {
        lines
            .iter()
            .map(|l| match l.kind {
                Kind::Same => ' ',
                Kind::Added => '+',
                Kind::Removed => '-',
            })
            .collect()
    }

    #[test]
    fn a_changed_line_shows_as_one_out_and_one_in_with_the_rest_kept() {
        let old = "a\nb\nc\nd\n";
        let new = "a\nB\nc\nd\ne\n";
        let lines = diff(old, new);
        assert_eq!(kinds(&lines), " -+  +");
        assert_eq!(lines[1].text, "b");
        assert_eq!(lines[2].text, "B");
        assert_eq!(diff("", "x\ny").len(), 2);
        assert_eq!(kinds(&diff("x\r\ny", "x\ny")), "  ", "CRLF and LF are the same line");
    }

    #[test]
    fn steps_that_changed_files_add_up_per_file() {
        let step = |tool: &str, args: serde_json::Value, state| ToolStep {
            call_id: "c".into(),
            tool: tool.into(),
            summary: String::new(),
            args,
            state,
            started_ms: None,
            finished_ms: None,
            note: None,
            approval_id: None,
        };
        let steps = [
            step("write_file", json!({"path": r"C:\p\src\mic.rs", "content": "1\n2\n3\n"}), ToolState::Ok),
            step(
                "edit_file",
                json!({"path": r"C:\p\src\app.rs", "old_text": "a\nb", "new_text": "a\nc\nd"}),
                ToolState::Ok,
            ),
            step("edit_file", json!({"path": r"C:\p\src\APP.rs", "old_text": "x", "new_text": ""}), ToolState::Ok),
            step("edit_file", json!({"path": r"C:\p\src\no.rs", "old_text": "x", "new_text": "y"}), ToolState::Error),
            step("read_file", json!({"path": r"C:\p\src\app.rs"}), ToolState::Ok),
        ];
        let files = summary(&steps);
        assert_eq!(files.len(), 2);
        assert_eq!((files[0].added, files[0].removed, files[0].whole), (3, 0, true));
        assert_eq!(files[0].name(), ("mic.rs", r"C:\p\src"));
        assert_eq!(files[0].short_folder(), r"C:\p\src");
        let deep = FileChange::new(r"C:\Users\me\code\aureola\src\app.rs", false, Vec::new());
        assert_eq!(deep.short_folder(), r"…\aureola\src");
        assert_eq!((files[1].added, files[1].removed), (2, 2));
    }
}

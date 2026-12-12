//! The AI keys Aureola has (Gemini, Claude, OpenAI, DeepSeek) and how much each has left: a bar per
//! key at the bottom of the side, and the "Chaves e limites" window where keys are added, ordered,
//! given a monthly budget or removed. Aureola uses them in that order and moves on by itself when one
//! runs out (see the brain's model list).
//!
//! What "left" means depends on what each provider tells: Gemini's free requests today (Aureola counts
//! them), DeepSeek's balance (its API says it), and for Claude and OpenAI the share of the monthly
//! budget you set (Aureola adds up what it spent). A key whose credit ran out shows 0 % and why.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime};

use aureola_core::keys::{self, GEMINI_FREE_PER_DAY, KeyEntry, Keys, Provider};
use aureola_core::secrets;
use aureola_gemini::providers::{self, meter};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Id, Rect, RichText, Sense, Vec2, pos2, vec2,
};

use crate::theme::{self, BG, FAINT, FAULT, GOLD, LINE, MIST, PAPER, SURFACE, SURFACE_HI};

const REFRESH: Duration = Duration::from_secs(3);
const BALANCE_EVERY: Duration = Duration::from_secs(60);
const BAR_ROW: f32 = 32.0;

/// One bar: a name, what is left (0–1; `None` when unknown), and a line about it.
pub struct Bar {
    pub name: String,
    pub left: Option<f32>,
    pub detail: String,
    pub out: Option<String>,
}

pub struct KeysPanel {
    data_dir: PathBuf,
    gemini_models: Vec<String>,
    pub open: bool,
    draft: String,
    adding: Option<Receiver<Result<String, String>>>,
    message: Option<(String, bool)>,
    keys: Keys,
    has_gemini: bool,
    loaded: Option<Instant>,
    balances_at: Option<Instant>,
    budgets: HashMap<u32, String>,
    models: HashMap<u32, String>,
    confirm_remove: Option<u32>,
}

impl KeysPanel {
    pub fn new(data_dir: PathBuf, gemini_models: Vec<String>) -> Self {
        Self {
            data_dir,
            gemini_models,
            open: false,
            draft: String::new(),
            adding: None,
            message: None,
            keys: Keys::default(),
            has_gemini: false,
            loaded: None,
            balances_at: None,
            budgets: HashMap::new(),
            models: HashMap::new(),
            confirm_remove: None,
        }
    }

    /// Reads the keys again now and then (the brain writes what it spends).
    fn refresh(&mut self, ctx: &egui::Context) {
        if self.loaded.is_some_and(|at| at.elapsed() < REFRESH) {
            return;
        }
        self.loaded = Some(Instant::now());
        self.keys = keys::load(&self.data_dir);
        self.has_gemini = secrets::gemini_key().ok().flatten().is_some();
        ctx.request_repaint_after(REFRESH);
        let deepseek: Vec<KeyEntry> =
            self.keys.keys.iter().filter(|k| k.provider == Provider::Deepseek).cloned().collect();
        if !deepseek.is_empty() && self.balances_at.is_none_or(|at| at.elapsed() >= BALANCE_EVERY) {
            self.balances_at = Some(Instant::now());
            let data_dir = self.data_dir.clone();
            std::thread::spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
                runtime.block_on(async {
                    let http = reqwest::Client::new();
                    for key in deepseek {
                        let Ok(Some(secret)) = keys::secret(&data_dir, key.id) else { continue };
                        if let Some((amount, currency)) = providers::deepseek_balance(&http, &secret).await {
                            meter::balance(&key.model_id(), amount, &currency);
                            keys::saw_balance(&data_dir, key.id, amount);
                        }
                    }
                });
            });
        }
    }

    /// Each frame: reads the keys again now and then, and takes the result of a key being added.
    pub fn tick(&mut self, ctx: &egui::Context) {
        self.poll();
        self.refresh(ctx);
    }

    /// Whether Aureola has any key other than Gemini's (then it works without a Gemini key).
    pub fn has_other_keys(&self) -> bool {
        !self.keys.keys.is_empty()
    }

    pub fn bars(&mut self, ctx: &egui::Context) -> Vec<Bar> {
        self.refresh(ctx);
        let now = SystemTime::now();
        let mut bars = Vec::new();
        if self.has_gemini {
            let total: u32 =
                self.gemini_models.iter().map(|m| keys::gemini_free_per_day(m)).sum::<u32>().max(GEMINI_FREE_PER_DAY);
            let used: u32 = self.gemini_models.iter().map(|m| keys::gemini_today(&self.keys, m, now)).sum();
            let out = self.gemini_models.iter().map(|m| meter::get(m).out).collect::<Option<Vec<_>>>();
            bars.push(Bar {
                name: "Gemini".into(),
                left: Some(if out.is_some() { 0.0 } else { 1.0 - used.min(total) as f32 / total as f32 }),
                detail: format!("{used} de {total} pedidos grátis hoje"),
                out: out.and_then(|o| o.into_iter().next()).map(|(why, _)| why),
            });
        }
        for key in &self.keys.keys {
            let gauge = meter::get(&key.model_id());
            let spent = key.spent_now(now);
            let (mut left, mut detail) = match (key.provider, key.peak_balance, &gauge.balance) {
                (Provider::Deepseek, peak, Some((balance, currency))) => {
                    let peak = peak.unwrap_or(*balance).max(*balance);
                    (
                        (peak > 0.0).then(|| (*balance / peak) as f32),
                        format!("{} {balance:.2} de saldo", if currency == "USD" { "US$" } else { currency }),
                    )
                }
                _ => match key.budget_usd {
                    Some(budget) if spent.usd > 0.0 || key.provider != Provider::Openai => (
                        Some((1.0 - spent.usd / budget).clamp(0.0, 1.0) as f32),
                        format!("US$ {:.2} de US$ {budget:.0} este mês", spent.usd),
                    ),
                    _ => (None, format!("{} tokens este mês", tokens(spent.input_tokens + spent.output_tokens))),
                },
            };
            if let Some((remaining, limit)) = gauge.tokens.filter(|(_, limit)| *limit > 0) {
                detail.push_str(&format!(", {}% do limite por minuto", remaining * 100 / limit));
            }
            if gauge.out.is_some() {
                left = Some(0.0);
            }
            bars.push(Bar {
                name: format!("{} ({})", key.provider.name(), key.model),
                left,
                detail,
                out: gauge.out.map(|(why, _)| why),
            });
        }
        bars
    }

    /// How tall the bars at the bottom of the side are.
    pub fn footer_height(&mut self, ctx: &egui::Context) -> f32 {
        let count = self.bars(ctx).len() as f32;
        28.0 + count * BAR_ROW + 40.0
    }

    /// The bars, in `rect` (the bottom of the side). A click on the button opens the window.
    pub fn footer(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let bars = self.bars(ui.ctx());
        let painter = ui.painter_at(rect);
        painter.hline(rect.x_range().shrink(14.0), rect.top() + 0.5, egui::Stroke::new(1.0, LINE));
        let left = rect.left() + 20.0;
        let right = rect.right() - 20.0;
        let mut y = rect.top() + 10.0;
        painter.text(pos2(left, y + 7.0), Align2::LEFT_CENTER, "Quanto sobra", theme::semibold(11.5), FAINT);
        y += 18.0;
        for bar in &bars {
            let row = Rect::from_min_max(pos2(left, y), pos2(right, y + BAR_ROW));
            let percent = bar.left.map_or_else(|| "—".to_string(), |l| format!("{:.0}%", l * 100.0));
            let color = match bar.left {
                _ if bar.out.is_some() => FAULT,
                Some(l) if l < 0.15 => FAULT,
                _ => GOLD,
            };
            painter.text(
                pos2(left, y + 8.0),
                Align2::LEFT_CENTER,
                short(&bar.name, 26),
                FontId::proportional(12.0),
                PAPER,
            );
            painter.text(pos2(right, y + 8.0), Align2::RIGHT_CENTER, percent, FontId::proportional(12.0), color);
            let track = Rect::from_min_max(pos2(left, y + 18.0), pos2(right, y + 22.0));
            painter.rect_filled(track, CornerRadius::same(2), SURFACE_HI);
            if let Some(l) = bar.left {
                let fill = Rect::from_min_max(
                    track.min,
                    pos2(track.left() + track.width() * l.clamp(0.0, 1.0), track.bottom()),
                );
                painter.rect_filled(fill, CornerRadius::same(2), color);
            }
            let tip = match &bar.out {
                Some(why) => format!("{}: {why}. {}", bar.name, bar.detail),
                None => format!("{}: {}", bar.name, bar.detail),
            };
            ui.interact(row, Id::unique(("key-bar", &bar.name)), Sense::hover()).on_hover_text(tip);
            y += BAR_ROW;
        }
        let button = Rect::from_min_max(pos2(left - 6.0, y + 4.0), pos2(right + 6.0, y + 32.0));
        let response = ui.interact(button, Id::unique("keys-open"), Sense::click());
        let hovered = response.hovered();
        painter.rect_filled(button, CornerRadius::same(8), if hovered { SURFACE_HI } else { Color32::TRANSPARENT });
        let label = if bars.is_empty() { "Pôr uma chave de IA" } else { "Chaves e limites" };
        painter.text(
            button.left_center() + vec2(6.0, 0.0),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.0),
            MIST,
        );
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            self.open = true;
        }
    }

    /// Starts adding a pasted key: its provider is found out in the background.
    pub fn add(&mut self, ctx: &egui::Context, key: String) {
        let key = key.trim().to_string();
        if key.is_empty() || self.adding.is_some() {
            return;
        }
        let (send, receive) = channel();
        self.adding = Some(receive);
        self.message = Some(("Descobrindo de quem é a chave…".into(), false));
        let data_dir = self.data_dir.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = if secrets::is_gemini_key(&key) {
                secrets::set_gemini_key(&key).map(|()| "Chave do Gemini salva.".to_string()).map_err(|e| e.to_string())
            } else {
                match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(runtime) => runtime.block_on(async {
                        let http = reqwest::Client::new();
                        let (provider, model) = providers::detect(&http, &key).await?;
                        let entry = keys::add(&data_dir, provider, &model, &key)
                            .map_err(|e| format!("Não consegui guardar a chave: {e}"))?;
                        if provider == Provider::Deepseek
                            && let Some((amount, currency)) = providers::deepseek_balance(&http, &key).await
                        {
                            meter::balance(&entry.model_id(), amount, &currency);
                            keys::saw_balance(&data_dir, entry.id, amount);
                        }
                        Ok(format!("Chave da {} salva ({}). A Auréola já pode usar.", provider.name(), entry.model))
                    }),
                    Err(e) => Err(e.to_string()),
                }
            };
            let _ = send.send(result);
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        let Some(receive) = &self.adding else { return };
        if let Ok(result) = receive.try_recv() {
            self.adding = None;
            self.loaded = None;
            match result {
                Ok(message) => {
                    self.draft.clear();
                    self.message = Some((message, false));
                }
                Err(message) => self.message = Some((message, true)),
            }
        }
    }

    /// The window, while open.
    pub fn window(&mut self, ctx: &egui::Context) {
        self.poll();
        if !self.open {
            return;
        }
        let bars = self.bars(ctx);
        let frame = egui::Frame::new()
            .fill(SURFACE)
            .stroke(egui::Stroke::new(1.0, LINE))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(egui::Margin::same(22));
        let response = egui::Modal::new(Id::unique("keys-panel")).frame(frame).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Chaves e limites").font(theme::semibold(18.0)).color(PAPER));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new("Fechar").size(13.0).color(MIST)).frame(false)).clicked()
                    {
                        self.open = false;
                    }
                });
            });
            ui.add_space(6.0);
            body(
                ui,
                "Cole uma chave de API do Gemini, Claude (Anthropic), OpenAI ou DeepSeek: a Auréola descobre de \
                 quem é. Ele usa as chaves nesta ordem e passa para a próxima sozinho quando uma acaba.",
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let field = ui.add_enabled(
                    self.adding.is_none(),
                    egui::TextEdit::singleline(&mut self.draft)
                        .password(true)
                        .hint_text("Cole a chave aqui")
                        .margin(egui::Margin::symmetric(10, 7))
                        .desired_width(ui.available_width() - 96.0),
                );
                let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if self.adding.is_some() {
                    ui.spinner();
                } else if button(ui, "Adicionar", true).clicked() || entered {
                    let key = std::mem::take(&mut self.draft);
                    self.add(ui.ctx(), key);
                }
            });
            if let Some((message, error)) = &self.message {
                ui.add_space(6.0);
                ui.label(RichText::new(message.as_str()).size(13.0).color(if *error { FAULT } else { MIST }));
            }
            ui.add_space(14.0);

            let mut bars = bars.into_iter();
            if self.has_gemini
                && let Some(bar) = bars.next()
            {
                gauge_row(ui, &bar);
                ui.label(RichText::new("A chave do Gemini se troca colando outra acima.").size(12.0).color(FAINT));
                ui.add_space(10.0);
            }
            let entries = self.keys.keys.clone();
            for (index, (key, bar)) in entries.iter().zip(bars).enumerate() {
                ui.separator();
                ui.add_space(6.0);
                gauge_row(ui, &bar);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&key.masked).size(12.0).color(FAINT));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let confirming = self.confirm_remove == Some(key.id);
                        let remove = if confirming { "Remover mesmo?" } else { "Remover" };
                        if ui
                            .add(egui::Button::new(RichText::new(remove).size(12.5).color(FAULT)).frame(false))
                            .clicked()
                        {
                            if confirming {
                                let _ = keys::remove(&self.data_dir, key.id);
                                self.confirm_remove = None;
                                self.loaded = None;
                            } else {
                                self.confirm_remove = Some(key.id);
                            }
                        }
                        if index > 0
                            && ui
                                .add(egui::Button::new(RichText::new("Subir").size(12.5).color(MIST)).frame(false))
                                .clicked()
                        {
                            let _ = keys::move_up(&self.data_dir, key.id);
                            self.loaded = None;
                        }
                    });
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Modelo").size(12.5).color(MIST));
                    let model = self.models.entry(key.id).or_insert_with(|| key.model.clone());
                    let field = ui.add(
                        egui::TextEdit::singleline(model).desired_width(170.0).margin(egui::Margin::symmetric(6, 3)),
                    );
                    if field.lost_focus() && !model.trim().is_empty() && model.trim() != key.model {
                        let _ = keys::set_model(&self.data_dir, key.id, model);
                        self.loaded = None;
                    }
                    if key.provider != Provider::Deepseek {
                        ui.label(RichText::new("Limite por mês US$").size(12.5).color(MIST));
                        let budget = self
                            .budgets
                            .entry(key.id)
                            .or_insert_with(|| key.budget_usd.map_or_else(String::new, |b| format!("{b:.0}")));
                        let field = ui.add(
                            egui::TextEdit::singleline(budget)
                                .hint_text("sem")
                                .desired_width(48.0)
                                .margin(egui::Margin::symmetric(6, 3)),
                        );
                        if field.lost_focus() {
                            let value = budget.trim().replace(',', ".").parse::<f64>().ok();
                            let _ = keys::set_budget(&self.data_dir, key.id, value);
                            self.loaded = None;
                        }
                    }
                });
                ui.add_space(6.0);
            }
            if self.keys.keys.is_empty() && !self.has_gemini {
                body(ui, "Nenhuma chave ainda.");
            }
            ui.add_space(8.0);
            ui.label(
                RichText::new(
                    "As chaves ficam no Gerenciador de Credenciais do Windows. Claude, OpenAI e DeepSeek cobram \
                     por uso: o limite por mês aqui é só da Auréola, o da conta fica no site de cada uma.",
                )
                .size(12.0)
                .color(FAINT),
            );
        });
        if response.should_close() {
            self.open = false;
        }
    }
}

fn gauge_row(ui: &mut egui::Ui, bar: &Bar) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(&bar.name).size(14.0).color(PAPER));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let percent = bar.left.map_or_else(|| "—".to_string(), |l| format!("{:.0}%", l * 100.0));
            ui.label(RichText::new(percent).size(14.0).color(if bar.out.is_some() { FAULT } else { GOLD }));
        });
    });
    let (track, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
    ui.painter().rect_filled(track, CornerRadius::same(3), SURFACE_HI);
    if let Some(l) = bar.left {
        let fill =
            Rect::from_min_max(track.min, pos2(track.left() + track.width() * l.clamp(0.0, 1.0), track.bottom()));
        ui.painter().rect_filled(fill, CornerRadius::same(3), if bar.out.is_some() || l < 0.15 { FAULT } else { GOLD });
    }
    let line = match &bar.out {
        Some(why) => format!("Parada agora: {why}. {}", bar.detail),
        None => bar.detail.clone(),
    };
    ui.label(RichText::new(line).size(12.5).color(MIST));
}

fn button(ui: &mut egui::Ui, label: &str, primary: bool) -> egui::Response {
    let (fill, ink) = if primary { (GOLD, BG) } else { (SURFACE_HI, PAPER) };
    ui.add(
        egui::Button::new(RichText::new(label).size(13.5).color(ink))
            .fill(fill)
            .corner_radius(CornerRadius::same(8))
            .min_size(Vec2::new(84.0, 32.0)),
    )
}

fn body(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(13.5).color(MIST));
}

fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        format!("{}…", text.chars().take(max - 1).collect::<String>())
    }
}

/// `1234567` → `1,2 mi`.
fn tokens(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.0} mil", n as f64 / 1e3),
        _ => format!("{:.1} mi", n as f64 / 1e6).replace('.', ","),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_counts_read_well() {
        assert_eq!(tokens(950), "950");
        assert_eq!(tokens(12_400), "12 mil");
        assert_eq!(tokens(1_260_000), "1,3 mi");
    }
}

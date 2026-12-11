//! The window's side of the phone app: the "Celular" panel (how to reach Aureola from the phone, a QR
//! code to open it, the phones let in) and the question "Liberar?" when a phone asks.

use eframe::egui::{self, Color32, CornerRadius, Id, Rect, RichText, Sense, Vec2, vec2};

use super::{Net, Phone};
use crate::theme::{self, BG, FAULT, GOLD, LINE, MIST, PAPER, SURFACE};

const TAILSCALE_DOWNLOAD: &str = "https://tailscale.com/download/windows";
const TAILSCALE_HTTPS: &str = "https://login.tailscale.com/admin/dns";

fn frame() -> egui::Frame {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(egui::Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(egui::Margin::same(22))
}

fn button(ui: &mut egui::Ui, label: &str, primary: bool) -> egui::Response {
    let (fill, ink) = if primary { (GOLD, BG) } else { (theme::SURFACE_HI, PAPER) };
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

/// A phone asks to be let in: the answer is given here. Returns whether one is waiting.
pub fn requests(ctx: &egui::Context, phone: &Phone) -> bool {
    let Some(request) = phone.requests().into_iter().next() else { return false };
    egui::Modal::new(Id::unique("phone-request")).frame(frame()).show(ctx, |ui| {
        ui.set_width(340.0);
        ui.label(RichText::new("Liberar este celular?").font(theme::semibold(17.0)).color(PAPER));
        ui.add_space(6.0);
        body(
            ui,
            &format!(
                "“{}” quer usar a Auréola pelo app do celular. Liberado, ele conversa com a Auréola e faz o que você \
                 pediria aqui. Libere só se for o seu.",
                request.name
            ),
        );
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if button(ui, "Liberar", true).clicked() {
                phone.decide(&request.id, true);
            }
            if button(ui, "Recusar", false).clicked() {
                phone.decide(&request.id, false);
            }
        });
    });
    true
}

/// The "Celular" panel. `open` goes false when it is closed.
pub fn show(ctx: &egui::Context, phone: &Phone, open: &mut bool) {
    let response = egui::Modal::new(Id::unique("phone-panel")).frame(frame()).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Auréola no celular").font(theme::semibold(18.0)).color(PAPER));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(egui::Button::new(RichText::new("Fechar").size(13.0).color(MIST)).frame(false)).clicked() {
                    *open = false;
                }
            });
        });
        ui.add_space(8.0);
        if let Some(error) = phone.failed() {
            ui.label(RichText::new(error).size(13.5).color(FAULT));
            ui.add_space(8.0);
        }
        match phone.net() {
            Net::Checking => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    body(ui, "Olhando o Tailscale…");
                });
            }
            Net::Missing => {
                body(
                    ui,
                    "Para o celular alcançar este PC de qualquer lugar, a Auréola usa o Tailscale: uma rede \
                     privada só dos seus aparelhos, grátis. Só o que estiver na sua conta chega aqui.",
                );
                ui.add_space(10.0);
                step(ui, "1", "Instale o Tailscale neste PC e entre com uma conta (Google serve).");
                step(ui, "2", "No celular, instale o app Tailscale e entre com a mesma conta.");
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if button(ui, "Baixar o Tailscale", true).clicked() {
                        crate::app::open_url(TAILSCALE_DOWNLOAD);
                    }
                    if button(ui, "Já instalei", false).clicked() {
                        phone.recheck();
                    }
                });
            }
            Net::SignedOut => {
                body(ui, "O Tailscale está instalado, mas desligado ou sem conta. Abra ele aqui no PC e entre.");
                ui.add_space(12.0);
                if button(ui, "Já entrei", true).clicked() {
                    phone.recheck();
                }
            }
            Net::NeedsHttps(link) => {
                body(
                    ui,
                    "Falta uma coisa, uma vez só: ligar os endereços com cadeado (HTTPS) na sua rede \
                     Tailscale. Abra a página, toque em ligar, e volte aqui.",
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if button(ui, "Ligar o HTTPS", true).clicked() {
                        crate::app::open_url(link.as_deref().unwrap_or(TAILSCALE_HTTPS));
                    }
                    if button(ui, "Já liguei", false).clicked() {
                        phone.recheck();
                    }
                });
            }
            Net::Ready(url) => {
                body(ui, "No celular, com o Tailscale ligado, aponte a câmera para o código (ou abra o endereço).");
                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    qr(ui, &url);
                    ui.add_space(8.0);
                    let link =
                        ui.add(egui::Label::new(RichText::new(&url).size(13.0).color(GOLD)).sense(Sense::click()));
                    if link.on_hover_text("Copiar o endereço").clicked() {
                        ui.ctx().copy_text(url.clone());
                    }
                });
                ui.add_space(12.0);
                body(
                    ui,
                    "Depois toque em “Pedir acesso” no celular e libere aqui. Para ter o ícone: no menu do \
                     navegador, “Adicionar à tela inicial” (ou “Instalar app”).",
                );
            }
            Net::Failed(error) => {
                body(ui, &format!("O Tailscale não respondeu como esperado: {error}"));
                ui.add_space(12.0);
                if button(ui, "Tentar de novo", true).clicked() {
                    phone.recheck();
                }
            }
        }

        let devices = phone.devices();
        if !devices.is_empty() {
            ui.add_space(16.0);
            ui.separator();
            ui.add_space(6.0);
            ui.label(RichText::new("Celulares liberados").font(theme::semibold(13.5)).color(PAPER));
            for device in devices {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&device.name).size(13.5).color(MIST));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new(RichText::new("Remover").size(12.5).color(FAULT)).frame(false))
                            .clicked()
                        {
                            phone.remove(&device.token);
                        }
                    });
                });
            }
        }
    });
    if response.should_close() {
        *open = false;
    }
}

fn step(ui: &mut egui::Ui, number: &str, text: &str) {
    ui.horizontal_top(|ui| {
        ui.label(RichText::new(number).font(theme::semibold(13.5)).color(GOLD));
        ui.add(egui::Label::new(RichText::new(text).size(13.5).color(MIST)).wrap());
    });
}

/// The address as a QR code, black on white (what phone cameras read best).
fn qr(ui: &mut egui::Ui, text: &str) {
    let Ok(code) = qrcode::QrCode::new(text.as_bytes()) else { return };
    let width = code.width();
    let colors = code.to_colors();
    // The white border the readers need.
    let quiet = 3;
    let cells = (width + 2 * quiet) as f32;
    let size = 196.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(10), Color32::WHITE);
    let cell = size / cells;
    for (i, color) in colors.iter().enumerate() {
        if *color == qrcode::Color::Dark {
            let (x, y) = ((i % width + quiet) as f32, (i / width + quiet) as f32);
            let module = Rect::from_min_size(rect.min + vec2(x * cell, y * cell), Vec2::splat(cell + 0.4));
            painter.rect_filled(module, CornerRadius::ZERO, Color32::BLACK);
        }
    }
}

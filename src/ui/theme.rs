//! Fonts and the dark/light visual theme for the tray front-end.

use eframe::egui::{self, Color32, Context, FontData, FontDefinitions, FontFamily, FontId, TextStyle};
use std::sync::Arc;

const CJK_KEY: &str = "guardian_cjk";

const FONT_CANDIDATES: &[&str] = &[
    r"C:\Windows\Fonts\msyh.ttc",
    r"C:\Windows\Fonts\msyh.ttf",
    r"C:\Windows\Fonts\msyhl.ttc",
    r"C:\Windows\Fonts\Deng.ttf",
    r"C:\Windows\Fonts\simhei.ttf",
    r"C:\Windows\Fonts\simsun.ttc",
];

pub fn install_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    for path in FONT_CANDIDATES {
        let p = std::path::Path::new(path);
        if !p.is_file() { continue; }
        if let Ok(bytes) = std::fs::read(p) {
            let data = FontData::from_owned(bytes);
            fonts.font_data.insert(CJK_KEY.to_owned(), Arc::new(data));
            for family in [FontFamily::Proportional, FontFamily::Monospace] {
                fonts.families.entry(family).or_default().insert(0, CJK_KEY.to_owned());
            }
            break;
        }
    }
    ctx.set_fonts(fonts);
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Heading, FontId::new(24.0, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(15.2, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(14.8, FontFamily::Proportional)),
            (TextStyle::Small, FontId::new(12.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(12.8, FontFamily::Monospace)),
        ].into();
        style.spacing.item_spacing = egui::vec2(10.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.interact_size.y = 30.0;
    });
}

pub const BG: Color32 = Color32::from_rgb(9, 13, 26);
pub const PANEL: Color32 = Color32::from_rgb(15, 21, 39);
pub const CARD: Color32 = Color32::from_rgb(21, 30, 52);
pub const CARD_HI: Color32 = Color32::from_rgb(28, 39, 68);
pub const BORDER: Color32 = Color32::from_rgb(42, 56, 88);
pub const TEXT: Color32 = Color32::from_rgb(226, 232, 240);
pub const MUTED: Color32 = Color32::from_rgb(139, 152, 179);
pub const ACCENT: Color32 = Color32::from_rgb(129, 140, 248);
pub const CYAN: Color32 = Color32::from_rgb(103, 232, 249);
pub const GREEN: Color32 = Color32::from_rgb(74, 222, 128);
pub const RED: Color32 = Color32::from_rgb(251, 113, 133);
pub const AMBER: Color32 = Color32::from_rgb(251, 191, 36);

pub fn dark_card() -> egui::Frame {
    egui::Frame::new()
        .fill(CARD)
        .stroke(egui::Stroke::new(1.0, BORDER))
        .corner_radius(egui::CornerRadius::same(12))
        .inner_margin(egui::Margin::same(14))
}

pub fn apply(ctx: &Context, dark: bool) {
    let mut v = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    if dark {
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.faint_bg_color = CARD;
        v.extreme_bg_color = Color32::from_rgb(6, 10, 20);
        v.code_bg_color = Color32::from_rgb(12, 18, 34);
        v.selection.bg_fill = Color32::from_rgb(79, 70, 229);
        v.selection.stroke = egui::Stroke::new(1.0, Color32::from_rgb(165, 180, 252));
        v.hyperlink_color = CYAN;
        v.widgets.noninteractive.bg_fill = CARD;
        v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, BORDER);
        v.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, TEXT);
        v.widgets.inactive.bg_fill = Color32::from_rgb(30, 41, 68);
        v.widgets.inactive.weak_bg_fill = Color32::from_rgb(26, 36, 60);
        v.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, TEXT);
        v.widgets.hovered.bg_fill = Color32::from_rgb(48, 62, 100);
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(38, 51, 84);
        v.widgets.hovered.fg_stroke = egui::Stroke::new(1.0, Color32::WHITE);
        v.widgets.active.bg_fill = Color32::from_rgb(79, 70, 229);
        v.widgets.active.weak_bg_fill = Color32::from_rgb(67, 56, 202);
        v.widgets.active.fg_stroke = egui::Stroke::new(1.0, Color32::WHITE);
        v.window_stroke = egui::Stroke::new(1.0, BORDER);
    } else {
        v.panel_fill = Color32::from_rgb(244, 247, 252);
        v.window_fill = Color32::from_rgb(255, 255, 255);
        v.faint_bg_color = Color32::from_rgb(238, 242, 250);
        v.extreme_bg_color = Color32::from_rgb(250, 251, 255);
        v.selection.bg_fill = Color32::from_rgb(99, 102, 241);
        v.hyperlink_color = Color32::from_rgb(37, 99, 235);
        v.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, Color32::from_rgb(15, 23, 42));
    }
    ctx.set_visuals(v);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(10.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.visuals.window_corner_radius = egui::CornerRadius::same(12);
    });
}

pub fn muted(text: impl AsRef<str>) -> egui::RichText {
    egui::RichText::new(text.as_ref().to_string()).color(MUTED).size(13.0)
}

pub fn heading(text: impl AsRef<str>) -> egui::RichText {
    egui::RichText::new(text.as_ref().to_string()).size(20.0).strong()
}

pub fn pill(text: impl AsRef<str>, color: Color32) -> egui::RichText {
    egui::RichText::new(text.as_ref().to_string()).color(color).strong()
}

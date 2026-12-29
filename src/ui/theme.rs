//! Colours, type and spacing from the design system's `tokens.json`.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, RichText,
    Shadow, Stroke, TextStyle, Theme, vec2,
};

pub const BG: Color32 = Color32::from_rgb(0x0f, 0x0f, 0x0e);
pub const SURFACE: Color32 = Color32::from_rgb(0x1a, 0x1a, 0x18);
pub const TEXT: Color32 = Color32::from_rgb(0xf5, 0xf5, 0xf3);
pub const MUTED: Color32 = Color32::from_rgb(0xa8, 0xa8, 0xa5);
/// Shapes only: bars, lines, the active underline, primary buttons.
pub const ACCENT: Color32 = Color32::from_rgb(0xc7, 0x2c, 0x41);
/// The same red for small words.
pub const ACCENT_TEXT: Color32 = Color32::from_rgb(0xe8, 0x59, 0x6b);
pub const ACCENT_STRONG: Color32 = Color32::from_rgb(0xa8, 0x22, 0x35);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0x2e, 0x14, 0x18);
pub const ON_ACCENT: Color32 = Color32::WHITE;
pub const BORDER: Color32 = Color32::from_rgb(0x37, 0x41, 0x51);
pub const BORDER_STRONG: Color32 = Color32::from_rgb(0xa8, 0xa8, 0xa5);
/// Only for healthy and failing states, always beside a word.
pub const SUCCESS: Color32 = Color32::from_rgb(0x2d, 0xd4, 0xbf);
pub const DANGER: Color32 = Color32::from_rgb(0xfb, 0x92, 0x3c);

pub const RADIUS: CornerRadius = CornerRadius::same(4);
pub const CONTROL_HEIGHT: f32 = 44.0;
pub const SHADOW: Shadow = Shadow {
    offset: [0, 8],
    blur: 24,
    spread: 0,
    color: Color32::from_black_alpha(64),
};

pub fn line() -> Stroke {
    Stroke::new(1.0, BORDER)
}

pub fn line_strong() -> Stroke {
    Stroke::new(1.0, BORDER_STRONG)
}

pub fn regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

fn styled(text: impl Into<String>, font: FontId, line_height: f32) -> RichText {
    RichText::new(text)
        .font(font)
        .line_height(Some(line_height))
        .color(TEXT)
}

pub fn display(text: impl Into<String>) -> RichText {
    styled(text, semibold(28.0), 36.0)
}

pub fn title(text: impl Into<String>) -> RichText {
    styled(text, medium(20.0), 28.0)
}

pub fn strong(text: impl Into<String>) -> RichText {
    styled(text, medium(16.0), 26.0)
}

pub fn label(text: impl Into<String>) -> RichText {
    styled(text, semibold(14.0), 22.0).color(ACCENT_TEXT)
}

pub fn small(text: impl Into<String>) -> RichText {
    styled(text, regular(14.0), 22.0)
}

pub fn muted(text: impl Into<String>) -> RichText {
    small(text).color(MUTED)
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::empty();
    let weights: [(&str, &'static [u8]); 3] = [
        (
            "regular",
            include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf"),
        ),
        (
            "medium",
            include_bytes!("../../assets/fonts/JetBrainsMono-Medium.ttf"),
        ),
        (
            "semibold",
            include_bytes!("../../assets/fonts/JetBrainsMono-SemiBold.ttf"),
        ),
    ];
    for (name, bytes) in weights {
        let data = Arc::new(FontData::from_static(bytes));
        fonts.font_data.insert(name.into(), data);
        let family = FontFamily::Name(name.into());
        fonts.families.insert(family, vec![name.into()]);
    }
    for family in [FontFamily::Monospace, FontFamily::Proportional] {
        fonts.families.insert(family, vec!["regular".into()]);
    }
    ctx.set_fonts(fonts);
    ctx.set_theme(Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, regular(14.0)),
            (TextStyle::Body, regular(14.0)),
            (TextStyle::Monospace, regular(14.0)),
            (TextStyle::Button, medium(16.0)),
            (TextStyle::Heading, medium(20.0)),
        ]
        .into();
        // Clicks on a label should reach the row or card behind it.
        style.interaction.selectable_labels = false;
        // "Transitions are colour changes. Nothing slides or bounces."
        style.animation_time = 0.0;
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(12.0, 8.0);
        style.spacing.icon_width = 18.0;
        style.spacing.icon_width_inner = 10.0;
        style.spacing.menu_margin = Margin::same(8);
        style.spacing.combo_height = 320.0;

        let v = &mut style.visuals;
        v.panel_fill = BG;
        v.window_fill = BG;
        v.window_stroke = line();
        v.window_corner_radius = RADIUS;
        v.window_shadow = SHADOW;
        v.menu_corner_radius = RADIUS;
        v.popup_shadow = SHADOW;
        v.extreme_bg_color = BG;
        v.faint_bg_color = SURFACE;
        v.override_text_color = None;
        v.weak_text_color = Some(MUTED);
        v.hyperlink_color = ACCENT_TEXT;
        v.error_fg_color = DANGER;
        v.warn_fg_color = DANGER;
        v.selection.bg_fill = ACCENT_SOFT;
        v.selection.stroke = Stroke::new(1.0, TEXT);
        v.interact_cursor = Some(egui::CursorIcon::PointingHand);
        let w = &mut v.widgets;
        for (visuals, fill, border) in [
            (&mut w.noninteractive, BG, BORDER),
            (&mut w.inactive, BG, BORDER_STRONG),
            (&mut w.hovered, ACCENT_SOFT, TEXT),
            (&mut w.active, ACCENT_SOFT, TEXT),
            (&mut w.open, ACCENT_SOFT, TEXT),
        ] {
            visuals.bg_fill = fill;
            visuals.weak_bg_fill = fill;
            visuals.bg_stroke = Stroke::new(1.0, border);
            visuals.fg_stroke = Stroke::new(1.0, TEXT);
            visuals.corner_radius = RADIUS;
            visuals.expansion = 0.0;
        }
    });
}

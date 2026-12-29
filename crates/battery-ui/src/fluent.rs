//! Fluent-inspired tokens for the egui software panel.
use egui::{Button, Color32, Context, Frame, Response, Stroke, Theme, ThemePreference, Ui, vec2};

const CONTROL_RADIUS: u8 = 4;
const SURFACE_RADIUS: u8 = 8;

#[derive(Debug, Clone, Copy)]
pub(super) struct Palette {
    pub canvas: Color32,
    pub surface: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    control_hover: Color32,
    control_pressed: Color32,
    accent_hover: Color32,
    accent_pressed: Color32,
    on_accent: Color32,
}

fn color(rgb: u32) -> Color32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

impl Palette {
    /// Semantic colors shared by widget visuals and custom panel surfaces.
    pub fn for_theme(theme: Theme) -> Self {
        match theme {
            Theme::Light => Self {
                canvas: color(0xF3F3F3),
                surface: Color32::WHITE,
                border: color(0xE0E0E0),
                text: color(0x1F1F1F),
                muted: color(0x595959),
                accent: color(0x005FB8),
                success: color(0x107C10),
                warning: color(0x8A4B08),
                danger: color(0xA4262C),
                control_hover: color(0xF5F5F5),
                control_pressed: color(0xEBEBEB),
                accent_hover: color(0x0054A3),
                accent_pressed: color(0x004578),
                on_accent: Color32::WHITE,
            },
            Theme::Dark => Self {
                canvas: color(0x202020),
                surface: color(0x2B2B2B),
                border: color(0x414141),
                text: color(0xF5F5F5),
                muted: color(0xBDBDBD),
                accent: color(0x60CDFF),
                success: color(0x6CCB5F),
                warning: color(0xFFC16B),
                danger: color(0xFF99A4),
                control_hover: color(0x383838),
                control_pressed: color(0x454545),
                accent_hover: color(0x8AD9FF),
                accent_pressed: color(0xB4E7FF),
                on_accent: color(0x102A3A),
            },
        }
    }

    pub fn surface(self) -> Frame {
        Frame::NONE
            .fill(self.surface)
            .stroke(Stroke::new(1.0, self.border))
            .corner_radius(SURFACE_RADIUS)
            .inner_margin(12)
    }

    pub fn primary(self, ui: &mut Ui, label: &str, enabled: bool) -> Response {
        ui.scope(|ui| {
            let widgets = &mut ui.visuals_mut().widgets;
            for (style, fill) in [
                (&mut widgets.inactive, self.accent),
                (&mut widgets.hovered, self.accent_hover),
                (&mut widgets.active, self.accent_pressed),
            ] {
                style.weak_bg_fill = fill;
                style.bg_stroke = Stroke::NONE;
                style.fg_stroke.color = self.on_accent;
            }
            let response = ui.add_enabled(enabled, Button::new(label));
            if response.has_focus() {
                ui.painter().rect_stroke(
                    response.rect.expand(2.0),
                    CONTROL_RADIUS + 1,
                    Stroke::new(1.0, self.text),
                    egui::StrokeKind::Outside,
                );
            }
            response
        })
        .inner
    }
}

/// Install both styles so egui can switch without recreating the window.
pub(super) fn install(ctx: &Context) {
    ctx.set_theme(ThemePreference::System);
    ctx.options_mut(|options| options.fallback_theme = Theme::Light);
    for theme in [Theme::Light, Theme::Dark] {
        let palette = Palette::for_theme(theme);
        ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = vec2(8.0, 8.0);
            style.spacing.button_padding = vec2(12.0, 5.0);
            style.spacing.interact_size.y = 30.0;
            style
                .text_styles
                .insert(egui::TextStyle::Body, egui::FontId::proportional(14.0));
            let visuals = &mut style.visuals;
            visuals.panel_fill = palette.canvas;
            visuals.weak_text_color = Some(palette.muted);
            visuals.warn_fg_color = palette.warning;
            visuals.error_fg_color = palette.danger;
            visuals.hyperlink_color = palette.accent;
            visuals.selection.bg_fill = palette.accent;
            visuals.selection.stroke = Stroke::new(1.0, palette.on_accent);
            let widgets = &mut visuals.widgets;
            widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette.border);
            widgets.noninteractive.fg_stroke.color = palette.text;
            for (widget, fill, border) in [
                (&mut widgets.inactive, palette.surface, palette.border),
                (&mut widgets.hovered, palette.control_hover, palette.muted),
                (&mut widgets.active, palette.control_pressed, palette.text),
                (&mut widgets.open, palette.control_pressed, palette.text),
            ] {
                widget.bg_fill = fill;
                widget.weak_bg_fill = fill;
                widget.bg_stroke = Stroke::new(1.0, border);
                widget.fg_stroke.color = palette.text;
                widget.corner_radius = CONTROL_RADIUS.into();
                widget.expansion = 0.0;
            }
        });
    }
}

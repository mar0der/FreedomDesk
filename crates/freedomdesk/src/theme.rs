//! Look of the GUI: palette, egui styles for light and dark, app icon, and the
//! few custom-painted widgets (brand header, badges, cards, buttons).

use crate::platform::Platform;
use eframe::egui::{
    self, pos2, vec2, Align, Color32, CornerRadius, FontFamily, FontId, Frame, IconData, Layout,
    Margin, Mesh, Rect, RichText, Sense, Shadow, Shape, Stroke, StrokeKind, TextStyle,
    TextWrapMode, TextureHandle, Theme, Ui, WidgetText,
};

pub const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

// Brand gradient, same stops as the icon but darker so white text stays readable.
const BRAND_LEFT: Color32 = rgb(0x0B8A84);
const BRAND_MID: Color32 = rgb(0x1769D2);
const BRAND_RIGHT: Color32 = rgb(0x4A43DB);

/// Colors that egui's `Visuals` has no slot for, plus the ones it is built from.
pub struct Palette {
    background: Color32,
    card: Color32,
    field: Color32,
    border: Color32,
    text: Color32,
    weak: Color32,
    button: Color32,
    button_hover: Color32,
    accent: Color32,
    accent_hover: Color32,
    pub good: Color32,
    pub warn: Color32,
    pub bad: Color32,
}

const LIGHT: Palette = Palette {
    background: rgb(0xEFF4FC),
    card: rgb(0xFFFFFF),
    field: rgb(0xFFFFFF),
    border: rgb(0xCFDAEB),
    text: rgb(0x17213A),
    weak: rgb(0x55617C),
    button: rgb(0xE6EDF9),
    button_hover: rgb(0xD5E1F6),
    accent: rgb(0x2563EB),
    accent_hover: rgb(0x1D4FD0),
    good: rgb(0x107A46),
    warn: rgb(0x945300),
    bad: rgb(0xC01F3A),
};

const DARK: Palette = Palette {
    background: rgb(0x10172A),
    card: rgb(0x1B2540),
    field: rgb(0x0C1222),
    border: rgb(0x33415F),
    text: rgb(0xE9EEFA),
    weak: rgb(0xA5B2CE),
    button: rgb(0x2A3759),
    button_hover: rgb(0x384872),
    accent: rgb(0x2F6BEB),
    accent_hover: rgb(0x4A80F2),
    good: rgb(0x4ADE93),
    warn: rgb(0xFFC25C),
    bad: rgb(0xFF8095),
};

pub fn palette(ui: &Ui) -> &'static Palette {
    if ui.visuals().dark_mode {
        &DARK
    } else {
        &LIGHT
    }
}

/// Install the styles for both themes. Which one is used follows the OS.
pub fn apply(ctx: &egui::Context) {
    ctx.set_style_of(Theme::Light, style(Theme::Light, &LIGHT));
    ctx.set_style_of(Theme::Dark, style(Theme::Dark, &DARK));
    if let Some(t) = desktop_theme() {
        ctx.options_mut(|o| o.fallback_theme = t);
    }
}

fn style(theme: Theme, p: &Palette) -> egui::Style {
    let mut s = theme.default_style();
    let font = |size| FontId::new(size, FontFamily::Proportional);
    s.text_styles.insert(TextStyle::Heading, font(20.0));
    s.text_styles.insert(TextStyle::Body, font(13.5));
    s.text_styles.insert(TextStyle::Button, font(13.5));
    s.text_styles.insert(TextStyle::Small, font(11.0));
    s.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(12.5, FontFamily::Monospace),
    );
    s.spacing.item_spacing = vec2(8.0, 6.0);
    s.spacing.button_padding = vec2(10.0, 4.0);
    s.spacing.interact_size.y = 26.0;
    s.spacing.window_margin = Margin::same(14);

    let v = &mut s.visuals;
    v.panel_fill = p.background;
    v.window_fill = p.card;
    v.window_stroke = Stroke::new(1.0_f32, p.border);
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(10);
    v.window_shadow = Shadow {
        offset: [0, 10],
        blur: 32,
        spread: 0,
        color: Color32::from_black_alpha(if v.dark_mode { 130 } else { 50 }),
    };
    v.extreme_bg_color = p.field;
    v.faint_bg_color = p.button;
    v.weak_text_color = Some(p.weak);
    v.hyperlink_color = p.accent;
    v.warn_fg_color = p.warn;
    v.error_fg_color = p.bad;
    v.selection.bg_fill = p
        .accent
        .gamma_multiply(if v.dark_mode { 0.6 } else { 0.25 });
    v.selection.stroke = Stroke::new(1.5_f32, if v.dark_mode { p.text } else { p.accent });

    let w = &mut v.widgets;
    for (state, fill, border) in [
        (&mut w.noninteractive, p.card, p.border),
        (&mut w.inactive, p.button, p.border),
        (&mut w.hovered, p.button_hover, p.accent),
        (&mut w.active, p.button_hover, p.accent),
        (&mut w.open, p.button_hover, p.accent),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0_f32, border);
        state.fg_stroke = Stroke::new(1.0_f32, p.text);
        state.corner_radius = CornerRadius::same(8);
        state.expansion = 0.0;
    }
    s
}

/// winit reports the OS theme on macOS, Windows and Wayland but not on X11.
/// There, ask GNOME once. `None` = unknown, keep egui's default.
#[cfg(target_os = "linux")]
fn desktop_theme() -> Option<Theme> {
    let out = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let dark = String::from_utf8_lossy(&out.stdout).contains("prefer-dark");
    Some(if dark { Theme::Dark } else { Theme::Light })
}

#[cfg(not(target_os = "linux"))]
fn desktop_theme() -> Option<Theme> {
    None
}

// ------------------------------------------------------------ app icon

/// Window / taskbar / Dock icon. Must be set on every window: without one
/// eframe shows its own default, a white letter "e".
pub fn app_icon() -> IconData {
    // On macOS this replaces the bundle's icon in the Dock, which is large.
    #[cfg(target_os = "macos")]
    const PNG: &[u8] = include_bytes!("../../../packaging/macos/icon/png/icon_512.png");
    #[cfg(not(target_os = "macos"))]
    const PNG: &[u8] = include_bytes!("../../../packaging/macos/icon/png/icon_256.png");
    decode(PNG)
}

fn decode(png: &[u8]) -> IconData {
    eframe::icon_data::from_png_bytes(png).unwrap_or_else(|e| {
        log::warn!("embedded icon: {e}");
        IconData::default()
    })
}

pub fn load_logo(ctx: &egui::Context) -> TextureHandle {
    let i = decode(include_bytes!(
        "../../../packaging/macos/icon/png/icon_128.png"
    ));
    let img =
        egui::ColorImage::from_rgba_unmultiplied([i.width as usize, i.height as usize], &i.rgba);
    let options = egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
    ctx.load_texture("fd-logo", img, options)
}

// ------------------------------------------------------------ widgets

/// Gradient bar across the top of the window; `right` adds right-aligned content.
pub fn brand_header(ctx: &egui::Context, logo: &TextureHandle, right: impl FnOnce(&mut Ui)) {
    egui::TopBottomPanel::top("fd-brand")
        .exact_height(56.0)
        .show_separator_line(false)
        .frame(Frame::NONE.inner_margin(Margin::symmetric(14, 0)))
        .show(ctx, |ui| {
            let full = ui.max_rect().expand2(vec2(14.0, 0.0));
            ui.painter().add(gradient(full));
            ui.horizontal_centered(|ui| {
                ui.add(egui::Image::new(logo).fit_to_exact_size(vec2(44.0, 44.0)));
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.add_space(9.0);
                    ui.label(
                        RichText::new("FreedomDesk")
                            .size(19.0)
                            .strong()
                            .color(Color32::WHITE),
                    );
                    ui.label(
                        RichText::new("Your computers, anywhere")
                            .size(11.5)
                            .color(Color32::from_white_alpha(225)),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), right);
            });
        });
}

fn gradient(r: Rect) -> Shape {
    let mut m = Mesh::default();
    for (x, c) in [
        (r.left(), BRAND_LEFT),
        (r.center().x, BRAND_MID),
        (r.right(), BRAND_RIGHT),
    ] {
        m.colored_vertex(pos2(x, r.top()), c);
        m.colored_vertex(pos2(x, r.bottom()), c);
    }
    for i in [0, 2] {
        m.add_triangle(i, i + 1, i + 2);
        m.add_triangle(i + 1, i + 2, i + 3);
    }
    Shape::mesh(m)
}

/// White button for use on the brand header.
pub fn header_button(ui: &mut Ui, text: &str, enabled: bool) -> egui::Response {
    let b = egui::Button::new(RichText::new(text).strong().color(rgb(0x1D4FD0)))
        .fill(Color32::WHITE)
        .stroke(Stroke::NONE);
    ui.add_enabled(enabled, b)
}

/// The main action: filled with the accent color.
pub fn primary_button(ui: &mut Ui, text: &str) -> egui::Response {
    let p = palette(ui);
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        for (state, fill) in [
            (&mut w.inactive, p.accent),
            (&mut w.hovered, p.accent_hover),
            (&mut w.active, p.accent_hover),
        ] {
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1.0_f32, fill);
        }
        // Keyboard focus must stay visible on a filled button.
        w.hovered.bg_stroke.color = p.text;
        w.active.bg_stroke.color = p.text;
        ui.add(egui::Button::new(
            RichText::new(text).strong().color(Color32::WHITE),
        ))
    })
    .inner
}

const BADGE_FONT: FontId = FontId::new(11.0, FontFamily::Proportional);
const BADGE_PAD: f32 = 7.0;

/// Width of one line of text in points.
pub fn text_width(ui: &Ui, text: &str, font: FontId) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, Color32::WHITE)
        .size()
        .x
}

pub fn badge_width(ui: &Ui, text: &str) -> f32 {
    text_width(ui, text, BADGE_FONT) + 2.0 * BADGE_PAD
}

/// Small tinted pill.
pub fn badge(ui: &mut Ui, text: &str, color: Color32) -> egui::Response {
    let galley = WidgetText::from(RichText::new(text).font(BADGE_FONT).color(color)).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Small,
    );
    let size = galley.size() + vec2(2.0 * BADGE_PAD, 4.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, text));
    ui.painter().rect(
        rect,
        CornerRadius::same(9),
        color.gamma_multiply(0.13),
        Stroke::new(1.0_f32, color.gamma_multiply(0.45)),
        StrokeKind::Inside,
    );
    ui.painter()
        .galley(rect.min + vec2(BADGE_PAD, 2.0), galley, color);
    resp
}

/// Rounded, tinted square with the platform's glyph.
pub fn platform_tile(ui: &mut Ui, platform: Platform, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let color = platform.color(ui.visuals().dark_mode);
    let radius = CornerRadius::same((size * 0.24) as u8);
    ui.painter()
        .rect_filled(rect, radius, color.gamma_multiply(0.15));
    platform.paint_glyph(ui.painter(), rect.shrink(size * 0.2), color);
}

/// Rounded card with a colored stripe down its left edge.
pub fn card<R>(ui: &mut Ui, stripe: Color32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = palette(ui);
    let r = Frame::NONE
        .fill(p.card)
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(10)
        .inner_margin(Margin {
            left: 16,
            right: 12,
            top: 9,
            bottom: 9,
        })
        .show(ui, add);
    let mut edge = r.response.rect;
    edge.set_width(5.0);
    let radius = CornerRadius {
        nw: 10,
        sw: 10,
        ne: 0,
        se: 0,
    };
    ui.painter().rect_filled(edge, radius, stripe);
    r.inner
}

/// Full-width tinted message box.
pub fn banner(ui: &mut Ui, text: &str, color: Color32) {
    Frame::NONE
        .fill(color.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.45)))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.colored_label(color, text);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG contrast ratio.
    fn contrast(a: Color32, b: Color32) -> f32 {
        let lum = |c: Color32| {
            let [r, g, b, _] = egui::Rgba::from(c).to_array();
            0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
        };
        let (a, b) = (lum(a), lum(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn text_colors_are_readable() {
        for (dark, p) in [(false, &LIGHT), (true, &DARK)] {
            let mut on_card = vec![p.text, p.weak, p.good, p.warn, p.bad];
            on_card.extend(Platform::ALL.map(|k| k.color(dark)));
            for c in on_card {
                assert!(contrast(c, p.card) >= 4.5, "{c:?} on card, dark={dark}");
                // Badges and banners: colored text on a tint of the same color.
                let tint = p.card.lerp_to_gamma(c, 0.13);
                assert!(contrast(c, tint) >= 4.0, "{c:?} on its tint, dark={dark}");
            }
            assert!(contrast(p.weak, p.background) >= 4.5);
            assert!(contrast(p.text, p.button) >= 4.5);
            assert!(contrast(Color32::WHITE, p.accent) >= 4.5);
        }
        for c in [BRAND_LEFT, BRAND_MID, BRAND_RIGHT] {
            assert!(contrast(Color32::WHITE, c) >= 4.0, "{c:?}");
        }
    }

    #[test]
    fn platform_colors_are_distinct() {
        for dark in [false, true] {
            let c: std::collections::HashSet<_> = Platform::ALL.map(|p| p.color(dark)).into();
            assert_eq!(c.len(), Platform::ALL.len());
        }
    }

    #[test]
    fn embedded_icon_decodes() {
        let i = app_icon();
        assert!(i.width >= 256 && i.width == i.height);
        assert_eq!(i.rgba.len(), (i.width * i.height * 4) as usize);
        assert_eq!(i.rgba[3], 0, "corner is transparent");
    }
}

//! Palette and fonts taken from the official Home Assistant Installer
//! (github.com/home-assistant/installer, `src/styles.css`).
//!
//! Light: primary #006787, text #212121, secondary #727272, border #e0e0e0.
//! Dark:  primary #7bd4fb, text #e1e1e1, secondary #9e9e9e, background #1c1c1c,
//!        card #1e1e1e, border #333333.

use std::sync::Arc;

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId};

pub const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// sRGB color with alpha (0.0 ..= 1.0).
pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// Linear blend of two colors (t in 0..=1).
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_unmultiplied(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()), f(a.a(), b.a()))
}

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub bg: Color32,
    pub card: Color32,
    pub text: Color32,
    pub secondary: Color32,
    pub border: Color32,
    pub primary: Color32,
    pub on_primary: Color32,
    /// 10-12 % primary, for icon tiles and progress tracks.
    pub primary_quiet: Color32,
    /// 20-28 % primary, the ring around a selected card.
    pub primary_ring: Color32,
    pub hover_fill: Color32,
    pub inactive: Color32,
    pub input_border: Color32,
    pub success: Color32,
    pub warning_bg: Color32,
    pub warning_border: Color32,
    pub warning_text: Color32,
    pub error: Color32,
    pub error_bg: Color32,
    pub error_border: Color32,
    pub info_bg: Color32,
    pub info_border: Color32,
    /// Light house shape of the logo; darker than the page in both themes.
    pub logo_light: Color32,
    /// Home Assistant blue of the logo circuit (#18bcf2).
    pub ha_blue: Color32,
}

impl Palette {
    pub fn new(dark: bool) -> Palette {
        if !dark {
            Palette {
                dark: false,
                bg: rgb(0xff, 0xff, 0xff),
                card: rgb(0xff, 0xff, 0xff),
                text: rgb(0x21, 0x21, 0x21),
                secondary: rgb(0x72, 0x72, 0x72),
                border: rgb(0xe0, 0xe0, 0xe0),
                primary: rgb(0x00, 0x67, 0x87),
                on_primary: rgb(0xff, 0xff, 0xff),
                primary_quiet: rgba(0x00, 0x67, 0x87, 0.10),
                primary_ring: rgba(0x00, 0x67, 0x87, 0.22),
                hover_fill: rgba(0x00, 0x00, 0x00, 0.06),
                inactive: rgb(0x8c, 0x8c, 0x8c),
                input_border: rgb(0x8e, 0x8e, 0x8e),
                success: rgb(0x00, 0x88, 0x3c),
                warning_bg: rgba(0xff, 0x98, 0x00, 0.10),
                warning_border: rgba(0xff, 0x98, 0x00, 0.35),
                warning_text: rgb(0x21, 0x21, 0x21),
                error: rgb(0xb3, 0x05, 0x32),
                error_bg: rgba(0xdb, 0x44, 0x37, 0.10),
                error_border: rgba(0xdb, 0x44, 0x37, 0.35),
                info_bg: rgba(0x00, 0x67, 0x87, 0.07),
                info_border: rgba(0x00, 0x67, 0x87, 0.25),
                logo_light: rgb(0xf2, 0xf4, 0xf9),
                ha_blue: rgb(0x18, 0xbc, 0xf2),
            }
        } else {
            Palette {
                dark: true,
                bg: rgb(0x1c, 0x1c, 0x1c),
                card: rgb(0x1e, 0x1e, 0x1e),
                text: rgb(0xe1, 0xe1, 0xe1),
                secondary: rgb(0x9e, 0x9e, 0x9e),
                border: rgb(0x33, 0x33, 0x33),
                primary: rgb(0x7b, 0xd4, 0xfb),
                on_primary: rgb(0x0b, 0x1f, 0x27),
                primary_quiet: rgba(0x7b, 0xd4, 0xfb, 0.12),
                primary_ring: rgba(0x7b, 0xd4, 0xfb, 0.30),
                hover_fill: rgba(0xff, 0xff, 0xff, 0.10),
                inactive: rgb(0x70, 0x70, 0x70),
                input_border: rgb(0x70, 0x70, 0x70),
                success: rgb(0x5d, 0xc3, 0x6f),
                warning_bg: rgba(0xff, 0x98, 0x00, 0.15),
                warning_border: rgba(0xff, 0x98, 0x00, 0.40),
                warning_text: rgb(0xff, 0xb7, 0x4d),
                error: rgb(0xfd, 0x8f, 0x90),
                error_bg: rgba(0xdb, 0x44, 0x37, 0.15),
                error_border: rgba(0xdb, 0x44, 0x37, 0.40),
                info_bg: rgba(0x7b, 0xd4, 0xfb, 0.09),
                info_border: rgba(0x7b, 0xd4, 0xfb, 0.28),
                logo_light: rgb(0x2b, 0x35, 0x41),
                ha_blue: rgb(0x18, 0xbc, 0xf2),
            }
        }
    }
}

pub fn regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("SemiBold".into()))
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("Bold".into()))
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// Loads Segoe UI (and Consolas) from the Windows font folder so the app has
/// the same typeface as the official installer on Windows. Without those
/// files the egui defaults are used. Then applies the theme.
pub fn install(ctx: &egui::Context, dark: bool) {
    install_fonts(ctx);
    apply(ctx, dark);
}

/// Applies light or dark theme to egui's own widgets (the app paints itself
/// from `Palette`, this keeps scroll bars, tooltips and text fields in tone).
pub fn apply(ctx: &egui::Context, dark: bool) {
    let p = Palette::new(dark);
    let mut visuals = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    visuals.panel_fill = p.bg;
    visuals.window_fill = p.card;
    visuals.override_text_color = Some(p.text);
    visuals.selection.bg_fill = p.primary;
    visuals.selection.stroke = egui::Stroke::new(1.0_f32, p.on_primary);
    ctx.set_theme(if dark { egui::ThemePreference::Dark } else { egui::ThemePreference::Light });
    ctx.set_visuals(visuals);
}

fn install_fonts(ctx: &egui::Context) {
    const CANDIDATES: [(&str, &str); 4] = [
        ("segoeui", "C:\\Windows\\Fonts\\segoeui.ttf"),
        ("seguisb", "C:\\Windows\\Fonts\\seguisb.ttf"),
        ("segoeuib", "C:\\Windows\\Fonts\\segoeuib.ttf"),
        ("consola", "C:\\Windows\\Fonts\\consola.ttf"),
    ];
    let mut fonts = FontDefinitions::default();
    let mut loaded: Vec<&str> = Vec::new();
    for (name, path) in CANDIDATES {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(name.to_string(), Arc::new(FontData::from_owned(bytes)));
            loaded.push(name);
        }
    }
    let default_prop = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let default_mono = fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    let has = |n: &str| loaded.contains(&n);

    if has("segoeui") {
        let mut list = vec!["segoeui".to_string()];
        list.extend(default_prop.iter().cloned());
        fonts.families.insert(FontFamily::Proportional, list);
    }
    let semibold_src = ["seguisb", "segoeuib", "segoeui"].into_iter().find(|n| has(n));
    let semibold = match semibold_src {
        Some(src) => {
            let mut list = vec![src.to_string()];
            if src != "segoeui" && has("segoeui") {
                list.push("segoeui".to_string());
            }
            list.extend(default_prop.iter().cloned());
            list
        }
        // No Segoe UI on this machine: keep the family valid with the built-in font.
        None => default_prop.clone(),
    };
    fonts.families.insert(FontFamily::Name("SemiBold".into()), semibold);
    let bold_src = ["segoeuib", "seguisb", "segoeui"].into_iter().find(|n| has(n));
    let bold = match bold_src {
        Some(src) => {
            let mut list = vec![src.to_string()];
            if src != "seguisb" && has("seguisb") {
                list.push("seguisb".to_string());
            }
            if src != "segoeui" && has("segoeui") {
                list.push("segoeui".to_string());
            }
            list.extend(default_prop.iter().cloned());
            list
        }
        None => default_prop.clone(),
    };
    fonts.families.insert(FontFamily::Name("Bold".into()), bold);
    if has("consola") {
        let mut list = vec!["consola".to_string()];
        list.extend(default_mono.iter().cloned());
        fonts.families.insert(FontFamily::Monospace, list);
    }
    ctx.set_fonts(fonts);
}

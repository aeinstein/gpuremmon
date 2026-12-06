//! Farben und Schriften im Stil der voicedb-GPU-Seite (Tailwind „zinc“, hell/dunkel).

use std::sync::Arc;

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, Theme};

/// Name der Schriftfamilie für halbfette Überschriften/Werte.
pub const SEMIBOLD: &str = "semibold";

#[derive(Clone, Copy)]
pub struct Pal {
    pub bg: Color32,
    pub section: Color32,
    pub card: Color32,
    pub border: Color32,
    pub track: Color32,
    pub row_line: Color32,
    pub text: Color32,
    pub heading: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub cmd: Color32,
    pub sky: Color32,
    pub violet: Color32,
    pub amber_bar: Color32,
    pub amber: Color32,
    pub rose: Color32,
    pub emerald: Color32,
}

const fn c(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub const LIGHT: Pal = Pal {
    bg: c(255, 255, 255),
    section: c(250, 250, 250),  // zinc-50
    card: c(255, 255, 255),     // white
    border: c(228, 228, 231),   // zinc-200
    track: c(244, 244, 245),    // zinc-100
    row_line: c(244, 244, 245), // zinc-100
    text: c(39, 39, 42),        // zinc-800
    heading: c(24, 24, 27),     // zinc-900
    muted: c(113, 113, 122),    // zinc-500
    faint: c(161, 161, 170),    // zinc-400
    cmd: c(82, 82, 91),         // zinc-600
    sky: c(2, 132, 199),        // sky-600
    violet: c(124, 58, 237),    // violet-600
    amber_bar: c(245, 158, 11), // amber-500
    amber: c(217, 119, 6),      // amber-600
    rose: c(225, 29, 72),       // rose-600
    emerald: c(5, 150, 105),    // emerald-600
};

/// Dunkle Variante: dieselben Klassen, umgemappt wie im `.dark`-CSS der Seite.
pub const DARK: Pal = Pal {
    bg: c(24, 24, 27),
    section: c(9, 9, 11),
    card: c(24, 24, 27),
    border: c(39, 39, 42),
    track: c(39, 39, 42),
    row_line: c(39, 39, 42),
    text: c(228, 228, 231),
    heading: c(244, 244, 245),
    muted: c(113, 113, 122),
    faint: c(82, 82, 91),
    cmd: c(161, 161, 170),
    sky: c(56, 189, 248),
    violet: c(167, 139, 250),
    amber_bar: c(245, 158, 11),
    amber: c(251, 191, 36),
    rose: c(251, 113, 133),
    emerald: c(52, 211, 153),
};

pub fn pal(theme: Theme) -> Pal {
    match theme {
        Theme::Light => LIGHT,
        Theme::Dark => DARK,
    }
}

/// Egui-Grundoptik an die Palette anpassen.
pub fn apply_visuals(ctx: &egui::Context) {
    for theme in [Theme::Light, Theme::Dark] {
        let p = pal(theme);
        ctx.style_mut_of(theme, |style| {
            let v = &mut style.visuals;
            v.panel_fill = p.bg;
            v.window_fill = p.card;
            v.extreme_bg_color = p.track;
            v.override_text_color = Some(p.text);
            v.widgets.noninteractive.bg_stroke.color = p.border;
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        });
    }
}

/// Lädt nach Möglichkeit Inter/JetBrains Mono bzw. die Systemschriften
/// (Segoe UI/Consolas, SF/Menlo, DejaVu); sonst bleibt es bei den egui-Standardschriften.
pub fn install_fonts(ctx: &egui::Context) {
    let mut defs = FontDefinitions::default();

    let regular = first_font(&[
        "C:/Windows/Fonts/Inter-Regular.ttf",
        "C:/Windows/Fonts/segoeui.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
        "/usr/share/fonts/opentype/inter/Inter-Regular.otf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
    ]);
    let semibold = first_font(&[
        "C:/Windows/Fonts/Inter-SemiBold.ttf",
        "C:/Windows/Fonts/seguisb.ttf",
        "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
        "/usr/share/fonts/truetype/inter/Inter-SemiBold.ttf",
        "/usr/share/fonts/opentype/inter/Inter-SemiBold.otf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
    ]);
    let mono = first_font(&[
        "C:/Windows/Fonts/JetBrainsMono-Regular.ttf",
        "C:/Windows/Fonts/consola.ttf",
        "/System/Library/Fonts/Menlo.ttc",
        "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    ]);

    if let Some(data) = regular {
        defs.font_data.insert("ui".into(), Arc::new(data));
        defs.families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "ui".into());
    }
    if let Some(data) = mono {
        defs.font_data.insert("mono".into(), Arc::new(data));
        defs.families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "mono".into());
    }
    // Halbfett: eigene Familie, mit Rückfall auf die normale Schrift.
    let mut sb = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    if let Some(data) = semibold {
        defs.font_data.insert("semibold".into(), Arc::new(data));
        sb.insert(0, "semibold".into());
    }
    defs.families.insert(FontFamily::Name(SEMIBOLD.into()), sb);

    ctx.set_fonts(defs);
}

fn first_font(paths: &[&str]) -> Option<FontData> {
    paths
        .iter()
        .find_map(|p| std::fs::read(p).ok())
        .map(FontData::from_owned)
}

//! Graphite & Amber design tokens. 1:1 port of `ui/src/styles/tokens.css` (Jalur 1).
//! Every color/size used by the native studio UI comes from here - never hard-code
//! colors in widgets.

use egui::{Color32, FontFamily, FontId};

// ---- Graphite surfaces -------------------------------------------------------------
pub const BG: Color32 = Color32::from_rgb(0x0B, 0x0C, 0x0F);
pub const BG_RADIAL_IN: Color32 = Color32::from_rgb(0x17, 0x1A, 0x20);
pub const S1: Color32 = Color32::from_rgb(0x13, 0x15, 0x19);
pub const S2: Color32 = Color32::from_rgb(0x18, 0x1B, 0x20);
pub const S3: Color32 = Color32::from_rgb(0x20, 0x24, 0x2B);

// ---- Hairlines & highlights (white with alpha, premultiplied by egui) --------------
pub const LINE: Color32 = Color32::from_rgba_premultiplied(15, 15, 15, 15); // rgba(255,255,255,0.06)
pub const LINE2: Color32 = Color32::from_rgba_premultiplied(28, 28, 28, 28); // 0.11
pub const HI: Color32 = Color32::from_rgba_premultiplied(9, 9, 9, 9); // 0.035

// ---- Text ---------------------------------------------------------------------------
pub const T1: Color32 = Color32::from_rgb(0xF2, 0xEF, 0xE9);
pub const T2: Color32 = Color32::from_rgb(0xA9, 0xAD, 0xB6);
pub const T3: Color32 = Color32::from_rgb(0x6E, 0x73, 0x7D);

// ---- Amber accents ------------------------------------------------------------------
pub const GOLD: Color32 = Color32::from_rgb(0xE9, 0xB8, 0x72);
pub const GOLD2: Color32 = Color32::from_rgb(0xD9, 0x8A, 0x3D);
pub const GOLD_LIGHT: Color32 = Color32::from_rgb(0xF6, 0xCE, 0x92);
pub const ON_GOLD: Color32 = Color32::from_rgb(0x13, 0x15, 0x19);

/// rgba(233,184,114,a) as a premultiplied egui color.
pub fn gold_a(alpha: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(0xE9, 0xB8, 0x72, (alpha.clamp(0.0, 1.0) * 255.0) as u8)
}
pub fn gold_soft() -> Color32 {
    gold_a(0.12)
}
pub fn gold_glow() -> Color32 {
    gold_a(0.28)
}

// ---- Semantic -----------------------------------------------------------------------
pub const OK: Color32 = Color32::from_rgb(0x4C, 0xC3, 0x8A);
pub const WARN: Color32 = Color32::from_rgb(0xE8, 0xB0, 0x4A);
pub const BAD: Color32 = Color32::from_rgb(0xE5, 0x60, 0x5A);
pub const INPUT_SPECTRUM: Color32 = Color32::from_rgb(0x7C, 0x85, 0x94);

// ---- Radii --------------------------------------------------------------------------
pub const R_SM: f32 = 8.0;
pub const R_CHIP: f32 = 10.0;
pub const R_CARD: f32 = 14.0;

// ---- Layout grid (base window 1000 x 680, zero scroll) ------------------------------
pub const BASE_W: f32 = 1000.0;
pub const BASE_H: f32 = 680.0;
pub const PAD: f32 = 16.0;
pub const GAP: f32 = 12.0;
pub const TOPBAR_H: f32 = 46.0;
pub const HERO_H: f32 = 84.0;
pub const CONTROLS_W: f32 = 284.0;
pub const PRESETS_H: f32 = 76.0;
pub const STATUSBAR_H: f32 = 30.0;

// ---- Motion (seconds) ---------------------------------------------------------------
pub const MOTION_FAST: f32 = 0.12;
pub const MOTION_SHEET: f32 = 0.24;

// ---- Typography ---------------------------------------------------------------------
pub const SEMIBOLD: &str = "studio-semibold";

pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn font_semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}
pub fn font_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// Linear blend between two colors (t = 0 -> a, 1 -> b), alpha-aware.
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(
        l(a.r(), b.r()),
        l(a.g(), b.g()),
        l(a.b(), b.b()),
        l(a.a(), b.a()),
    )
}

/// Multiply a color's alpha (premultiplied-safe).
pub fn fade(c: Color32, k: f32) -> Color32 {
    c.gamma_multiply(k.clamp(0.0, 1.0))
}

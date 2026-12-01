//! Loads Segoe UI Variable / Segoe UI from the Windows font folder at runtime (no font
//! embedded in the exe = smaller binary, no licensing issue). Falls back to egui's
//! default font when not found. Semibold goes into the `studio-semibold` family.

use std::sync::Arc;

use egui::{FontData, FontDefinitions, FontFamily};

use super::tokens::SEMIBOLD;

fn read_first(paths: &[&str]) -> Option<Vec<u8>> {
    paths.iter().find_map(|p| std::fs::read(p).ok())
}

pub fn install(ctx: &egui::Context) {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let f = |name: &str| format!("{windir}\\Fonts\\{name}");
    let (r1, r2, s1, s2) = (
        f("SegUIVar.ttf"),
        f("segoeui.ttf"),
        f("seguisb.ttf"),
        f("segoeuib.ttf"),
    );
    // Linux/dev fallbacks (only used when Segoe is absent, e.g. CI screenshots)
    let regular = read_first(&[
        &r2,
        &r1,
        "/usr/share/fonts/opentype/inter/Inter-Regular.otf",
    ]);
    let semibold = read_first(&[
        &s1,
        &s2,
        "/usr/share/fonts/opentype/inter/Inter-SemiBold.otf",
    ]);

    let mut defs = FontDefinitions::default();
    if let Some(bytes) = regular {
        defs.font_data.insert(
            "studio-regular".into(),
            Arc::new(FontData::from_owned(bytes)),
        );
        defs.families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "studio-regular".into());
    }
    let mut semi_family = Vec::new();
    if let Some(bytes) = semibold {
        defs.font_data.insert(
            "studio-semibold".into(),
            Arc::new(FontData::from_owned(bytes)),
        );
        semi_family.push("studio-semibold".to_owned());
    }
    // fall back to the proportional chain (covers symbols like "…")
    semi_family.extend(
        defs.families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default(),
    );
    defs.families
        .insert(FontFamily::Name(SEMIBOLD.into()), semi_family);
    ctx.set_fonts(defs);
}

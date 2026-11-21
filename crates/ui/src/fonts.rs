//! The three typefaces from the baseline, embedded (all SIL Open Font License; licences in
//! assets/fonts): Inter for UI text, Space Grotesk for headings, JetBrains Mono for numbers.

use eframe::egui::{self, FontData, FontDefinitions, FontFamily, FontId};
use std::sync::Arc;

pub const GROTESK: &str = "grotesk";
pub const GROTESK_MED: &str = "grotesk-medium";
pub const MONO: &str = "mono";
pub const INTER_SEMI: &str = "inter-semibold";

pub fn install(ctx: &egui::Context) {
    let mut f = FontDefinitions::default();
    let add = |f: &mut FontDefinitions, name: &str, bytes: &'static [u8]| {
        f.font_data
            .insert(name.into(), Arc::new(FontData::from_static(bytes)));
    };
    add(
        &mut f,
        "inter",
        include_bytes!("../../../assets/fonts/Inter-Regular.ttf"),
    );
    add(
        &mut f,
        INTER_SEMI,
        include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf"),
    );
    add(
        &mut f,
        GROTESK,
        include_bytes!("../../../assets/fonts/SpaceGrotesk-Bold.ttf"),
    );
    add(
        &mut f,
        GROTESK_MED,
        include_bytes!("../../../assets/fonts/SpaceGrotesk-Medium.ttf"),
    );
    add(
        &mut f,
        MONO,
        include_bytes!("../../../assets/fonts/JetBrainsMono-Bold.ttf"),
    );
    add(
        &mut f,
        "mono-medium",
        include_bytes!("../../../assets/fonts/JetBrainsMono-Medium.ttf"),
    );
    // Inter first for all proportional text; egui's defaults stay as fallbacks (symbols, emoji-free).
    f.families
        .get_mut(&FontFamily::Proportional)
        .unwrap()
        .insert(0, "inter".into());
    f.families
        .get_mut(&FontFamily::Monospace)
        .unwrap()
        .insert(0, "mono-medium".into());
    for (fam, data) in [
        (GROTESK, GROTESK),
        (GROTESK_MED, GROTESK_MED),
        (MONO, MONO),
        (INTER_SEMI, INTER_SEMI),
    ] {
        let mut v = vec![data.to_string()];
        v.extend(
            f.families[&FontFamily::Proportional]
                .iter()
                .skip(1)
                .cloned(),
        );
        f.families.insert(FontFamily::Name(fam.into()), v);
    }
    ctx.set_fonts(f);
}

pub fn ui(size: f32) -> FontId {
    FontId::proportional(size)
}
pub fn semi(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(INTER_SEMI.into()))
}
pub fn heading(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(GROTESK.into()))
}
pub fn heading_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(GROTESK_MED.into()))
}
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(MONO.into()))
}
pub fn mono_medium(size: f32) -> FontId {
    FontId::monospace(size)
}

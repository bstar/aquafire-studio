//! The typefaces, embedded (all SIL Open Font License; licences in assets/fonts): Roboto
//! Condensed for text and Share Tech Mono for numbers, everywhere.

use eframe::egui::{self, FontData, FontDefinitions, FontFamily, FontId};
use std::sync::Arc;

pub const RC: &str = "rc";
pub const RC_MED: &str = "rc-medium";
pub const RC_BOLD: &str = "rc-bold";
pub const STM: &str = "stm";

pub fn install(ctx: &egui::Context) {
    let mut f = FontDefinitions::default();
    let add = |f: &mut FontDefinitions, name: &str, bytes: &'static [u8]| {
        f.font_data
            .insert(name.into(), Arc::new(FontData::from_static(bytes)));
    };
    add(&mut f, RC, include_bytes!("../../../assets/fonts/RobotoCondensed-Regular.ttf"));
    add(&mut f, RC_MED, include_bytes!("../../../assets/fonts/RobotoCondensed-Medium.ttf"));
    add(&mut f, RC_BOLD, include_bytes!("../../../assets/fonts/RobotoCondensed-Bold.ttf"));
    add(&mut f, STM, include_bytes!("../../../assets/fonts/ShareTechMono-Regular.ttf"));
    // Symbols only (▾ ▸ ✓ ✗ ★ ← …): the two faces above have none of them.
    add(&mut f, "sym_a", include_bytes!("../../../assets/fonts/JetBrainsMono-Medium.ttf"));
    add(&mut f, "sym_b", include_bytes!("../../../assets/fonts/Inter-Regular.ttf"));
    // Behind every face: those two, then egui's own text, emoji and mono fonts.
    let mut fallback: Vec<String> = vec!["sym_a".into(), "sym_b".into()];
    fallback.extend(f.families[&FontFamily::Proportional].clone());
    for m in f.families[&FontFamily::Monospace].clone() {
        if !fallback.contains(&m) {
            fallback.push(m);
        }
    }
    let mut prop = vec![RC.to_string()];
    prop.extend(fallback.iter().cloned());
    f.families.insert(FontFamily::Proportional, prop);
    // Numbers fall back to the text face before egui's own mono, so "·" and "–" match.
    let mono = f.families.get_mut(&FontFamily::Monospace).unwrap();
    mono.insert(0, "sym_b".into());
    mono.insert(0, "sym_a".into());
    mono.insert(0, RC.into());
    mono.insert(0, STM.into());
    for fam in [RC_MED, RC_BOLD] {
        let mut v = vec![fam.to_string()];
        v.extend(fallback.iter().cloned());
        f.families.insert(FontFamily::Name(fam.into()), v);
    }
    ctx.set_fonts(f);
}

fn named(size: f32, fam: &str) -> FontId {
    FontId::new(size, FontFamily::Name(fam.into()))
}

pub fn ui(size: f32) -> FontId {
    FontId::proportional(size)
}
/// Buttons and names (500).
pub fn semi(size: f32) -> FontId {
    named(size, RC_MED)
}
/// Titles and captions (700).
pub fn heading(size: f32) -> FontId {
    named(size, RC_BOLD)
}
/// Numbers.
pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}
pub fn mono_medium(size: f32) -> FontId {
    FontId::monospace(size)
}
/// The bold text face (captions on controls).
pub fn bold(size: f32) -> FontId {
    named(size, RC_BOLD)
}

//! Colour tokens (docs/design/BASELINE.md › Styling). There is one look, so one palette: `FL`.
//! The plugins (the Tone workbench and the Kit view) keep the colours they were designed in,
//! `PLUGIN`, whatever the app around them looks like.

use eframe::egui::Color32;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    /// The lanes.
    pub bg: Color32,
    /// Card (window) bodies.
    pub panel: Color32,
    /// A plain raised face.
    pub raised: Color32,
    /// Every 1 px border.
    pub line: Color32,
    pub text: Color32,
    pub bright: Color32,
    pub dim: Color32,
    /// On, selected, loop, playhead.
    pub accent: Color32,
    pub rec: Color32,
    pub ok: Color32,
    pub blue: Color32,
    pub mag: Color32,
    pub cyan: Color32,
    pub orange: Color32,
    /// Toolbar and status bar.
    pub tb: Color32,
    /// Window background, the track-header row, the ruler, the right-hand column.
    pub col: Color32,
    /// Behind the section cards.
    pub map: Color32,
    /// Recessed groups of buttons.
    pub well: Color32,
    /// Text fields, slider troughs, a held-in button's face.
    pub inp: Color32,
    /// Dark readouts, and the text in them.
    pub lcd: Color32,
    pub lt: Color32,
    /// Text on a coloured or lit face.
    pub ink: Color32,
    /// A raised face, top to bottom.
    pub b1: Color32,
    pub b2: Color32,
    /// A control's dark face (buttons, knob bodies), top to bottom, and the darker ground
    /// under it (a held-in button, a knob's ring, troughs).
    pub c1: Color32,
    pub c2: Color32,
    pub c0: Color32,
    /// A lit step button, top to bottom.
    pub l1: Color32,
    pub l2: Color32,
    /// The bottom of a window's title strip.
    pub wt: Color32,
    /// An unlit LED or meter segment.
    pub lo: Color32,
    pub cream: Color32,
    pub tan: Color32,
    pub sage: Color32,
    pub rose: Color32,
    pub pink: Color32,
    pub amber: Color32,
}

pub const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// The app's one look.
pub const FL: Theme = Theme {
    bg: rgb(0x2f3d46),
    panel: rgb(0x515b61),
    raised: rgb(0x667076),
    line: rgb(0x262d31),
    text: rgb(0xeef1f3),
    bright: rgb(0xffffff),
    dim: rgb(0xd0d7db),
    accent: rgb(0xff9d3c),
    rec: rgb(0xff5b4f),
    ok: rgb(0x9be552),
    blue: rgb(0x6f9be0),
    mag: rgb(0xa98be0),
    cyan: rgb(0x6fd0c0),
    orange: rgb(0xd0796c),
    tb: rgb(0x5d666c),
    col: rgb(0x3f484e),
    map: rgb(0x36414a),
    well: rgb(0x3a4349),
    inp: rgb(0x2c3338),
    lcd: rgb(0x222a2e),
    lt: rgb(0xe3e8d6),
    ink: rgb(0x14181a),
    b1: rgb(0x727d84),
    b2: rgb(0x5a656c),
    c1: rgb(0x3d4249),
    c2: rgb(0x2d3137),
    c0: rgb(0x1d2024),
    l1: rgb(0xf2f5f6),
    l2: rgb(0xb4bec4),
    wt: rgb(0x434c52),
    lo: rgb(0x1f2529),
    cream: rgb(0xe0d3a0),
    tan: rgb(0xc9b98a),
    sage: rgb(0x9fb7a8),
    rose: rgb(0xe58f80),
    pink: rgb(0xe58fb0),
    amber: rgb(0xf0a25a),
};

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

#[cfg(test)]
fn luminance(c: Color32) -> f32 {
    let f = |v: u8| {
        let s = v as f32 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
}

#[cfg(test)]
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_readable_on_every_surface() {
        let t = FL;
        for (name, surface) in [("lanes", t.bg), ("window", t.panel), ("column", t.col), ("toolbar", t.tb), ("button", t.c1), ("well", t.well)] {
            assert!(contrast(t.text, surface) >= 4.5, "text on {name}: {:.2}", contrast(t.text, surface));
            assert!(contrast(t.dim, surface) >= 3.0, "dim on {name}: {:.2}", contrast(t.dim, surface));
        }
        assert!(contrast(t.lt, t.lcd) >= 7.0);
        for (name, face) in [("orange", t.accent), ("green", t.ok), ("red", t.rec), ("lit", t.l2)] {
            assert!(contrast(t.ink, face) >= 4.5, "ink on {name}: {:.2}", contrast(t.ink, face));
        }
        assert!(contrast(t.accent, t.c0) >= 4.5, "orange label on a held-in button");
    }
}

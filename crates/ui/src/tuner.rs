//! The tuner (BASELINE › Tuner): a panel under the title bar showing the note the guitar input
//! is playing and how far off it is. Only drawing lives here; the app feeds it readings.

use crate::fonts;
use crate::theme::{self, Theme};
use crate::widgets;
use eframe::egui::{self, Align2, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use aquafire_studio_devices::tuner::Reading;

pub const W: f32 = 520.0;
/// Within this many cents is in tune.
pub const IN_TUNE: f32 = 3.0;

pub struct View<'a> {
    pub t: &'a Theme,
    pub reading: Option<Reading>,
    /// The guitar input's name, or None when there is none.
    pub input: Option<&'a str>,
    /// The open strings, low to high (MIDI numbers).
    pub strings: &'a [u8],
}

/// Draws the panel with its top centre at `top`. True when Close was clicked.
pub fn show(ctx: &egui::Context, top: Pos2, v: &View) -> bool {
    let t = v.t;
    let mut close = false;
    egui::Area::new(egui::Id::unique("tuner_panel")).order(egui::Order::Foreground).fixed_pos(Pos2::new((top.x - W / 2.0).max(8.0), top.y)).show(ctx, |ui| {
        ui.set_width(W);
        widgets::card(ui, t, |ui| {
            ui.horizontal(|ui| {
                widgets::card_title(ui, t, "Tuner");
                ui.label(egui::RichText::new(if v.input.is_some() { "A = 440 Hz" } else { "no guitar input" }).font(fonts::mono(11.0)).color(t.dim));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::pill_sized(ui, t, "Close (U)", false, 26.0).clicked() {
                        close = true;
                    }
                });
            });
            let r = v.reading;
            let good = r.is_some_and(|r| r.cents.abs() <= IN_TUNE);
            let ink = if good { t.ok } else if r.is_some() { t.bright } else { theme::mix(t.panel, t.dim, 0.6) };

            // The note.
            let (note, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 104.0), Sense::hover());
            let p = ui.painter();
            match r {
                Some(r) => {
                    let g = p.layout_no_wrap(r.name().to_string(), fonts::heading(88.0), ink);
                    let at = Pos2::new(note.center().x - g.size().x / 2.0, note.center().y - g.size().y / 2.0);
                    let right = at.x + g.size().x;
                    p.galley(at, g, ink);
                    p.text(Pos2::new(right + 6.0, note.bottom() - 26.0), Align2::LEFT_CENTER, r.octave().to_string(), fonts::mono_medium(20.0), t.dim);
                    // Which way to turn the peg.
                    let (flat, sharp) = (r.cents < -IN_TUNE, r.cents > IN_TUNE);
                    p.text(Pos2::new(note.left() + 40.0, note.center().y), Align2::CENTER_CENTER, "FLAT", fonts::semi(13.0), if flat { t.orange } else { theme::mix(t.panel, t.dim, 0.35) });
                    p.text(Pos2::new(note.right() - 40.0, note.center().y), Align2::CENTER_CENTER, "SHARP", fonts::semi(13.0), if sharp { t.orange } else { theme::mix(t.panel, t.dim, 0.35) });
                }
                None => {
                    p.text(note.center(), Align2::CENTER_CENTER, if v.input.is_some() { "Play a string" } else { "No guitar input" }, fonts::heading(26.0), ink);
                }
            }

            // The cents strip: −50 … +50, the middle is in tune.
            let (strip, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.0), Sense::hover());
            let p = ui.painter();
            let x_of = |c: f32| strip.left() + 10.0 + (c + 50.0) / 100.0 * (strip.width() - 20.0);
            let mid = strip.top() + 20.0;
            p.rect_filled(Rect::from_min_max(Pos2::new(strip.left(), strip.top() + 4.0), Pos2::new(strip.right(), strip.top() + 36.0)), CornerRadius::same(4), t.lcd);
            p.rect_filled(Rect::from_min_max(Pos2::new(x_of(-IN_TUNE), strip.top() + 4.0), Pos2::new(x_of(IN_TUNE), strip.top() + 36.0)), CornerRadius::ZERO, theme::mix(t.lcd, t.ok, if good { 0.55 } else { 0.22 }));
            for c in (-50..=50).step_by(10) {
                let h = if c % 50 == 0 { 12.0 } else { 7.0 };
                p.line_segment([Pos2::new(x_of(c as f32), mid - h), Pos2::new(x_of(c as f32), mid + h)], Stroke::new(1.0, theme::mix(t.lcd, t.text, 0.35)));
            }
            if let Some(r) = r {
                let x = x_of(r.cents.clamp(-50.0, 50.0));
                p.rect_filled(Rect::from_center_size(Pos2::new(x, mid), Vec2::new(6.0, 32.0)), CornerRadius::same(3), if good { t.ok } else { t.orange });
            }
            p.rect_stroke(Rect::from_min_max(Pos2::new(strip.left(), strip.top() + 4.0), Pos2::new(strip.right(), strip.top() + 36.0)), CornerRadius::same(6), Stroke::new(1.0, t.line), StrokeKind::Inside);

            // In words, and the pitch.
            let words = match r {
                Some(r) if good => format!("In tune · {:.1} Hz", r.hz),
                Some(r) if r.cents < 0.0 => format!("{:.0} cents flat: tune up · {:.1} Hz", -r.cents, r.hz),
                Some(r) => format!("{:.0} cents sharp: tune down · {:.1} Hz", r.cents, r.hz),
                None => "Pluck one open string and let it ring.".into(),
            };
            ui.vertical_centered(|ui| ui.label(egui::RichText::new(words).font(fonts::mono_medium(13.0)).color(if good { t.ok } else { t.text })));
            ui.add_space(6.0);

            // The strings, low to high: the one nearest what is playing is lit.
            let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
            let p = ui.painter();
            let near = r.and_then(|r| v.strings.iter().enumerate().min_by_key(|(_, s)| (**s as i32 * 100 - (r.midi as i32 * 100 + r.cents as i32)).abs()).filter(|(_, s)| (**s as i32 - r.midi as i32).abs() <= 3).map(|(i, _)| i));
            let n = v.strings.len().max(1) as f32;
            let w = (row.width() - (n - 1.0) * 8.0) / n;
            for (i, s) in v.strings.iter().enumerate() {
                let cell = Rect::from_min_size(Pos2::new(row.left() + i as f32 * (w + 8.0), row.top()), Vec2::new(w, 34.0));
                let on = near == Some(i);
                let exact = on && r.is_some_and(|r| r.midi == *s);
                p.rect_filled(cell, CornerRadius::same(6), if on { theme::mix(t.panel, if exact && good { t.ok } else { t.accent }, 0.5) } else { t.raised });
                let name = Reading { hz: 0.0, midi: *s, cents: 0.0 };
                p.text(cell.center(), Align2::CENTER_CENTER, format!("{}{}", name.name(), name.octave()), fonts::mono_medium(14.0), if on { t.bright } else { t.dim });
            }
        });
    });
    close
}

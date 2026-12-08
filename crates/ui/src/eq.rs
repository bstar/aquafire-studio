//! The inspector's EQ card (BASELINE › Inspector › EQ card): a track's parametric EQ, drawn
//! as its curve with a point per band to drag.

use crate::fonts;
use crate::theme::Theme;
use crate::tone::knob;
use crate::widgets::{self, card};
use eframe::egui::{self, Color32, Pos2, RichText, Sense, Stroke, Ui, Vec2};
use aquafire_studio_devices::dsp;
use aquafire_studio_engine::Command;
use aquafire_studio_model::eq::{EQ_MAX_DB, EQ_MAX_HZ, EQ_MAX_Q, EQ_MIN_HZ, EQ_MIN_Q, MAX_BANDS};
use aquafire_studio_model::{BandKind, Eq, EqBand, Track};

/// What the card remembers while one track is shown.
#[derive(Default)]
pub struct State {
    track: Option<u32>,
    /// The band whose controls show (0-based).
    sel: usize,
    /// The band being dragged in the graph.
    drag: Option<usize>,
    /// The most bands this EQ holds; 0: a track's ([`MAX_BANDS`]).
    pub max_bands: usize,
}

impl State {
    fn max(&self) -> usize {
        if self.max_bands == 0 { MAX_BANDS } else { self.max_bands }
    }
}

const GRAPH_H: f32 = 150.0;
const GRID_HZ: [f32; 10] = [20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0, 20_000.0];

pub(crate) fn set(track: &str) -> Command {
    Command::SetEq { track: track.to_string(), on: None, gain_db: None, bands: None, band: None, kind: None, hz: None, db: None, q: None, band_on: None, remove: false, clear: false }
}

fn hz_text(hz: f32) -> String {
    if hz >= 10_000.0 {
        format!("{:.1} kHz", hz / 1000.0)
    } else if hz >= 1000.0 {
        format!("{:.2} kHz", hz / 1000.0)
    } else {
        format!("{hz:.0} Hz")
    }
}

/// The curve of `eq` at `hz`, in dB.
fn curve_db(coefs: &[dsp::Coefs], sr: f32, hz: f32) -> f32 {
    coefs.iter().map(|c| c.response_db(sr, hz)).sum()
}

pub fn card_ui(ui: &mut Ui, t: &Theme, tr: &Track, color: Color32, sample_rate: u32, st: &mut State) -> Vec<Command> {
    card_for(ui, t, &tr.eq, &tr.name, tr.id, "EQ", "Heard as you move it while the song plays.", color, sample_rate, st)
}

/// The EQ card for any EQ: `name` is what `set_eq` calls it (a track, or "master"), `key`
/// tells one from another, `heard` ends the hint under the graph.
#[allow(clippy::too_many_arguments)]
pub fn card_for(ui: &mut Ui, t: &Theme, eq: &Eq, name: &str, key: u32, title: &str, heard: &str, color: Color32, sample_rate: u32, st: &mut State) -> Vec<Command> {
    if st.track != Some(key) {
        *st = State { track: Some(key), ..State::default() };
    }
    let mut out = Vec::new();
    card(ui, t, |ui| {
        ui.horizontal(|ui| {
            widgets::card_fold(ui, t, title, true);
            ui.label(RichText::new(eq.summary()).font(fonts::ui(12.0)).color(t.dim));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !eq.is_unset() {
                    if widgets::fl_button(ui, t, "Flat", None, crate::fl::Face::Up, 22.0).on_hover_text("Remove every band and put the level back at 0 (undo brings them back)").clicked() {
                        let mut c = set(name);
                        if let Command::SetEq { clear, .. } = &mut c {
                            *clear = true;
                        }
                        out.push(c);
                    }
                    if widgets::fl_button(ui, t, "On", Some(eq.on), if eq.on { crate::fl::Face::On } else { crate::fl::Face::Up }, 22.0).on_hover_text("Hear it with or without this EQ").clicked() {
                        let mut c = set(name);
                        if let Command::SetEq { on, .. } = &mut c {
                            *on = Some(!eq.on);
                        }
                        out.push(c);
                    }
                }
            });
        });
        if widgets::folded(ui) {
            return;
        }
        editor(ui, t, eq, name, heard, color, sample_rate, st, &mut out);
    });
    out
}

/// The EQ itself, for a card or anywhere else: the graph, the bands and the picked band's
/// controls. What it asks for is `set_eq` commands on `name`.
#[allow(clippy::too_many_arguments)]
pub fn editor(ui: &mut Ui, t: &Theme, eq: &Eq, name: &str, heard: &str, color: Color32, sample_rate: u32, st: &mut State, out: &mut Vec<Command>) {
    let name = name.to_string();
    st.sel = st.sel.min(eq.bands.len().saturating_sub(1));
    {
        graph(ui, t, eq, &name, color, sample_rate as f32, st, out);
        if let Some(v) = level(ui, t, eq.gain_db, if eq.on { color } else { t.dim }) {
            let mut c = set(&name);
            if let Command::SetEq { gain_db, .. } = &mut c {
                *gain_db = Some(v);
            }
            out.push(c);
        }
        // The bands, and the one picked.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for i in 0..eq.bands.len() {
                let on = i == st.sel;
                if widgets::fl_button(ui, t, &(i + 1).to_string(), Some(eq.bands[i].on), if on { crate::fl::Face::On } else { crate::fl::Face::Up }, 22.0).on_hover_text(band_text(&eq.bands[i])).clicked() {
                    st.sel = i;
                }
            }
            if eq.bands.len() < st.max() && widgets::fl_button(ui, t, "+ Band", None, crate::fl::Face::Up, 22.0).on_hover_text("Add a band (or double-click in the graph)").clicked() {
                // A new band lands where there is room: between the ones there are.
                let hz = [1000.0, 250.0, 4000.0, 100.0, 8000.0, 500.0, 2000.0, 60.0][eq.bands.len() % 8];
                out.push(add(&name, eq.bands.len(), BandKind::Bell, hz, 0.0));
                st.sel = eq.bands.len();
            }
        });
        let Some(b) = eq.bands.get(st.sel).copied() else {
            ui.label(RichText::new("No bands yet: double-click in the graph where you want one, then drag it.").font(fonts::ui(12.0)).color(t.dim));
            return;
        };
        let n = st.sel + 1;
        let one = |f: &dyn Fn(&mut Command)| {
            let mut c = set(&name);
            if let Command::SetEq { band, .. } = &mut c {
                *band = Some(n);
            }
            f(&mut c);
            c
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for k in BandKind::ALL {
                let on = b.kind == k;
                if widgets::fl_button(ui, t, k.label(), None, if on { crate::fl::Face::On } else { crate::fl::Face::Up }, 22.0).clicked() && !on {
                    out.push(one(&|c| {
                        if let Command::SetEq { kind, .. } = c {
                            *kind = Some(format!("{k:?}"));
                        }
                    }));
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let (lo, hi) = (EQ_MIN_HZ.ln(), EQ_MAX_HZ.ln());
            if let Some(v) = knob(ui, t, "Freq", b.hz.ln(), lo, hi, 1000f32.ln(), &hz_text(b.hz), color) {
                out.push(one(&|c| {
                    if let Command::SetEq { hz, .. } = c {
                        *hz = Some(v.exp());
                    }
                }));
            }
            if b.kind.has_gain()
                && let Some(v) = knob(ui, t, "Gain", b.db, -EQ_MAX_DB, EQ_MAX_DB, 0.0, &format!("{:+.1} dB", b.db), color)
            {
                out.push(one(&|c| {
                    if let Command::SetEq { db, .. } = c {
                        *db = Some(v);
                    }
                }));
            }
            let label = if matches!(b.kind, BandKind::Bell | BandKind::Notch) { "Width (Q)" } else { "Slope (Q)" };
            if let Some(v) = knob(ui, t, label, b.q.ln(), EQ_MIN_Q.ln(), EQ_MAX_Q.ln(), if matches!(b.kind, BandKind::Bell | BandKind::Notch) { 0.0 } else { 0.707f32.ln() }, &format!("{:.2}", b.q), color) {
                out.push(one(&|c| {
                    if let Command::SetEq { q, .. } = c {
                        *q = Some(v.exp());
                    }
                }));
            }
            ui.vertical(|ui| {
                ui.add_space(22.0);
                if widgets::fl_button(ui, t, "Band on", Some(b.on), if b.on { crate::fl::Face::On } else { crate::fl::Face::Up }, 24.0).on_hover_text("Hear it with or without this band").clicked() {
                    out.push(one(&|c| {
                        if let Command::SetEq { band_on, .. } = c {
                            *band_on = Some(!b.on);
                        }
                    }));
                }
                if widgets::fl_button(ui, t, "Remove", None, crate::fl::Face::Up, 24.0).clicked() {
                    out.push(one(&|c| {
                        if let Command::SetEq { remove, .. } = c {
                            *remove = true;
                        }
                    }));
                }
            });
        });
        ui.label(RichText::new(format!("Drag a point (up and down is gain; on a cut or notch, its Q) · wheel on it for width · double-click adds · right-click removes. {heard}")).font(fonts::ui(11.0)).color(t.dim));
    }
}

fn band_text(b: &EqBand) -> String {
    let db = if b.kind.has_gain() { format!(" {:+.1} dB", b.db) } else { String::new() };
    format!("{} · {}{db} · Q {:.2}{}", b.kind.label(), hz_text(b.hz), b.q, if b.on { "" } else { " · off" })
}

/// The EQ's level out: a slider from −24 to +24 dB with 0 in the middle. Drag it, wheel
/// over it for tenths, double-click for 0.
fn level(ui: &mut Ui, t: &Theme, db: f32, color: Color32) -> Option<f32> {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::click_and_drag());
    let resp = resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal).on_hover_text("The level out of the EQ: slide it down to take back what the boosts added. Double-click for 0 dB.");
    let p = ui.painter_at(rect);
    p.text(Pos2::new(rect.left(), rect.center().y), egui::Align2::LEFT_CENTER, "LEVEL", fonts::semi(10.0), t.dim);
    p.text(Pos2::new(rect.right(), rect.center().y), egui::Align2::RIGHT_CENTER, format!("{db:+.1} dB"), fonts::mono(11.0), if db.abs() >= 0.05 { t.bright } else { t.dim });
    let row = egui::Rect::from_min_max(Pos2::new(rect.left() + 48.0, rect.top()), Pos2::new(rect.right() - 68.0, rect.bottom()));
    let pos = (db + EQ_MAX_DB) / (2.0 * EQ_MAX_DB);
    crate::fl::slider(&p, t, row, 0.5, pos.clamp(0.0, 1.0), color, 4.0, Vec2::new(10.0, 16.0));
    let mut to = None;
    if resp.double_clicked() {
        to = Some(0.0);
    } else if let (Some(m), true) = (resp.interact_pointer_pos(), resp.dragged() || resp.drag_started()) {
        let v = (((m.x - row.left()) / row.width()).clamp(0.0, 1.0) * 2.0 - 1.0) * EQ_MAX_DB;
        // It catches at 0.
        to = Some(if v.abs() < 0.4 { 0.0 } else { (v * 10.0).round() / 10.0 });
    } else if resp.hovered() {
        let dy = ui.input(|i| i.smooth_scroll_delta.y);
        if dy != 0.0 {
            ui.input_mut(|i| i.smooth_scroll_delta.y = 0.0);
            to = Some(((db + dy.signum() * 0.1) * 10.0).round() / 10.0);
        }
    }
    to.map(|v| v.clamp(-EQ_MAX_DB, EQ_MAX_DB)).filter(|v| (v - db).abs() > 0.01)
}

/// Where a cut's or a notch's point stands, in dB, for its Q: a cut's is the height of its
/// curve at the corner (−3 dB at the usual slope, a bump above 0), a notch's is 0 at Q 1.
fn q_db(b: &EqBand) -> f32 {
    (20.0 * b.q.max(EQ_MIN_Q).log10()).clamp(-EQ_MAX_DB, EQ_MAX_DB)
}

/// The Q that puts such a point at `db`.
fn q_at(db: f32) -> f32 {
    10f32.powf(db / 20.0).clamp(EQ_MIN_Q, EQ_MAX_Q)
}

/// The command that adds band number `at + 1`.
fn add(track: &str, at: usize, k: BandKind, f: f32, gain: f32) -> Command {
    let mut c = set(track);
    if let Command::SetEq { band, kind, hz, db, .. } = &mut c {
        (*band, *kind, *hz, *db) = (Some(at + 1), Some(format!("{k:?}")), Some(f), Some(gain));
    }
    c
}

#[allow(clippy::too_many_arguments)]
fn graph(ui: &mut Ui, t: &Theme, eq: &Eq, name: &str, color: Color32, sr: f32, st: &mut State, out: &mut Vec<Command>) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), GRAPH_H), Sense::click_and_drag());
    let p = ui.painter_at(rect);
    crate::fl::well_at(&p, t, rect);
    let inner = rect.shrink2(Vec2::new(6.0, 8.0));
    let (lo, hi) = (EQ_MIN_HZ.ln(), EQ_MAX_HZ.ln());
    let x_of = |hz: f32| inner.left() + (hz.ln() - lo) / (hi - lo) * inner.width();
    let y_of = |db: f32| inner.center().y - db / EQ_MAX_DB * inner.height() / 2.0;
    let hz_at = |x: f32| (lo + (x - inner.left()) / inner.width() * (hi - lo)).exp().clamp(EQ_MIN_HZ, EQ_MAX_HZ);
    let db_at = |y: f32| ((inner.center().y - y) / (inner.height() / 2.0) * EQ_MAX_DB).clamp(-EQ_MAX_DB, EQ_MAX_DB);
    // The grid: decades and their 2s and 5s, 0 and ±12 dB.
    let faint = t.line.gamma_multiply(0.5);
    for hz in GRID_HZ {
        let main = hz == 100.0 || hz == 1000.0 || hz == 10_000.0;
        p.line_segment([Pos2::new(x_of(hz), inner.top()), Pos2::new(x_of(hz), inner.bottom())], Stroke::new(1.0, if main { t.line } else { faint }));
        if main {
            let text = if hz >= 1000.0 { format!("{}k", hz as u32 / 1000) } else { format!("{}", hz as u32) };
            p.text(Pos2::new(x_of(hz) + 3.0, inner.bottom()), egui::Align2::LEFT_BOTTOM, text, fonts::mono(9.0), t.dim);
        }
    }
    for db in [-12.0, 0.0, 12.0f32] {
        p.line_segment([Pos2::new(inner.left(), y_of(db)), Pos2::new(inner.right(), y_of(db))], Stroke::new(1.0, if db == 0.0 { t.line } else { faint }));
        if db != 0.0 {
            p.text(Pos2::new(inner.left() + 2.0, y_of(db) - 1.0), egui::Align2::LEFT_BOTTOM, format!("{db:+.0}"), fonts::mono(9.0), t.dim);
        }
    }
    // The curve: what the bands that are on add up to (dimmed while the EQ is off).
    let shown = Eq { on: true, bands: eq.bands.clone(), gain_db: eq.gain_db };
    let coefs = dsp::eq_coefs(&shown, sr);
    let ink = if eq.on { color } else { t.dim };
    let steps = inner.width().max(2.0) as usize / 2;
    let pts: Vec<Pos2> = (0..=steps)
        .map(|i| {
            let x = inner.left() + inner.width() * i as f32 / steps as f32;
            Pos2::new(x, y_of(curve_db(&coefs, sr, hz_at(x)).clamp(-EQ_MAX_DB * 1.1, EQ_MAX_DB * 1.1)))
        })
        .collect();
    let zero = y_of(0.0);
    for w in pts.windows(2) {
        p.add(egui::Shape::convex_polygon(vec![w[0], w[1], Pos2::new(w[1].x, zero), Pos2::new(w[0].x, zero)], ink.gamma_multiply(0.12), Stroke::NONE));
    }
    p.add(egui::Shape::line(pts, Stroke::new(2.0, ink)));
    // A point per band: at its gain for a bell or shelf; a cut's sits on the curve at its
    // corner and a notch's by its width, so up and down is their Q.
    let node = |b: &EqBand| Pos2::new(x_of(b.hz), y_of(if b.kind.has_gain() { b.db } else { q_db(b) }));
    let pointer = resp.hover_pos().or_else(|| resp.interact_pointer_pos());
    let near = pointer.and_then(|m| eq.bands.iter().enumerate().map(|(i, b)| (i, node(b).distance(m))).filter(|(_, d)| *d < 14.0).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i));
    for (i, b) in eq.bands.iter().enumerate() {
        let c = node(b);
        let on = b.on && eq.on;
        let hot = st.drag == Some(i) || (st.drag.is_none() && near == Some(i));
        let fill = if i == st.sel { if on { color } else { t.dim } } else { t.well };
        p.circle(c, if hot { 9.0 } else { 8.0 }, fill, Stroke::new(1.5, if on { color } else { t.dim }));
        p.text(c, egui::Align2::CENTER_CENTER, (i + 1).to_string(), fonts::semi(10.0), if i == st.sel { t.ink } else if on { t.bright } else { t.dim });
    }
    // The mouse.
    if resp.drag_started() {
        st.drag = near;
        if let Some(i) = near {
            st.sel = i;
        }
    }
    if let (Some(i), Some(m), true) = (st.drag, resp.interact_pointer_pos(), resp.dragged())
        && let Some(b) = eq.bands.get(i)
    {
        let (f, g) = (hz_at(m.x), db_at(m.y));
        let nq = q_at(g);
        let moved = if b.kind.has_gain() { (g - b.db).abs() > 0.05 } else { (nq / b.q - 1.0).abs() > 0.01 };
        if (f / b.hz - 1.0).abs() > 0.002 || moved {
            let mut c = set(name);
            if let Command::SetEq { band, hz, db, q, .. } = &mut c {
                (*band, *hz) = (Some(i + 1), Some(f));
                *db = b.kind.has_gain().then_some(g);
                *q = (!b.kind.has_gain()).then_some(nq);
            }
            out.push(c);
        }
    }
    if resp.drag_stopped() {
        st.drag = None;
    }
    if resp.clicked()
        && let Some(i) = near
    {
        st.sel = i;
    }
    if resp.double_clicked()
        && near.is_none()
        && eq.bands.len() < st.max()
        && let Some(m) = resp.interact_pointer_pos()
    {
        // Far left or right makes a cut; the rest a bell at the gain pointed at.
        let f = hz_at(m.x);
        let (k, g) = if f < 50.0 { (BandKind::LowCut, 0.0) } else if f > 14_000.0 { (BandKind::HighCut, 0.0) } else { (BandKind::Bell, db_at(m.y)) };
        out.push(add(name, eq.bands.len(), k, f, g));
        st.sel = eq.bands.len();
    }
    if resp.secondary_clicked()
        && let Some(i) = near
    {
        let mut c = set(name);
        if let Command::SetEq { band, remove, .. } = &mut c {
            (*band, *remove) = (Some(i + 1), true);
        }
        out.push(c);
    }
    // The wheel on a point is its width; the card does not scroll under it.
    if let Some(i) = near.filter(|_| resp.hovered())
        && let Some(b) = eq.bands.get(i)
    {
        let dy = ui.input(|i| i.smooth_scroll_delta.y);
        if dy != 0.0 {
            ui.input_mut(|i| i.smooth_scroll_delta.y = 0.0);
            let q = (b.q * (-dy * 0.004).exp()).clamp(EQ_MIN_Q, EQ_MAX_Q);
            if (q - b.q).abs() > 0.001 {
                let mut c = set(name);
                if let Command::SetEq { band, q: cq, .. } = &mut c {
                    (*band, *cq) = (Some(i + 1), Some(q));
                }
                out.push(c);
                st.sel = i;
            }
        }
        resp.clone().on_hover_text(band_text(b));
    }
}

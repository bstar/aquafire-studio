//! The Tone mode (docs/design/BASELINE.md › Tone mode; mockup `tone.dc.html`): the workbench
//! in the song area (tone header, the stacked signal chain, the selected block's editor, the
//! capture and IR library) and the Input card in the inspector.
//!
//! Every change is a tone command, so the assistant and the UI edit the same thing. Tone
//! settings save at once and are not undo steps.

use crate::fonts;
use crate::theme::{Theme, mix};
use crate::widgets;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, Margin, Pos2, Rect, RichText, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2,
};
use serde_json::json;
use starfire_devices::CaptureInfo;
use starfire_engine::Command;
use starfire_engine::tone::Library;
use starfire_model::tone::{CaptureLevel, Rig, Tone};
use std::path::{Path, PathBuf};

/// One block of the signal chain. `Io` is the IN/OUT ends (input and output level).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Block {
    Io,
    Gate,
    Comp,
    Boost,
    Phaser,
    Pedal,
    #[default]
    Amp,
    Eq,
    Cab,
    Echo,
    Room,
}

/// The chain's blocks in signal order (hotkeys 1–9, then 0).
pub const BLOCKS: [Block; 10] = [Block::Gate, Block::Comp, Block::Boost, Block::Phaser, Block::Pedal, Block::Amp, Block::Eq, Block::Cab, Block::Echo, Block::Room];

impl Block {
    /// The tone setting that switches this block on and off.
    pub fn on_path(self) -> Option<&'static str> {
        Some(match self {
            Block::Gate => "gate.on",
            Block::Comp => "compressor.on",
            Block::Boost => "boost.on",
            Block::Phaser => "phaser.on",
            Block::Pedal => "pedal.on",
            Block::Amp => "amp.on",
            Block::Eq => "eq.on",
            Block::Cab => "cab.on",
            Block::Echo => "delay.on",
            Block::Room => "reverb.on",
            Block::Io => return None,
        })
    }

    pub fn is_on(self, tone: &Tone) -> bool {
        match self {
            Block::Io => true,
            Block::Gate => tone.gate.on,
            Block::Comp => tone.compressor.on,
            Block::Boost => tone.boost.on,
            Block::Phaser => tone.phaser.on,
            Block::Pedal => tone.pedal.on && tone.pedal.model.is_some(),
            Block::Amp => tone.amp.on && tone.amp.model.is_some(),
            Block::Eq => tone.eq.on,
            Block::Cab => tone.cab.on && (tone.cab.ir.is_some() || tone.cab.ir_b.is_some()),
            Block::Echo => tone.delay.on,
            Block::Room => tone.reverb.on,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LibTab {
    #[default]
    Amps,
    Pedals,
    Cabs,
    Tone3000,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Naming {
    New,
    Duplicate,
    Rename,
}

/// What the Tone mode remembers between frames.
#[derive(Default)]
pub struct State {
    pub sel: Block,
    pub tab: LibTab,
    pub search: String,
    /// Library filters: high gain, crunch, clean, amp only, includes cab.
    pub filters: [bool; 5],
    /// Which cab slot the library loads into: 0 = A, 1 = B.
    pub cab_slot: usize,
    pub naming: Option<(Naming, String)>,
    pub t3k: crate::t3k::State,
    /// Library: show only starred captures / IRs.
    pub starred_only: bool,
}

pub enum Action {
    /// A quick command (runs on the UI thread).
    Run(Command),
    /// Loading a capture or IR (runs on a worker).
    Load(Command),
    Rescan,
    OpenFolder(PathBuf),
    T3k(crate::t3k::Action),
    /// Star or unstar a capture or IR (album-relative path as the library lists it).
    Star(String),
}

pub struct View<'a> {
    pub t: &'a Theme,
    pub tone: &'a Tone,
    pub amp: Option<&'a CaptureInfo>,
    pub pedal: Option<&'a CaptureInfo>,
    pub rig: &'a Rig,
    pub problems: &'a [String],
    pub library: Option<&'a Library>,
    pub album: &'a Path,
    pub busy: Option<&'a str>,
    /// The compressor's gain reduction now, dB (≥ 0).
    pub squash_db: f32,
    pub t3k: crate::t3k::View<'a>,
    /// Starred captures and IRs (album-relative paths).
    pub starred: &'a std::collections::BTreeSet<String>,
}

/// The phaser's colour: between the pedal's magenta and the compressor's blue.
fn phaser_col(t: &Theme) -> Color32 {
    mix(t.mag, t.blue, 0.5)
}

fn set(path: &str, v: serde_json::Value) -> Action {
    Action::Run(Command::SetTone { path: path.into(), value: v })
}

fn num(x: f32) -> serde_json::Value {
    json!((x as f64 * 100.0).round() / 100.0)
}

/// "+2.0 dB" / "−2.0 dB" (a real minus sign).
pub fn db(x: f32) -> String {
    let s = format!("{x:+.1} dB");
    s.replace('-', "−")
}

fn db0(x: f32) -> String {
    format!("{x:+.0}").replace('-', "−")
}

fn hz(x: f32) -> String {
    if x >= 1000.0 { format!("{:.1} kHz", x / 1000.0).replace(".0 kHz", " kHz") } else { format!("{x:.0} Hz") }
}

fn pct(x: f32) -> String {
    format!("{:.0}%", x * 100.0)
}

fn stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

const ECHO_TIMES: [(&str, f64); 6] = [("1/4", 1.0), ("1/8 dotted", 0.75), ("1/8", 0.5), ("1/4 dotted", 1.5), ("1/8 triplet", 1.0 / 3.0), ("1/16", 0.25)];

fn echo_name(beats: f64) -> String {
    ECHO_TIMES.iter().find(|(_, b)| (b - beats).abs() < 1e-3).map(|(n, _)| n.to_string()).unwrap_or_else(|| format!("{beats:.2} beats"))
}

fn level_name(l: CaptureLevel) -> &'static str {
    match l {
        CaptureLevel::Raw => "raw",
        CaptureLevel::Normalized => "normalized",
        CaptureLevel::Calibrated => "calibrated",
    }
}

/// A card like the inspector's (`panel`, radius 14) that doesn't join the inspector's layout.
fn panel<R>(ui: &mut Ui, t: &Theme, border: Color32, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(t.panel)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::symmetric(20, 18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 12.0;
            add(ui)
        })
        .inner
}

pub(crate) fn caps(ui: &mut Ui, text: &str, color: Color32) {
    ui.label(RichText::new(text).font(fonts::semi(11.0)).color(color).extra_letter_spacing(1.3));
}

pub(crate) fn dim(ui: &mut Ui, t: &Theme, text: &str) {
    ui.label(RichText::new(text).font(fonts::ui(12.0)).color(t.dim));
}

/// A knob (BASELINE › Styling › Knobs): a 270° arc, drag up/down to turn (Shift for fine
/// steps), double-click for the default. Returns the new value while it changes.
#[allow(clippy::too_many_arguments)]
pub fn knob(ui: &mut Ui, t: &Theme, label: &str, v: f32, lo: f32, hi: f32, default: f32, text: &str, color: Color32) -> Option<f32> {
    const S: f32 = 80.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(S.max(84.0), S + 38.0), Sense::click_and_drag());
    let resp = resp.on_hover_cursor(egui::CursorIcon::ResizeVertical).on_hover_text("Drag up or down · Shift for fine steps · double-click resets");
    let mut out = None;
    if resp.dragged() {
        let dy = resp.drag_delta().y;
        let fine = ui.input(|i| i.modifiers.shift);
        let step = (hi - lo) / if fine { 2000.0 } else { 220.0 };
        let nv = (v - dy * step).clamp(lo, hi);
        if (nv - v).abs() > f32::EPSILON {
            out = Some(nv);
        }
    }
    if resp.double_clicked() {
        out = Some(default);
    }
    let shown = out.unwrap_or(v);
    let frac = ((shown - lo) / (hi - lo)).clamp(0.0, 1.0);
    let c = Pos2::new(rect.center().x, rect.top() + S / 2.0);
    let r = S / 2.0 - 6.0;
    let arc = |a0: f32, a1: f32| -> Vec<Pos2> {
        let n = 40;
        (0..=n).map(|i| {
            let a = (a0 + (a1 - a0) * i as f32 / n as f32).to_radians();
            Pos2::new(c.x + r * a.cos(), c.y + r * a.sin())
        }).collect()
    };
    let p = ui.painter();
    p.add(Shape::line(arc(135.0, 405.0), Stroke::new(7.0, t.line)));
    if frac > 0.005 {
        p.add(Shape::line(arc(135.0, 135.0 + 270.0 * frac), Stroke::new(7.0, color)));
    }
    let hot = resp.hovered() || resp.dragged();
    p.circle_filled(c, S * 0.25, if hot { mix(t.raised, t.bright, 0.08) } else { t.raised });
    let a = (135.0 + 270.0 * frac).to_radians();
    p.line_segment([c, Pos2::new(c.x + (r - 18.0) * a.cos(), c.y + (r - 18.0) * a.sin())], Stroke::new(3.0, t.bright));
    p.text(Pos2::new(c.x, rect.top() + S + 8.0), Align2::CENTER_CENTER, label, fonts::ui(12.0), t.dim);
    p.text(Pos2::new(c.x, rect.top() + S + 26.0), Align2::CENTER_CENTER, text, fonts::mono_medium(13.0), t.bright);
    out
}

/// One row of knobs, each `(label, value, lo, hi, default, text, path)`; changes become
/// `set_tone` commands.
#[allow(clippy::type_complexity)]
fn knob_row(ui: &mut Ui, t: &Theme, color: Color32, knobs: &[(&str, f32, f32, f32, f32, String, &str)], out: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        for (label, v, lo, hi, def, text, path) in knobs {
            if let Some(nv) = knob(ui, t, label, *v, *lo, *hi, *def, text, color) {
                out.push(set(path, num(nv)));
            }
        }
    });
}

/// The song area in Tone mode.
pub fn workbench(ui: &mut Ui, rect: Rect, st: &mut State, v: &View) -> Vec<Action> {
    let mut out = Vec::new();
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(18.0, 0.0))), |ui| {
        egui::ScrollArea::vertical().id_salt("tone_workbench").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 14.0;
            header(ui, st, v, &mut out);
            chain(ui, st, v, &mut out);
            editor(ui, st, v, &mut out);
            library(ui, st, v, &mut out);
            ui.add_space(4.0);
        });
    });
    out
}

fn header(ui: &mut Ui, st: &mut State, v: &View, out: &mut Vec<Action>) {
    let t = v.t;
    panel(ui, t, t.line, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let tones: Vec<String> = v.library.map(|l| l.tones.clone()).unwrap_or_default();
            ui.menu_button(RichText::new(&v.tone.name).font(fonts::heading(24.0)).color(t.bright), |ui| {
                ui.set_min_width(240.0);
                if tones.is_empty() {
                    ui.label(RichText::new("No saved tones yet").color(t.dim));
                }
                for name in &tones {
                    if ui.selectable_label(name.eq_ignore_ascii_case(&v.tone.name), name).clicked() {
                        out.push(Action::Load(Command::OpenTone { name: name.clone() }));
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text("Click to switch to another saved tone");
            let fav = v.tone.favourite;
            let (r, resp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
            star_shape(ui.painter(), r.center(), 11.0, if fav { t.accent } else { t.dim }, fav);
            if resp.on_hover_text(if fav { "Favourite (click to clear)" } else { "Mark as a favourite" }).clicked() {
                out.push(set("favourite", json!(!fav)));
            }
            dim(ui, t, "saved in the album's tones folder");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::pill(ui, t, "Rename").clicked() {
                    st.naming = Some((Naming::Rename, v.tone.name.clone()));
                }
                if widgets::pill(ui, t, "Duplicate").on_hover_text("A copy of this tone under a new name").clicked() {
                    st.naming = Some((Naming::Duplicate, format!("{} 2", v.tone.name)));
                }
                if widgets::pill(ui, t, "New").on_hover_text("A fresh tone with default settings").clicked() {
                    st.naming = Some((Naming::New, String::new()));
                }
            });
        });
        if let Some((kind, name)) = &mut st.naming {
            let kind = *kind;
            let mut done = None;
            ui.horizontal(|ui| {
                let what = match kind {
                    Naming::New => "New tone",
                    Naming::Duplicate => "Copy as",
                    Naming::Rename => "Rename to",
                };
                dim(ui, t, what);
                let f = ui.add(egui::TextEdit::singleline(name).hint_text("Tone name").desired_width(280.0));
                if !f.has_focus() && !f.lost_focus() && name.is_empty() {
                    f.request_focus();
                }
                let enter = f.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if widgets::pill_accent(ui, t, "Save").clicked() || enter {
                    done = Some(true);
                }
                if widgets::pill(ui, t, "Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    done = Some(false);
                }
            });
            if let Some(ok) = done {
                let name = name.trim().to_string();
                if ok && !name.is_empty() {
                    out.push(match kind {
                        Naming::New => Action::Load(Command::NewTone { name, copy: false }),
                        Naming::Duplicate => Action::Run(Command::NewTone { name, copy: true }),
                        Naming::Rename => Action::Run(Command::RenameTone { name }),
                    });
                    out.push(Action::Rescan);
                }
                st.naming = None;
            }
        }
        for p in v.problems {
            ui.label(RichText::new(p).font(fonts::ui(13.0)).color(t.rec));
        }
    });
}

fn star_shape(p: &egui::Painter, c: Pos2, r: f32, color: Color32, filled: bool) {
    let pts: Vec<Pos2> = (0..10)
        .map(|i| {
            let a = (-90.0 + 36.0 * i as f32).to_radians();
            let rr = if i % 2 == 0 { r } else { r * 0.45 };
            Pos2::new(c.x + rr * a.cos(), c.y + rr * a.sin())
        })
        .collect();
    if filled {
        // A star isn't convex: fill it as a fan of triangles around the centre.
        for i in 0..10 {
            p.add(Shape::convex_polygon(vec![c, pts[i], pts[(i + 1) % 10]], color, Stroke::NONE));
        }
    }
    p.add(Shape::closed_line(pts, Stroke::new(1.6, color)));
}

/// Name, one-line settings, colour, and whether the slot is empty.
fn describe(b: Block, v: &View) -> (String, String, Color32, bool) {
    let t = v.t;
    let tn = v.tone;
    let cap = |info: Option<&CaptureInfo>, c: &starfire_model::tone::Capture, what: &str| -> (String, String, bool) {
        match (info, &c.model) {
            (Some(i), _) => (i.name.clone(), format!("{} · {} · in {}", i.architecture, level_name(c.level), db(c.input_db)), false),
            (None, Some(m)) => (stem(m), "file missing".into(), false),
            (None, None) => (format!("+ {what}"), "empty · pick one in the library".into(), true),
        }
    };
    match b {
        Block::Io => ("Input / output".into(), format!("in {} · out {}", db(tn.input_db), db(tn.output_db)), t.dim, false),
        Block::Gate => ("Gate".into(), format!("{} dB · hold {:.0} ms", db0(tn.gate.threshold_db), tn.gate.hold_ms), t.cyan, false),
        Block::Comp => {
            let c = &tn.compressor;
            ("Compressor".into(), format!("{} dB · {:.0}:1 · {}", db0(c.threshold_db), c.ratio, db(c.level_db)), t.blue, false)
        }
        Block::Phaser => ("Phaser".into(), format!("{:.2} Hz · depth {:.0} · fb {:.0}", tn.phaser.rate_hz, tn.phaser.depth * 100.0, tn.phaser.feedback * 100.0), phaser_col(t), false),
        Block::Boost => ("Boost".into(), format!("{} · tight {}", db(tn.boost.level_db), hz(tn.boost.tight_hz)), t.ok, false),
        Block::Pedal => {
            let (n, s, e) = cap(v.pedal, &tn.pedal, "Pedal");
            (n, s, t.mag, e)
        }
        Block::Amp => {
            let (n, s, e) = cap(v.amp, &tn.amp, "Amp");
            (n, s, t.accent, e)
        }
        Block::Eq => {
            let e = &tn.eq;
            let mut parts = Vec::new();
            for (n, x) in [("bass", e.bass_db), ("mid", e.mid_db), ("treble", e.treble_db)] {
                if x.abs() >= 0.05 {
                    parts.push(format!("{n} {}", db0(x)));
                }
            }
            if parts.is_empty() {
                parts.push("flat".into());
            }
            parts.push(format!("{}–{}", hz(e.low_cut_hz), hz(e.high_cut_hz)));
            ("EQ".into(), parts.join(" · "), t.blue, false)
        }
        Block::Cab => {
            let c = &tn.cab;
            match (&c.ir, &c.ir_b) {
                (None, None) => ("+ Cab".into(), "empty · pick an IR in the library".into(), t.orange, true),
                (Some(a), None) => (stem(a), "one IR".into(), t.orange, false),
                (None, Some(b)) => (stem(b), "IR B only".into(), t.orange, false),
                (Some(a), Some(b)) => (format!("{}  +  {}", stem(a), stem(b)), format!("blend {:.0} / {:.0} · aligned", (1.0 - c.blend) * 100.0, c.blend * 100.0), t.orange, false),
            }
        }
        Block::Echo => ("Echo".into(), format!("{} · {} repeats · {} mix", echo_name(tn.delay.beats), pct(tn.delay.feedback), pct(tn.delay.mix)), t.cyan, false),
        Block::Room => ("Room".into(), format!("size {:.0} · {} mix", tn.reverb.size * 100.0, pct(tn.reverb.mix)), t.mag, false),
    }
}

/// A chain row: label, note, label colour, and its blocks with their widths.
type Stage<'a> = (&'a str, &'a str, Color32, &'a [(Block, f32)]);

/// The stacked signal chain: one row per stage, a spine on the left carrying the signal down.
fn chain(ui: &mut Ui, st: &mut State, v: &View, out: &mut Vec<Action>) {
    let t = v.t;
    panel(ui, t, t.line, |ui| {
        ui.horizontal(|ui| {
            widgets::card_title(ui, t, "Signal chain");
            dim(ui, t, "top to bottom, left to right: the way your guitar goes through it");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| dim(ui, t, "click to edit · 1–9, 0 select · B switches it"));
        });
        const RH: f32 = 68.0;
        const RG: f32 = 18.0;
        const LABEL_W: f32 = 96.0;
        const GAP: f32 = 20.0;
        let stages: [Stage; 4] = [
            ("FRONT", "before the amp", t.dim, &[(Block::Gate, 196.0), (Block::Comp, 214.0), (Block::Boost, 196.0), (Block::Phaser, 226.0), (Block::Pedal, 230.0)]),
            ("AMP", "capture + EQ", t.accent, &[(Block::Amp, 430.0), (Block::Eq, 270.0)]),
            ("CAB", "speaker IRs", t.orange, &[(Block::Cab, 430.0)]),
            ("EFFECTS", "after the cab", t.dim, &[(Block::Echo, 250.0), (Block::Room, 250.0)]),
        ];
        let w = ui.available_width();
        let spine_x = LABEL_W + 16.0;
        let x0 = spine_x + 24.0;
        let natural = stages.iter().map(|s| s.3.iter().map(|b| b.1).sum::<f32>() + GAP * (s.3.len() as f32 - 1.0)).fold(0.0, f32::max) + 54.0;
        let k = ((w - x0) / natural).min(1.0);
        let h = 4.0 * RH + 3.0 * RG;
        let (area, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
        let p = ui.painter().clone();
        let line = mix(t.dim, t.panel, 0.45);
        let cap = |c: Pos2, name: &str| {
            p.circle_filled(c, 17.0, t.panel);
            p.circle_stroke(c, 17.0, Stroke::new(2.0, t.dim));
            p.text(c, Align2::CENTER_CENTER, name, fonts::semi(10.0), t.bright);
        };
        let spine = area.left() + spine_x;
        let row_y = |i: usize| area.top() + i as f32 * (RH + RG);
        p.line_segment([Pos2::new(spine, row_y(0) + RH / 2.0), Pos2::new(spine, row_y(3) + RH / 2.0)], Stroke::new(3.0, line));
        let mut out_at = Pos2::ZERO;
        for (i, (label, note, col, blocks)) in stages.iter().enumerate() {
            let y = row_y(i);
            let cy = y + RH / 2.0;
            p.text(Pos2::new(area.left(), cy - 8.0), Align2::LEFT_CENTER, *label, fonts::semi(12.0), *col);
            p.text(Pos2::new(area.left(), cy + 10.0), Align2::LEFT_CENTER, *note, fonts::ui(11.0), t.dim);
            let mut x = area.left() + x0;
            let mut end = x;
            for (b, bw) in blocks.iter() {
                let bw = bw * k;
                let r = Rect::from_min_size(Pos2::new(x, y), Vec2::new(bw, RH));
                block(ui, &p, r, *b, st, v, out);
                end = r.right();
                x += bw + GAP * k;
            }
            let last = i == 3;
            p.line_segment([Pos2::new(spine, cy), Pos2::new(area.left() + x0, cy)], Stroke::new(3.0, line));
            if last {
                out_at = Pos2::new(end + GAP + 17.0, cy);
                p.line_segment([Pos2::new(end, cy), Pos2::new(out_at.x - 17.0, cy)], Stroke::new(3.0, line));
            }
            if i > 0 {
                let ay = y - RG / 2.0;
                p.add(Shape::convex_polygon(vec![Pos2::new(spine - 7.0, ay - 4.0), Pos2::new(spine + 7.0, ay - 4.0), Pos2::new(spine, ay + 5.0)], line, Stroke::NONE));
            }
            // The gaps between blocks show the cable.
            let mut gx = area.left() + x0;
            for (j, (_, bw)) in blocks.iter().enumerate() {
                gx += bw * k;
                if j + 1 < blocks.len() {
                    p.line_segment([Pos2::new(gx, cy), Pos2::new(gx + GAP * k, cy)], Stroke::new(3.0, line));
                }
                gx += GAP * k;
            }
        }
        let in_at = Pos2::new(spine, row_y(0) + RH / 2.0);
        cap(in_at, "IN");
        cap(out_at, "OUT");
        for c in [in_at, out_at] {
            let r = Rect::from_center_size(c, Vec2::splat(34.0));
            let resp = ui.interact(r, ui.make_persistent_id(("tone_cap", c.x as i32)), Sense::click()).on_hover_text("Input and output level");
            if resp.clicked() {
                st.sel = Block::Io;
            }
            if st.sel == Block::Io {
                p.circle_stroke(c, 19.0, Stroke::new(2.0, t.accent));
            }
        }
    });
}

fn block(ui: &mut Ui, p: &egui::Painter, r: Rect, b: Block, st: &mut State, v: &View, out: &mut Vec<Action>) {
    let t = v.t;
    let (name, sub, col, empty) = describe(b, v);
    let on = b.is_on(v.tone);
    let sel = st.sel == b;
    let resp = ui.interact(r, ui.make_persistent_id(("tone_block", b as u8)), Sense::click());
    if resp.clicked() {
        st.sel = b;
        if matches!(b, Block::Pedal) {
            st.tab = LibTab::Pedals;
        } else if matches!(b, Block::Amp) {
            st.tab = LibTab::Amps;
        } else if matches!(b, Block::Cab) {
            st.tab = LibTab::Cabs;
        }
    }
    let fill = if sel { t.raised } else if resp.hovered() { mix(t.bg, t.bright, 0.04) } else { t.bg };
    p.rect_filled(r, CornerRadius::same(12), fill);
    let stroke = if sel { Stroke::new(2.0, t.accent) } else { Stroke::new(1.0, t.line) };
    if on || sel {
        p.rect_stroke(r, CornerRadius::same(12), stroke, StrokeKind::Inside);
    } else {
        dashed_rect(p, r.shrink(0.5), stroke);
    }
    let bar = Rect::from_min_size(Pos2::new(r.left() + 10.0, r.top() + 10.0), Vec2::new(5.0, r.height() - 20.0));
    p.rect_filled(bar, CornerRadius::same(3), if on { col } else { mix(col, t.bg, 0.7) });
    let key = BLOCKS.iter().position(|x| *x == b).map(|i| (i + 1) % 10).unwrap_or(0);
    let clip = p.with_clip_rect(r.shrink(2.0));
    let tx = r.left() + 27.0;
    clip.text(Pos2::new(tx, r.top() + 23.0), Align2::LEFT_CENTER, key.to_string(), fonts::mono(11.0), t.dim);
    clip.text(Pos2::new(tx + 16.0, r.top() + 23.0), Align2::LEFT_CENTER, &name, fonts::heading(17.0), if on { t.bright } else { t.dim });
    clip.text(Pos2::new(tx + 16.0, r.top() + 48.0), Align2::LEFT_CENTER, &sub, fonts::mono(12.0), if on { t.text } else { t.dim });
    // The on/off switch (hidden on an empty slot).
    if !empty && let Some(path) = b.on_path() {
        let sw = Rect::from_min_size(Pos2::new(r.right() - 46.0, r.top() + 14.0), Vec2::new(32.0, 18.0));
        let sr = ui.interact(sw.expand(4.0), ui.make_persistent_id(("tone_switch", b as u8)), Sense::click()).on_hover_text(if on { "On (click to bypass)" } else { "Bypassed (click to switch on)" });
        p.rect_filled(sw, CornerRadius::same(9), if on { col } else { t.raised });
        p.rect_stroke(sw, CornerRadius::same(9), Stroke::new(1.0, if on { col } else { t.line }), StrokeKind::Inside);
        let kx = if on { sw.right() - 9.0 } else { sw.left() + 9.0 };
        p.circle_filled(Pos2::new(kx, sw.center().y), 5.0, if on { t.bg } else { t.dim });
        if sr.clicked() {
            out.push(set(path, json!(!on)));
        }
    }
}

fn dashed_rect(p: &egui::Painter, r: Rect, s: Stroke) {
    let pts = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    for w in pts.windows(2) {
        p.extend(Shape::dashed_line(&[w[0], w[1]], s, 6.0, 5.0));
    }
}

fn chip(ui: &mut Ui, t: &Theme, text: &str, color: Color32) {
    egui::Frame::new().fill(t.bg).stroke(Stroke::new(1.0, mix(color, t.bg, 0.4))).corner_radius(CornerRadius::same(8)).inner_margin(Margin::symmetric(10, 5)).show(ui, |ui| {
        ui.label(RichText::new(text).font(fonts::semi(12.0)).color(color));
    });
}

pub(crate) fn toggle_chip(ui: &mut Ui, t: &Theme, text: &str, on: bool) -> bool {
    let (fill, fg, line) = if on { (t.accent, t.bg, t.accent) } else { (t.bg, t.text, t.line) };
    ui.add(egui::Button::new(RichText::new(text).font(fonts::semi(12.0)).color(fg)).fill(fill).stroke(Stroke::new(1.0, line)).corner_radius(CornerRadius::same(8)).min_size(Vec2::new(0.0, 28.0))).clicked()
}

/// How much the compressor is turning the guitar down: a bar growing right from 0 to −24 dB.
fn squash_meter(ui: &mut Ui, t: &Theme, col: Color32, db: f32) {
    ui.horizontal(|ui| {
        caps(ui, "SQUASH", t.dim);
        let (r, _) = ui.allocate_exact_size(Vec2::new(320.0, 12.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(r, CornerRadius::same(4), t.bg);
        let f = (db / 24.0).clamp(0.0, 1.0);
        if f > 0.0 {
            p.rect_filled(Rect::from_min_size(r.min, Vec2::new(r.width() * f, r.height())), CornerRadius::same(4), col);
        }
        ui.label(RichText::new(format!("−{db:.1} dB")).font(fonts::mono(12.0)).color(t.text));
    });
}

/// The selected block's editor.
fn editor(ui: &mut Ui, st: &mut State, v: &View, out: &mut Vec<Action>) {
    let t = v.t;
    let tn = v.tone;
    let b = st.sel;
    let (_, _, col, _) = describe(b, v);
    panel(ui, t, col, |ui| {
        let title = match b {
            Block::Io => "INPUT / OUTPUT",
            Block::Gate => "NOISE GATE",
            Block::Comp => "COMPRESSOR · SUSTAIN",
            Block::Boost => "BOOST · TIGHT",
            Block::Phaser => "PHASER",
            Block::Pedal => "PEDAL · NAM CAPTURE",
            Block::Amp => "AMP · NAM CAPTURE",
            Block::Eq => "EQ · AFTER THE AMP",
            Block::Cab => "CAB · SPEAKER IRS",
            Block::Echo => "ECHO · IN TIME WITH THE SONG",
            Block::Room => "ROOM",
        };
        ui.horizontal(|ui| {
            caps(ui, title, col);
            if let Some(path) = b.on_path() {
                let on = b.is_on(tn);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = if on { "Bypass (B)" } else { "Switch on (B)" };
                    if widgets::pill(ui, t, label).clicked() {
                        out.push(set(path, json!(!on)));
                    }
                });
            }
        });
        match b {
            Block::Io => {
                dim(ui, t, "Input trims the guitar before anything else; output sets the whole tone's level.");
                knob_row(ui, t, col, &[("Input", tn.input_db, -24.0, 24.0, 0.0, db(tn.input_db), "input_db"), ("Output", tn.output_db, -24.0, 24.0, 0.0, db(tn.output_db), "output_db")], out);
            }
            Block::Gate => {
                dim(ui, t, "Silences hiss and hum between notes. It listens to your guitar before the amp, so a high-gain amp doesn't hold it open.");
                knob_row(ui, t, col, &[
                    ("Threshold", tn.gate.threshold_db, -96.0, -20.0, -62.0, format!("{} dB", db0(tn.gate.threshold_db)), "gate.threshold_db"),
                    ("Hold", tn.gate.hold_ms, 0.0, 500.0, 40.0, format!("{:.0} ms", tn.gate.hold_ms), "gate.hold_ms"),
                    ("Release", tn.gate.release_ms, 5.0, 500.0, 80.0, format!("{:.0} ms", tn.gate.release_ms), "gate.release_ms"),
                ], out);
            }
            Block::Comp => {
                let c = &tn.compressor;
                dim(ui, t, "Evens out your picking and lets notes ring longer. Lower Sustain squashes more; Level makes up what it takes away. Blend below 100 % keeps some of the attack (parallel compression).");
                knob_row(ui, t, col, &[
                    ("Sustain", c.threshold_db, -50.0, 0.0, -30.0, format!("{} dB", db0(c.threshold_db)), "compressor.threshold_db"),
                    ("Ratio", c.ratio, 1.0, 20.0, 4.0, format!("{:.1}:1", c.ratio), "compressor.ratio"),
                    ("Attack", c.attack_ms, 1.0, 50.0, 10.0, format!("{:.0} ms", c.attack_ms), "compressor.attack_ms"),
                    ("Release", c.release_ms, 20.0, 500.0, 150.0, format!("{:.0} ms", c.release_ms), "compressor.release_ms"),
                    ("Level", c.level_db, -12.0, 24.0, 6.0, db(c.level_db), "compressor.level_db"),
                    ("Blend", c.blend, 0.0, 1.0, 1.0, pct(c.blend), "compressor.blend"),
                ], out);
                if b.is_on(tn) {
                    ui.add_space(6.0);
                    squash_meter(ui, t, col, v.squash_db);
                }
            }
            Block::Phaser => {
                let ph = &tn.phaser;
                dim(ui, t, "A four-stage sweep in front of the amp, the Phase 90 spot: slow and subtle for rhythm, faster with more feedback for leads.");
                knob_row(ui, t, col, &[
                    ("Rate", ph.rate_hz, 0.05, 8.0, 0.5, format!("{:.2} Hz", ph.rate_hz), "phaser.rate_hz"),
                    ("Depth", ph.depth, 0.0, 1.0, 0.8, pct(ph.depth), "phaser.depth"),
                    ("Feedback", ph.feedback, 0.0, 0.9, 0.3, pct(ph.feedback), "phaser.feedback"),
                    ("Mix", ph.mix, 0.0, 1.0, 0.5, pct(ph.mix), "phaser.mix"),
                ], out);
            }
            Block::Boost => {
                dim(ui, t, "A clean boost in front of the amp: it cuts the lows so palm mutes stay tight and pushes the mids, like a Tube Screamer with its drive at zero.");
                knob_row(ui, t, col, &[
                    ("Level", tn.boost.level_db, 0.0, 24.0, 6.0, db(tn.boost.level_db), "boost.level_db"),
                    ("Tight", tn.boost.tight_hz, 60.0, 1500.0, 700.0, hz(tn.boost.tight_hz), "boost.tight_hz"),
                    ("Mid push", tn.boost.mid_db, 0.0, 12.0, 3.0, db(tn.boost.mid_db), "boost.mid_db"),
                ], out);
            }
            Block::Pedal | Block::Amp => capture_editor(ui, b, col, v, out),
            Block::Eq => {
                let e = &tn.eq;
                knob_row(ui, t, col, &[
                    ("Low cut", e.low_cut_hz, 20.0, 300.0, 80.0, hz(e.low_cut_hz), "eq.low_cut_hz"),
                    ("Bass", e.bass_db, -12.0, 12.0, 0.0, db(e.bass_db), "eq.bass_db"),
                    ("Mid", e.mid_db, -12.0, 12.0, 0.0, db(e.mid_db), "eq.mid_db"),
                    ("Mid freq", e.mid_hz, 200.0, 3000.0, 750.0, hz(e.mid_hz), "eq.mid_hz"),
                    ("Treble", e.treble_db, -12.0, 12.0, 0.0, db(e.treble_db), "eq.treble_db"),
                    ("High cut", e.high_cut_hz, 2000.0, 16000.0, 9000.0, hz(e.high_cut_hz), "eq.high_cut_hz"),
                ], out);
            }
            Block::Cab => {
                let c = &tn.cab;
                for (i, (slot, ir)) in [("A", &c.ir), ("B", &c.ir_b)].into_iter().enumerate() {
                    ui.horizontal(|ui| {
                        caps(ui, &format!("IR {slot}"), t.dim);
                        let name = ir.as_deref().map(stem).unwrap_or_else(|| "empty".into());
                        ui.label(RichText::new(name).font(fonts::heading(18.0)).color(if ir.is_some() { t.bright } else { t.dim }));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ir.is_some() && widgets::pill_small(ui, t, "Remove").clicked() {
                                out.push(Action::Load(Command::LoadCab { slot: slot.to_lowercase(), path: "none".into() }));
                            }
                            let pick = if ir.is_some() { "Change" } else { "Pick in the library" };
                            if widgets::pill_small(ui, t, pick).clicked() {
                                st.cab_slot = i;
                                st.tab = LibTab::Cabs;
                            }
                        });
                    });
                }
                if c.ir.is_some() && c.ir_b.is_some() {
                    dim(ui, t, "Both IRs are level-matched and B is time-aligned to A, so blending them doesn't hollow the sound out.");
                    knob_row(ui, t, col, &[("Blend A → B", c.blend, 0.0, 1.0, 0.5, format!("{:.0} / {:.0}", (1.0 - c.blend) * 100.0, c.blend * 100.0), "cab.blend")], out);
                } else {
                    dim(ui, t, "Add a second IR (another mic or speaker) to blend the two.");
                }
                if v.amp.and_then(|a| a.includes_cab) == Some(true) && b.is_on(tn) {
                    ui.label(RichText::new("The amp capture already includes a cab: switch this block off, or you'll hear two speakers.").font(fonts::ui(13.0)).color(t.orange));
                }
            }
            Block::Echo => {
                let d = &tn.delay;
                let sel = ECHO_TIMES.iter().position(|(_, b)| (b - d.beats).abs() < 1e-3).unwrap_or(usize::MAX);
                let names: Vec<&str> = ECHO_TIMES.iter().map(|e| e.0).collect();
                if let Some(i) = widgets::segmented(ui, t, &names, sel, 32.0, false) {
                    out.push(set("delay.beats", json!(ECHO_TIMES[i].1)));
                }
                knob_row(ui, t, col, &[
                    ("Repeats", d.feedback, 0.0, 0.9, 0.3, pct(d.feedback), "delay.feedback"),
                    ("Mix", d.mix, 0.0, 1.0, 0.2, pct(d.mix), "delay.mix"),
                    ("Darker", d.high_cut_hz, 1000.0, 12000.0, 4000.0, hz(d.high_cut_hz), "delay.high_cut_hz"),
                ], out);
            }
            Block::Room => {
                let r = &tn.reverb;
                knob_row(ui, t, col, &[
                    ("Size", r.size, 0.0, 1.0, 0.5, format!("{:.0}", r.size * 100.0), "reverb.size"),
                    ("Damping", r.damping, 0.0, 1.0, 0.5, format!("{:.0}", r.damping * 100.0), "reverb.damping"),
                    ("Mix", r.mix, 0.0, 1.0, 0.15, pct(r.mix), "reverb.mix"),
                ], out);
            }
        }
    });
}

fn capture_editor(ui: &mut Ui, b: Block, col: Color32, v: &View, out: &mut Vec<Action>) {
    let t = v.t;
    let (c, info, key, slot) = match b {
        Block::Pedal => (&v.tone.pedal, v.pedal, "pedal", "pedal"),
        _ => (&v.tone.amp, v.amp, "amp", "amp"),
    };
    let Some(i) = info else {
        let msg = match &c.model {
            Some(m) => format!("{} couldn't be loaded. Pick another capture in the library below.", m.display()),
            None => format!("No {key} capture yet. Pick one in the library below: .nam files go in the album's amps folder."),
        };
        ui.label(RichText::new(msg).font(fonts::ui(13.0)).color(t.dim));
        return;
    };
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(RichText::new(&i.name).font(fonts::heading(28.0)).color(t.bright));
            let mut what = Vec::new();
            if let Some(g) = &i.gear {
                what.push(g.clone());
            }
            if let Some(tt) = &i.tone_type {
                what.push(tt.replace('_', " "));
            }
            match i.includes_cab {
                Some(true) => what.push("includes a cab".into()),
                Some(false) => what.push("amp only".into()),
                None => {}
            }
            if let Some(m) = &i.modeled_by {
                what.push(format!("captured by {m}"));
            }
            if !what.is_empty() {
                dim(ui, t, &what.join(" · "));
            }
            ui.horizontal_wrapped(|ui| {
                chip(ui, t, &i.architecture, t.text);
                chip(ui, t, &format!("{:.0} kHz", i.sample_rate / 1000.0), t.text);
                if let Some(l) = i.loudness {
                    chip(ui, t, &format!("loudness {}", db(l)), t.text);
                }
                if let Some(d) = i.input_dbu {
                    chip(ui, t, &format!("input calibrated at {d:+.1} dBu"), t.text);
                }
                let lv = starfire_devices::level_db(v.rig, c.level, Some(i));
                chip(ui, t, &format!("{} · {}", level_name(c.level), db(lv)), t.ok);
            });
            ui.horizontal(|ui| {
                caps(ui, "LEVEL", t.dim);
                let sel = match c.level {
                    CaptureLevel::Raw => 0,
                    CaptureLevel::Normalized => 1,
                    CaptureLevel::Calibrated => 2,
                };
                if let Some(n) = widgets::segmented(ui, t, &["Raw", "Normalized", "Calibrated"], sel, 30.0, false) {
                    out.push(set(&format!("{key}.level"), json!(["raw", "normalized", "calibrated"][n])));
                }
            });
            let hint = match c.level {
                CaptureLevel::Normalized if i.loudness.is_none() => "This file has no loudness in it, so it plays raw.",
                CaptureLevel::Calibrated if v.rig.interface_dbu.is_none() => "Calibrated needs the interface level (Input card, right).",
                CaptureLevel::Calibrated if !i.calibrated() => "This capture wasn't calibrated when it was made, so it plays normalized.",
                CaptureLevel::Normalized => "Every capture plays at the same loudness, so swapping amps compares tone, not volume.",
                CaptureLevel::Calibrated => "As loud as the real amp was for your guitar's level.",
                CaptureLevel::Raw => "As loud as the file plays.",
            };
            dim(ui, t, hint);
            if widgets::pill_small(ui, t, "Remove").clicked() {
                out.push(Action::Load(Command::LoadCapture { slot: slot.into(), path: "none".into() }));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            if let Some(nv) = knob(ui, t, "Out of the amp", c.output_db, -24.0, 24.0, 0.0, &db(c.output_db), col) {
                out.push(set(&format!("{key}.output_db"), num(nv)));
            }
            if let Some(nv) = knob(ui, t, "Into the amp", c.input_db, -24.0, 24.0, 0.0, &db(c.input_db), col) {
                out.push(set(&format!("{key}.input_db"), num(nv)));
            }
        });
    });
}

const TONE_TYPES: [(&str, &[&str]); 3] = [("High gain", &["hi_gain", "high_gain", "fuzz"]), ("Crunch", &["crunch", "overdrive"]), ("Clean", &["clean"])];

fn is_pedal(i: &CaptureInfo) -> bool {
    i.gear_type.as_deref().is_some_and(|g| g == "pedal")
}

fn same_file(a: &Path, b: &Path, album: &Path) -> bool {
    let abs = |p: &Path| if p.is_absolute() { p.to_path_buf() } else { album.join(p) };
    abs(a) == abs(b)
}

fn library(ui: &mut Ui, st: &mut State, v: &View, out: &mut Vec<Action>) {
    let t = v.t;
    panel(ui, t, t.line, |ui| {
        ui.horizontal(|ui| {
            widgets::card_title(ui, t, "Library");
            let tab = st.tab as usize;
            if let Some(i) = widgets::segmented(ui, t, &["Amps", "Pedals", "Cabs", "TONE3000"], tab, 30.0, false) {
                st.tab = [LibTab::Amps, LibTab::Pedals, LibTab::Cabs, LibTab::Tone3000][i];
            }
            if st.tab == LibTab::Tone3000 {
                ui.add_space((ui.available_width() - 230.0).max(0.0));
            } else {
                ui.add(egui::TextEdit::singleline(&mut st.search).hint_text("Search name, gear, who captured it…").desired_width((ui.available_width() - 230.0).max(120.0)));
            }
            let dir = v.album.join(if st.tab == LibTab::Cabs || (st.tab == LibTab::Tone3000 && st.t3k.kind.is_ir()) { starfire_model::tone::CABS_DIR } else { starfire_model::tone::AMPS_DIR });
            if widgets::pill(ui, t, "Open folder").clicked() {
                out.push(Action::OpenFolder(dir));
            }
            if widgets::pill(ui, t, "Rescan").clicked() {
                out.push(Action::Rescan);
            }
        });
        if st.tab == LibTab::Tone3000 {
            out.extend(crate::t3k::body(ui, t, &mut st.t3k, &v.t3k).into_iter().map(Action::T3k));
            return;
        }
        let Some(lib) = v.library else {
            dim(ui, t, "Reading the album's captures…");
            return;
        };
        let q = st.search.trim().to_lowercase();
        if st.tab == LibTab::Cabs {
            ui.horizontal(|ui| {
                caps(ui, "LOAD INTO", t.dim);
                if let Some(i) = widgets::segmented(ui, t, &["Cab A", "Cab B"], st.cab_slot, 28.0, false) {
                    st.cab_slot = i;
                }
                ui.add_space(10.0);
                if toggle_chip(ui, t, "★ Starred", st.starred_only) {
                    st.starred_only = !st.starred_only;
                }
            });
            let mut rows: Vec<&PathBuf> = lib
                .cabs
                .iter()
                .filter(|p| (!st.starred_only || v.starred.contains(&p.display().to_string())) && (q.is_empty() || p.display().to_string().to_lowercase().contains(&q)))
                .collect();
            rows.sort_by_key(|p| !v.starred.contains(&p.display().to_string()));
            if lib.cabs.is_empty() {
                empty_note(ui, t, "No cab IRs yet. Put .wav impulse responses in the album's cabs folder (any rate; they're resampled to 48 kHz), then press Rescan.");
            } else if rows.is_empty() && st.starred_only {
                empty_note(ui, t, "No starred IRs yet. Click ☆ on a row (or press S with Cab selected) to star the ones you like.");
            }
            let target = if st.cab_slot == 0 { &v.tone.cab.ir } else { &v.tone.cab.ir_b };
            for p in rows {
                let loaded = target.as_deref().is_some_and(|x| same_file(x, p, v.album));
                let folder = p.parent().map(|d| d.display().to_string()).unwrap_or_default();
                let key = p.display().to_string();
                match lib_row(ui, t, &stem(p), &key, &folder, "IR", "", "", loaded, Some(v.starred.contains(&key))) {
                    Hit::Load => {
                        let slot = if st.cab_slot == 0 { "a" } else { "b" };
                        out.push(Action::Load(Command::LoadCab { slot: slot.into(), path: key }));
                    }
                    Hit::Star => out.push(Action::Star(key)),
                    Hit::None => {}
                }
            }
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if toggle_chip(ui, t, "★ Starred", st.starred_only) {
                st.starred_only = !st.starred_only;
            }
            ui.add_space(6.0);
            for (i, name) in ["High gain", "Crunch", "Clean", "Amp only", "Includes cab"].iter().enumerate() {
                if toggle_chip(ui, t, name, st.filters[i]) {
                    st.filters[i] = !st.filters[i];
                }
            }
        });
        let want_pedals = st.tab == LibTab::Pedals;
        let any_type = st.filters[..3].iter().any(|f| *f);
        let in_tab = lib.captures.iter().filter(|c| c.info.as_ref().map(|i| is_pedal(i) == want_pedals).unwrap_or(!want_pedals)).count();
        let mut rows: Vec<_> = lib
            .captures
            .iter()
            .filter(|c| !st.starred_only || v.starred.contains(&c.rel.display().to_string()))
            .filter(|c| match &c.info {
                Ok(i) => {
                    if is_pedal(i) != want_pedals {
                        return false;
                    }
                    let tt = i.tone_type.as_deref().unwrap_or("");
                    if any_type && !TONE_TYPES.iter().enumerate().any(|(k, (_, ids))| st.filters[k] && ids.contains(&tt)) {
                        return false;
                    }
                    if st.filters[3] && i.includes_cab == Some(true) {
                        return false;
                    }
                    if st.filters[4] && i.includes_cab != Some(true) {
                        return false;
                    }
                    let hay = format!("{} {} {} {}", i.name, i.gear.as_deref().unwrap_or(""), i.modeled_by.as_deref().unwrap_or(""), c.rel.display()).to_lowercase();
                    q.is_empty() || hay.contains(&q)
                }
                Err(_) => !want_pedals && (q.is_empty() || c.rel.display().to_string().to_lowercase().contains(&q)),
            })
            .collect();
        rows.sort_by_key(|c| !v.starred.contains(&c.rel.display().to_string()));
        if lib.captures.is_empty() {
            empty_note(ui, t, "No captures yet. Put .nam files in the album's amps folder (subfolders are fine: one per amp works well), then press Rescan. 48 kHz captures only.");
        } else if rows.is_empty() {
            let why = if in_tab > 0 && st.starred_only && !st.filters.iter().any(|f| *f) && q.is_empty() {
                format!("No starred {} yet. Click ☆ on a row (or press S with the {} selected) to star the ones you like.", if want_pedals { "pedals" } else { "amps" }, if want_pedals { "Pedal" } else { "Amp" })
            } else if in_tab == 0 {
                format!("No {} in the library yet.", if want_pedals { "pedal captures" } else { "amp captures" })
            } else if st.filters.iter().any(|f| *f) {
                format!("{in_tab} captures are hidden by the filters. Files that don't say what kind of tone they are (high gain, crunch, clean) or whether they include a cab never match those filters.")
            } else {
                format!("None of the {in_tab} captures match the search.")
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(why).font(fonts::ui(13.0)).color(t.text));
                if (st.filters.iter().any(|f| *f) || !st.search.is_empty() || st.starred_only) && widgets::pill_small(ui, t, "Show all").clicked() {
                    st.filters = [false; 5];
                    st.starred_only = false;
                    st.search.clear();
                }
            });
        }
        let slot_model = if want_pedals { &v.tone.pedal.model } else { &v.tone.amp.model };
        for c in rows {
            let loaded = slot_model.as_deref().is_some_and(|m| same_file(m, &c.rel, v.album));
            let key = c.rel.display().to_string();
            let hit = match &c.info {
                Ok(i) => {
                    let ty = [i.tone_type.as_deref().map(|s| s.replace('_', " ")), i.includes_cab.filter(|x| *x).map(|_| "+ cab".to_string())].into_iter().flatten().collect::<Vec<_>>().join(" ");
                    let loud = i.loudness.map(|l| format!("{l:.1}").replace('-', "−")).unwrap_or_default();
                    lib_row(ui, t, &i.name, &key, i.gear.as_deref().unwrap_or("—"), &ty, &i.architecture, &loud, loaded, Some(v.starred.contains(&key)))
                }
                Err(e) => lib_row(ui, t, &stem(&c.rel), &format!("{key} · {e}"), "—", "", "", "", false, None),
            };
            match hit {
                Hit::Load => {
                    let slot = if want_pedals { "pedal" } else { "amp" };
                    out.push(Action::Load(Command::LoadCapture { slot: slot.into(), path: key }));
                }
                Hit::Star => out.push(Action::Star(key)),
                Hit::None => {}
            }
        }
        if let Some(b) = v.busy {
            dim(ui, t, b);
        }
    });
}

pub(crate) fn empty_note(ui: &mut Ui, t: &Theme, text: &str) {
    widgets::well(ui, t, |ui| {
        ui.label(RichText::new(text).font(fonts::ui(13.0)).color(t.text));
    });
}

/// What a click on a library row asked for.
#[derive(PartialEq)]
enum Hit {
    None,
    Load,
    Star,
}

/// One library row: Load (or a double-click) and the star. `starred` is None for a file that
/// can't be read (no buttons).
#[allow(clippy::too_many_arguments)]
fn lib_row(ui: &mut Ui, t: &Theme, name: &str, file: &str, gear: &str, ty: &str, arch: &str, loud: &str, loaded: bool, starred: Option<bool>) -> Hit {
    let broken = starred.is_none();
    let w = ui.available_width();
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 46.0), Sense::click());
    let p = ui.painter();
    let hot = resp.hovered();
    let (fill, line) = if loaded { (t.raised, t.accent) } else if hot { (t.bg, t.line) } else { (Color32::TRANSPARENT, Color32::TRANSPARENT) };
    p.rect_filled(r, CornerRadius::same(10), fill);
    if line != Color32::TRANSPARENT {
        p.rect_stroke(r, CornerRadius::same(10), Stroke::new(1.0, line), StrokeKind::Inside);
    }
    let cols = [12.0, w * 0.42, w * 0.42 + 180.0, w * 0.42 + 280.0, w * 0.42 + 350.0];
    let name_clip = p.with_clip_rect(Rect::from_min_max(r.min, Pos2::new(r.left() + cols[1] - 10.0, r.bottom())));
    name_clip.text(Pos2::new(r.left() + cols[0], r.top() + 15.0), Align2::LEFT_CENTER, name, fonts::semi(14.0), if loaded { t.accent } else if broken { t.dim } else { t.bright });
    name_clip.text(Pos2::new(r.left() + cols[0], r.top() + 33.0), Align2::LEFT_CENTER, file, fonts::ui(11.0), if broken { t.rec } else { t.dim });
    let gear_clip = p.with_clip_rect(Rect::from_min_max(Pos2::new(r.left() + cols[1], r.top()), Pos2::new(r.left() + cols[2] - 10.0, r.bottom())));
    gear_clip.text(Pos2::new(r.left() + cols[1], r.center().y), Align2::LEFT_CENTER, gear, fonts::ui(12.0), t.text);
    p.text(Pos2::new(r.left() + cols[2], r.center().y), Align2::LEFT_CENTER, ty, fonts::ui(12.0), if ty.contains("cab") { t.orange } else { t.text });
    p.text(Pos2::new(r.left() + cols[3], r.center().y), Align2::LEFT_CENTER, arch, fonts::mono(11.0), t.dim);
    p.text(Pos2::new(r.left() + cols[4], r.center().y), Align2::LEFT_CENTER, loud, fonts::mono(11.0), t.dim);
    let Some(starred) = starred else { return Hit::None };
    let br = Rect::from_min_size(Pos2::new(r.right() - 86.0, r.center().y - 14.0), Vec2::new(74.0, 28.0));
    let sr = Rect::from_center_size(Pos2::new(br.left() - 22.0, r.center().y), Vec2::splat(28.0));
    let sresp = ui.interact(sr, ui.make_persistent_id(("lib_star", file)), Sense::click()).on_hover_text(if starred { "Starred (click to unstar)" } else { "Star it (S stars the loaded one)" });
    if starred || hot || sresp.hovered() {
        let col = if starred { t.accent } else if sresp.hovered() { t.text } else { t.dim };
        star_shape(ui.painter(), sr.center(), 9.0, col, starred);
    }
    if sresp.clicked() {
        return Hit::Star;
    }
    let bresp = ui.interact(br, ui.make_persistent_id(("lib_load", file)), Sense::click());
    let (bf, bt, bl) = if loaded { (t.raised, t.accent, t.accent) } else if hot || bresp.hovered() { (t.accent, t.bg, t.accent) } else { (t.raised, t.text, t.line) };
    p.rect_filled(br, CornerRadius::same(8), bf);
    p.rect_stroke(br, CornerRadius::same(8), Stroke::new(1.0, bl), StrokeKind::Inside);
    p.text(br.center(), Align2::CENTER_CENTER, if loaded { "Loaded" } else { "Load" }, fonts::semi(12.0), bt);
    if !loaded && (bresp.clicked() || resp.double_clicked()) { Hit::Load } else { Hit::None }
}

/// The guitar input as the inspector shows it.
pub struct InputView<'a> {
    pub t: &'a Theme,
    pub rig: &'a Rig,
    /// The capture port the guitar input is connected to.
    pub port: Option<&'a str>,
    pub running: bool,
    /// Peaks in dBFS (short decay), and the input's slow peak for the level advice.
    pub in_db: f32,
    pub out_db: f32,
    pub in_hold_db: f32,
    pub gate_open: bool,
}

fn meter(ui: &mut Ui, t: &Theme, name: &str, dbfs: f32, color: Color32) {
    ui.horizontal(|ui| {
        ui.set_height(20.0);
        ui.label(RichText::new(name).font(fonts::semi(11.0)).color(t.dim).extra_letter_spacing(1.0));
        let w = (ui.available_width() - 80.0).max(60.0);
        let (r, _) = ui.allocate_exact_size(Vec2::new(w, 14.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(r, CornerRadius::same(5), t.raised);
        let x = |d: f32| r.left() + r.width() * ((d + 60.0) / 60.0).clamp(0.0, 1.0);
        let fill = Rect::from_min_max(r.min, Pos2::new(x(dbfs), r.bottom()));
        let col = if dbfs > -1.0 { t.rec } else { color };
        if dbfs > -60.0 {
            p.rect_filled(fill, CornerRadius::same(5), col);
        }
        let mark = x(-12.0);
        p.line_segment([Pos2::new(mark, r.top() - 3.0), Pos2::new(mark, r.bottom() + 3.0)], Stroke::new(2.0, mix(t.bright, t.panel, 0.5)));
        let txt = if dbfs <= -90.0 { "−∞ dB".to_string() } else { format!("{dbfs:.1} dB").replace('-', "−") };
        ui.label(RichText::new(txt).font(fonts::mono(12.0)).color(t.bright));
    });
}

pub enum InputAction {
    Run(Command),
}

/// The inspector's Input card in Tone mode.
pub fn input_card(ui: &mut Ui, v: &InputView) -> Vec<InputAction> {
    let t = v.t;
    let mut out = Vec::new();
    widgets::card(ui, t, |ui| {
        ui.horizontal(|ui| {
            widgets::card_title(ui, t, "Input");
            let port = v.port.map(|p| p.rsplit(':').next().unwrap_or(p).to_string()).unwrap_or_else(|| "not connected".into());
            dim(ui, t, &port);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let on = v.rig.monitor;
                let r = if on {
                    ui.add(egui::Button::new(RichText::new("Monitoring on (M)").font(fonts::semi(13.0)).color(t.bg)).fill(t.ok).corner_radius(CornerRadius::same(8)).min_size(Vec2::new(0.0, 34.0)))
                } else {
                    widgets::pill(ui, t, "Monitoring off (M)")
                };
                if r.on_hover_text("Hear your guitar through the tone").clicked() {
                    out.push(InputAction::Run(Command::SetMonitor { on: Some(!on), db: None }));
                }
            });
        });
        if !v.running {
            ui.label(RichText::new("The guitar input isn't running (no audio, or the tone didn't start). See starfire.log.").font(fonts::ui(13.0)).color(t.rec));
        }
        meter(ui, t, "IN ", v.in_db, t.ok);
        meter(ui, t, "OUT", v.out_db, t.accent);
        let (advice, col) = if v.port.is_none() {
            ("No capture port matched the rig's input. Is the Scarlett on and in Pro Audio?", t.rec)
        } else if v.in_hold_db < -70.0 {
            ("No signal. Is the guitar in input 1 with INST on, and its volume up?", t.dim)
        } else if v.in_hold_db < -30.0 {
            ("Quiet. Turn the Scarlett's gain knob up until hard playing peaks near the mark.", t.orange)
        } else if v.in_hold_db > -3.0 {
            ("Too hot: it'll clip. Turn the Scarlett's gain knob down a little.", t.rec)
        } else {
            ("Good level: hard playing peaks near the mark (−12 dB).", t.ok)
        };
        ui.label(RichText::new(advice).font(fonts::ui(13.0)).color(col));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            if let Some(nv) = knob(ui, t, "Monitor level", v.rig.monitor_db, -30.0, 6.0, 0.0, &db(v.rig.monitor_db), t.ok) {
                out.push(InputAction::Run(Command::SetMonitor { on: None, db: Some((nv * 10.0).round() / 10.0) }));
            }
            match v.rig.interface_dbu {
                Some(d) => {
                    if let Some(nv) = knob(ui, t, "Interface level", d, 0.0, 24.0, 12.0, &format!("{d:+.1} dBu"), t.blue) {
                        out.push(InputAction::Run(Command::SetInterfaceLevel { dbu: Some((nv * 10.0).round() / 10.0) }));
                    }
                }
                None => {
                    ui.vertical(|ui| {
                        ui.add_space(14.0);
                        dim(ui, t, "Interface level: not set");
                        if widgets::pill_small(ui, t, "Set it (for Calibrated)").on_hover_text("The dBu that reads 0 dBFS on this input: the INST input's maximum level in the Scarlett's spec sheet").clicked() {
                            out.push(InputAction::Run(Command::SetInterfaceLevel { dbu: Some(12.0) }));
                        }
                    });
                }
            }
            ui.vertical(|ui| {
                ui.add_space(14.0);
                let (txt, col) = if v.gate_open { ("Gate open", t.ok) } else { ("Gate closed", t.dim) };
                ui.label(RichText::new(txt).font(fonts::semi(13.0)).color(col));
                if v.rig.interface_dbu.is_some() && widgets::pill_small(ui, t, "Clear interface level").clicked() {
                    out.push(InputAction::Run(Command::SetInterfaceLevel { dbu: None }));
                }
            });
        });
    });
    out
}

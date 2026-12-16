//! The Tone mode (docs/design/BASELINE.md › Tone mode; mockup `tone.dc.html`): the workbench
//! in the song area (tone header, the stacked signal chain, the selected block's editor, the
//! capture and IR library) and the Input card in the inspector.
//!
//! Every change is a tone command, so the assistant and the UI edit the same thing. Tone
//! settings save at once and are not undo steps.

use crate::fonts;
use crate::theme::{Theme, mix};
use crate::profiles;
use crate::widgets;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, Margin, Pos2, Rect, RichText, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2,
};
use serde_json::json;
use aquafire_studio_devices::CaptureInfo;
use aquafire_studio_engine::Command;
use aquafire_studio_engine::tone::Library;
use aquafire_studio_model::tone::{CaptureLevel, Rig, StackKnob, Tone, amp_stack};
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
    Spread,
}

/// The chain's blocks in signal order (hotkeys 1–9, then 0).
/// Spread is last so the number keys of the others stay as they were; it has no key.
pub const BLOCKS: [Block; 11] = [Block::Gate, Block::Comp, Block::Boost, Block::Phaser, Block::Pedal, Block::Amp, Block::Eq, Block::Cab, Block::Echo, Block::Room, Block::Spread];

/// The same blocks in the order the guitar passes through them.
pub const SIGNAL_ORDER: [Block; 11] = [Block::Gate, Block::Comp, Block::Boost, Block::Phaser, Block::Pedal, Block::Amp, Block::Eq, Block::Cab, Block::Spread, Block::Echo, Block::Room];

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
            Block::Spread => "spread.on",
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
            Block::Spread => tone.spread.on,
        }
    }
}

/// The Tone page's tabs: the whole chain, then each part of the stack with all its controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Page {
    #[default]
    Chain,
    Front,
    Amp,
    Cab,
    Effects,
    Library,
}

pub const PAGES: [(&str, Page); 6] = [("Chain", Page::Chain), ("Front", Page::Front), ("Amp", Page::Amp), ("Cab", Page::Cab), ("Effects", Page::Effects), ("Library", Page::Library)];

impl Page {
    /// The blocks this tab shows the editors of (the Chain tab shows the selected one).
    pub fn blocks(self) -> &'static [Block] {
        match self {
            Page::Front => &[Block::Gate, Block::Comp, Block::Boost, Block::Phaser, Block::Pedal],
            Page::Amp => &[Block::Amp, Block::Eq],
            Page::Cab => &[Block::Cab],
            Page::Effects => &[Block::Spread, Block::Echo, Block::Room],
            Page::Chain | Page::Library => &[],
        }
    }

    /// The library tab shown under this tab's editors, if any.
    fn library(self) -> Option<LibTab> {
        match self {
            Page::Front => Some(LibTab::Pedals),
            Page::Amp => Some(LibTab::Amps),
            Page::Cab => Some(LibTab::Cabs),
            _ => None,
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


/// What the Tone mode remembers between frames.
#[derive(Default)]
pub struct State {
    pub sel: Block,
    pub page: Page,
    pub tab: LibTab,
    pub search: String,
    /// Library filters: high gain, crunch, clean, amp only, includes cab.
    pub filters: [bool; 5],
    /// Which cab slot the library loads into: 0 = A, 1 = B.
    pub cab_slot: usize,
    pub profiles: crate::profiles::State,
    pub t3k: crate::t3k::State,
    /// Library: show only starred captures / IRs.
    pub starred_only: bool,
    /// The chain's EQ block: which band is picked or dragged.
    pub eq: crate::eq::State,
}

impl State {
    /// Selects a block; when the open tab doesn't show it, goes to the Chain tab.
    pub fn pick(&mut self, b: Block) {
        self.sel = b;
        if self.page != Page::Chain && !self.page.blocks().contains(&b) {
            self.page = Page::Chain;
        }
    }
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
    /// Peaks in dBFS: the guitar, into the amp capture, out of it.
    pub levels: [f32; 3],
    pub t3k: crate::t3k::View<'a>,
    /// Starred captures and IRs (album-relative paths).
    pub starred: &'a std::collections::BTreeSet<String>,
    /// The track whose tone this is, and whether it has settings of its own yet.
    pub owner: Option<(&'a str, bool)>,
    /// The group whose stack holds this tone, when one does.
    pub group: Option<&'a str>,
    /// The group whose stack has a tone the track would play without its own.
    pub under: Option<&'a str>,
    /// The interface's rate, for the EQ's curve.
    pub sample_rate: u32,
}

/// The phaser's colour: between the pedal's magenta and the compressor's blue.
fn phaser_col(t: &Theme) -> Color32 {
    mix(t.mag, t.blue, 0.5)
}

fn set(path: &str, v: serde_json::Value) -> Action {
    Action::Run(Command::SetTone { path: path.into(), value: v })
}

/// What the EQ editor asks for (`set_eq` on "tone"), as the tone's own setting.
fn eq_action(c: &Command) -> Option<Action> {
    let Command::SetEq { on, gain_db, band, kind, hz, db, q, band_on, remove, clear, .. } = c else {
        return None;
    };
    if let Some(v) = gain_db {
        return Some(set("eq.gain_db", num(*v)));
    }
    if *clear {
        return Some(set("eq.bands", json!([])));
    }
    if let Some(on) = on {
        return Some(set("eq.on", json!(on)));
    }
    let n = (*band)?;
    if *remove {
        return Some(set(&format!("eq.{n}"), json!("remove")));
    }
    let mut m = serde_json::Map::new();
    if let Some(k) = kind {
        m.insert("kind".into(), json!(k));
    }
    for (name, v) in [("hz", hz), ("db", db), ("q", q)] {
        if let Some(v) = v {
            m.insert(name.into(), num(*v));
        }
    }
    if let Some(v) = band_on {
        m.insert("on".into(), json!(v));
    }
    Some(set(&format!("eq.{n}"), m.into()))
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
    if crate::hw::on() {
        return widgets::card(ui, t, add);
    }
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
    let zero = (lo < 0.0 && hi > 0.0).then(|| -lo / (hi - lo));
    crate::knobs::draw(ui.painter(), t, c, r, frac, zero, color, resp.hovered() || resp.dragged());
    if crate::hw::on() {
        let p = ui.painter();
        let g = crate::hw::engrave_galley(p, t, label, 10.0);
        crate::hw::engrave(p, t, Pos2::new(c.x - g.size().x / 2.0, rect.top() + S + 8.0), label, 10.0);
        p.text(Pos2::new(c.x, rect.top() + S + 25.0), Align2::CENTER_CENTER, text, fonts::mono(12.0), t.bright);
        return out;
    }
    let p = ui.painter();
    p.text(Pos2::new(c.x, rect.top() + S + 8.0), Align2::CENTER_CENTER, label, fonts::ui(12.0), t.dim);
    p.text(Pos2::new(c.x, rect.top() + S + 26.0), Align2::CENTER_CENTER, text, fonts::mono_medium(13.0), t.bright);
    out
}

/// A filled circle whose colour at each point is `col(point)`.
pub(crate) fn disc(c: Pos2, r: f32, col: impl Fn(Pos2) -> Color32) -> Shape {
    let mut m = egui::epaint::Mesh::default();
    const RINGS: u32 = 10;
    const SEG: u32 = 64;
    m.colored_vertex(c, col(c));
    for ring in 1..=RINGS {
        let rr = r * ring as f32 / RINGS as f32;
        for k in 0..SEG {
            let a = k as f32 / SEG as f32 * std::f32::consts::TAU;
            let q = c + Vec2::new(a.cos(), a.sin()) * rr;
            m.colored_vertex(q, col(q));
        }
    }
    for k in 0..SEG {
        let k1 = (k + 1) % SEG;
        m.add_triangle(0, 1 + k, 1 + k1);
    }
    for ring in 1..RINGS {
        let a0 = 1 + (ring - 1) * SEG;
        let b0 = 1 + ring * SEG;
        for k in 0..SEG {
            let k1 = (k + 1) % SEG;
            m.add_triangle(a0 + k, b0 + k, b0 + k1);
            m.add_triangle(a0 + k, b0 + k1, a0 + k1);
        }
    }
    Shape::mesh(m)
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

/// The Tone workbench, drawn inside the right-hand column's scroll area.
pub fn workbench(ui: &mut Ui, st: &mut State, v: &View) -> Vec<Action> {
    let mut out = Vec::new();
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 14.0;
        header(ui, st, v, &mut out);
        let sel = PAGES.iter().position(|p| p.1 == st.page).unwrap_or(0);
        if let Some(i) = widgets::segmented(ui, v.t, &PAGES.map(|p| p.0), sel, 32.0, true) {
            st.page = PAGES[i].1;
        }
        match st.page {
            Page::Chain => {
                chain(ui, st, v, &mut out);
                let b = st.sel;
                editor(ui, st, v, &mut out, b);
            }
            Page::Library => library(ui, st, v, &mut out, None),
            page => {
                for b in page.blocks() {
                    editor(ui, st, v, &mut out, *b);
                }
                if let Some(tab) = page.library() {
                    library(ui, st, v, &mut out, Some(tab));
                }
            }
        }
    });
    out
}

fn header(ui: &mut Ui, st: &mut State, v: &View, out: &mut Vec<Action>) {
    let t = v.t;
    panel(ui, t, t.line, |ui| {
        let tones: Vec<String> = v.library.map(|l| l.tones.clone()).unwrap_or_default();
        ui.horizontal(|ui| {
            caps(ui, "TONE", t.dim);
            let fav = v.tone.favourite;
            let (r, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
            star_shape(ui.painter(), r.center(), 9.0, if fav { t.accent } else { t.dim }, fav);
            if resp.on_hover_text(if fav { "Favourite (click to clear)" } else { "Mark as a favourite" }).clicked() {
                out.push(set("favourite", json!(!fav)));
            }
            match v.owner {
                Some(_) if v.group.is_some() => {
                    ui.label(RichText::new(format!("Group {}'s tone", v.group.unwrap_or_default())).font(fonts::semi(12.0)).color(t.accent));
                    dim(ui, t, "part of the group's stack · every guitar in the group plays through it");
                }
                Some((name, true)) => {
                    ui.label(RichText::new(format!("{name}'s own tone")).font(fonts::semi(12.0)).color(t.accent));
                    dim(ui, t, "changes stay on this track · its takes play through it");
                    let (label, tip) = match v.under {
                        Some(g) => ("Use the group's tone", format!("Drop this track's own settings and play group {g}'s tone again")),
                        None => ("Use shared tone", "Drop this track's own settings and play the shared tone again".to_string()),
                    };
                    if widgets::pill_small(ui, t, label).on_hover_text(tip).clicked() {
                        out.push(Action::Run(Command::ClearTrackTone { track: name.to_string() }));
                    }
                }
                Some((name, false)) => {
                    ui.label(RichText::new(name).font(fonts::semi(12.0)).color(t.text));
                    dim(ui, t, "shared tone · the first change here becomes this track's own");
                }
                None => dim(ui, t, &format!("Shared tone · {} saved in the album's tones folder · changes save as you make them", tones.len())),
            }
        });
        let bar = profiles::Bar {
            t,
            what: "tone",
            current: Some(&v.tone.name),
            list: &tones,
            changed: false,
            autosaved: true,
            can_new: true,
            overwrites: false,
            width: 260.0,
        };
        let act = profiles::bar(ui, &mut st.profiles, "tone", &bar).and_then(|a| match a {
            profiles::Act::Pick(name) => Some(Action::Load(Command::OpenTone { name })),
            profiles::Act::New(name) => Some(Action::Load(Command::NewTone { name, copy: false })),
            profiles::Act::SaveAs(name) => Some(Action::Run(Command::NewTone { name, copy: true })),
            profiles::Act::Rename(name) => Some(Action::Run(Command::RenameTone { name })),
            profiles::Act::Save => None,
        });
        if let Some(a) = act {
            out.push(a);
            out.push(Action::Rescan);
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
    let cap = |info: Option<&CaptureInfo>, c: &aquafire_studio_model::tone::Capture, what: &str| -> (String, String, bool) {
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
            // The amp knobs that are off flat, then what else there is.
            let e = &tn.eq;
            let mut parts = Vec::new();
            for (n, k) in [("bass", StackKnob::Bass), ("mid", StackKnob::Mid), ("treble", StackKnob::Treble)] {
                if let Some(x) = k.get(e).filter(|x| x.abs() >= 0.05) {
                    parts.push(format!("{n} {}", db0(x)));
                }
            }
            let n = e.bands.iter().filter(|b| b.active()).count();
            parts.push(if n == 0 { "flat".into() } else { format!("{n} band{}", if n == 1 { "" } else { "s" }) });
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
        Block::Spread => ("Spread".into(), format!("width {:.0} · {:.0} ms · drift {:.0}", tn.spread.width * 100.0, tn.spread.time_ms, tn.spread.drift * 100.0), t.blue, false),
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
            crate::widgets::card_fold(ui, t, "Signal chain", true);
            dim(ui, t, "top to bottom, left to right: the way your guitar goes through it");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| dim(ui, t, "click to edit · 1–9, 0 select · B switches it"));
        });
        if crate::widgets::folded(ui) {
            return;
        }
        const RH: f32 = 68.0;
        const RG: f32 = 18.0;
        const LABEL_W: f32 = 96.0;
        const GAP: f32 = 20.0;
        let stages: [Stage; 4] = [
            ("FRONT", "before the amp", t.dim, &[(Block::Gate, 196.0), (Block::Comp, 214.0), (Block::Boost, 196.0), (Block::Phaser, 226.0), (Block::Pedal, 230.0)]),
            ("AMP", "capture + EQ", t.accent, &[(Block::Amp, 430.0), (Block::Eq, 270.0)]),
            ("CAB", "speaker IRs", t.orange, &[(Block::Cab, 430.0)]),
            ("EFFECTS", "after the cab", t.dim, &[(Block::Spread, 250.0), (Block::Echo, 250.0), (Block::Room, 250.0)]),
        ];
        let w = ui.available_width();
        // The hardware look puts each row's label above it, so the blocks get the width.
        let hw = crate::hw::on();
        let (rg, top, spine_x) = if hw { (34.0, 22.0, 18.0) } else { (RG, 0.0, LABEL_W + 16.0) };
        let x0 = spine_x + 24.0;
        let natural = stages.iter().map(|s| s.3.iter().map(|b| b.1).sum::<f32>() + GAP * (s.3.len() as f32 - 1.0)).fold(0.0, f32::max) + 54.0;
        let k = ((w - x0) / natural).min(1.0);
        let h = top + 4.0 * RH + 3.0 * rg;
        let (area, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
        let p = ui.painter().clone();
        let line = if hw { mix(t.panel, Color32::BLACK, 0.30) } else { mix(t.dim, t.panel, 0.45) };
        let cable = Stroke::new(3.0, line);
        let cap = |c: Pos2, name: &str| {
            if hw {
                // A metal jack, lit in the LED colour.
                p.circle_filled(c + Vec2::new(0.0, 2.0), 17.0, Color32::from_black_alpha(110));
                p.circle_filled(c, 17.0, Color32::from_rgb(0x9c, 0x9a, 0x92));
                p.circle_filled(c + Vec2::new(-1.0, -1.5), 15.0, Color32::from_rgb(0xc9, 0xc6, 0xbb));
                p.circle_filled(c, 13.5, crate::hw::tone(t, -0.72));
                p.circle_stroke(c, 17.0, Stroke::new(1.0, crate::hw::edge(t)));
                p.text(c, Align2::CENTER_CENTER, name, fonts::semi(10.0), crate::hw::led_color(t));
                return;
            }
            p.circle_filled(c, 17.0, t.panel);
            p.circle_stroke(c, 17.0, Stroke::new(2.0, t.dim));
            p.text(c, Align2::CENTER_CENTER, name, fonts::semi(10.0), t.bright);
        };
        let spine = area.left() + spine_x;
        let row_y = |i: usize| area.top() + top + i as f32 * (RH + rg);
        p.line_segment([Pos2::new(spine, row_y(0) + RH / 2.0), Pos2::new(spine, row_y(3) + RH / 2.0)], cable);
        let mut out_at = Pos2::ZERO;
        for (i, (label, note, col, blocks)) in stages.iter().enumerate() {
            let y = row_y(i);
            let cy = y + RH / 2.0;
            if hw {
                let lr = crate::hw::engrave(&p, t, Pos2::new(area.left() + x0, y - 13.0), label, 10.0);
                p.text(Pos2::new(lr.right() + 10.0, y - 13.0), Align2::LEFT_CENTER, *note, fonts::ui(11.0), t.dim);
            } else {
                p.text(Pos2::new(area.left(), cy - 8.0), Align2::LEFT_CENTER, *label, fonts::semi(12.0), *col);
                p.text(Pos2::new(area.left(), cy + 10.0), Align2::LEFT_CENTER, *note, fonts::ui(11.0), t.dim);
            }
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
            p.line_segment([Pos2::new(spine, cy), Pos2::new(area.left() + x0, cy)], cable);
            if last {
                out_at = Pos2::new(end + GAP + 17.0, cy);
                p.line_segment([Pos2::new(end, cy), Pos2::new(out_at.x - 17.0, cy)], cable);
            }
            if i > 0 {
                let ay = y - rg / 2.0;
                p.add(Shape::convex_polygon(vec![Pos2::new(spine - 7.0, ay - 4.0), Pos2::new(spine + 7.0, ay - 4.0), Pos2::new(spine, ay + 5.0)], line, Stroke::NONE));
            }
            // The gaps between blocks show the cable.
            let mut gx = area.left() + x0;
            for (j, (_, bw)) in blocks.iter().enumerate() {
                gx += bw * k;
                if j + 1 < blocks.len() {
                    p.line_segment([Pos2::new(gx, cy), Pos2::new(gx + GAP * k, cy)], cable);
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
    if crate::hw::on() {
        hw_block(ui, p, r, b, (&name, &sub, col, empty), on, sel, resp.hovered(), v, out);
        return;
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
    let key = BLOCKS.iter().position(|x| *x == b).filter(|i| *i < 10).map(|i| ((i + 1) % 10).to_string()).unwrap_or_default();
    let clip = p.with_clip_rect(r.shrink(2.0));
    let tx = r.left() + 27.0;
    clip.text(Pos2::new(tx, r.top() + 23.0), Align2::LEFT_CENTER, &key, fonts::mono(11.0), t.dim);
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

/// A chain block in the hardware look: a raised face (pressed in when off), a lit strip in the
/// block's colour, and an LED that switches it (BASELINE › Changes › Tone workbench as hardware).
#[allow(clippy::too_many_arguments)]
fn hw_block(ui: &mut Ui, p: &egui::Painter, r: Rect, b: Block, (name, sub, col, empty): (&str, &str, Color32, bool), on: bool, sel: bool, hot: bool, v: &View, out: &mut Vec<Action>) {
    let t = v.t;
    if empty {
        p.extend(crate::hw::glass_face(t, r));
        p.extend(crate::hw::glass_rim(t, r));
        dashed_rect(p, r.shrink(4.0), Stroke::new(1.0, mix(t.dim, t.bg, 0.45)));
    } else {
        crate::hw::button(p, t, r, !on, hot, None);
    }
    if sel {
        p.rect_stroke(r.expand(2.5), CornerRadius::same(8), Stroke::new(2.0, t.accent), StrokeKind::Outside);
    }
    let strip = Rect::from_min_size(Pos2::new(r.left() + 10.0, r.top() + 12.0), Vec2::new(4.0, r.height() - 24.0));
    if on {
        p.rect_filled(strip.expand(2.0), CornerRadius::same(3), col.gamma_multiply(0.22));
        p.rect_filled(strip, CornerRadius::same(2), col);
    } else {
        p.rect_filled(strip, CornerRadius::same(2), mix(col, t.bg, 0.78));
    }
    let key = BLOCKS.iter().position(|x| *x == b).filter(|i| *i < 10).map(|i| ((i + 1) % 10).to_string()).unwrap_or_default();
    p.text(Pos2::new(r.right() - 19.0, r.bottom() - 17.0), Align2::CENTER_CENTER, &key, fonts::mono(11.0), t.dim);
    let clip = p.with_clip_rect(Rect::from_min_max(r.min + Vec2::splat(2.0), Pos2::new(r.right() - 32.0, r.bottom() - 2.0)));
    let ink = if on { crate::hw::button_ink(t) } else { t.dim };
    let tx = r.left() + 24.0;
    let name = if name == "Compressor" { "Comp" } else { name };
    clip.text(Pos2::new(tx, r.top() + 23.0), Align2::LEFT_CENTER, name, fonts::heading(16.0), ink);
    clip.text(Pos2::new(tx, r.top() + 47.0), Align2::LEFT_CENTER, sub, fonts::mono(11.0), if on { t.text } else { t.dim });
    if !empty && let Some(path) = b.on_path() {
        let c = Pos2::new(r.right() - 19.0, r.top() + 22.0);
        let lr = ui.interact(Rect::from_center_size(c, Vec2::splat(30.0)), ui.make_persistent_id(("tone_led", b as u8)), Sense::click()).on_hover_text(if on { "On (click to bypass)" } else { "Bypassed (click to switch on)" });
        crate::hw::led(p, c, if lr.hovered() { 5.0 } else { 4.5 }, crate::hw::led_color(t), on);
        if lr.clicked() {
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
    crate::widgets::hw_toggle(ui, t, text, on, 30.0)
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
fn editor(ui: &mut Ui, st: &mut State, v: &View, out: &mut Vec<Action>, b: Block) {
    let t = v.t;
    let tn = v.tone;
    let (_, _, col, _) = describe(b, v);
    panel(ui, t, col, |ui| {
        let title = match b {
            Block::Io => "INPUT / OUTPUT",
            Block::Gate => "NOISE GATE",
            Block::Comp => "COMPRESSOR · SUSTAIN",
            Block::Boost => "BOOST · TIGHT",
            Block::Phaser => "PHASER",
            Block::Pedal => "PEDAL · NAM CAPTURE",
            Block::Amp => "AMP",
            Block::Eq => "EQ · AFTER THE AMP",
            Block::Cab => "CAB · SPEAKER IRS",
            Block::Echo => "ECHO · IN TIME WITH THE SONG",
            Block::Room => "ROOM",
            Block::Spread => "SPREAD · ONE GUITAR ACROSS BOTH SPEAKERS",
        };
        ui.horizontal(|ui| {
            if crate::hw::on() {
                crate::widgets::card_fold(ui, t, title, true);
            } else {
                caps(ui, title, col);
            }
            if let Some(path) = b.on_path() {
                let on = b.is_on(tn);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let clicked = if crate::hw::on() {
                        widgets::hw_button(ui, t, "Bypass (B)", Some(on), !on, 30.0, true).on_hover_text(if on { "On: click to bypass" } else { "Bypassed: click to switch on" }).clicked()
                    } else {
                        widgets::pill(ui, t, if on { "Bypass (B)" } else { "Switch on (B)" }).clicked()
                    };
                    if clicked {
                        out.push(set(path, json!(!on)));
                    }
                });
            }
        });
        if crate::hw::on() && crate::widgets::folded(ui) {
            return;
        }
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
            Block::Pedal | Block::Amp if crate::hw::on() => amp_unit(ui, b, v, out),
            Block::Pedal | Block::Amp => capture_editor(ui, b, col, v, out),
            Block::Eq => {
                dim(ui, t, "A parametric EQ after the amp and before the cabinet: up to eight bands, each a cut, shelf, bell or notch at any frequency. The amp's Bass, Middle and Treble knobs and its two cuts move the first band of their kind.");
                let mut cmds = Vec::new();
                crate::eq::editor(ui, t, &tn.eq, "tone", "Heard as you play, and on the track's recorded guitar.", col, v.sample_rate, &mut st.eq, &mut cmds);
                out.extend(cmds.iter().filter_map(eq_action));
                if (tn.eq.bands != amp_stack() || tn.eq.gain_db != 0.0) && widgets::pill_small(ui, t, "Back to the amp's five").on_hover_text("Low cut, bass, middle, treble and high cut, all flat, and the level at 0").clicked() {
                    out.push(set("eq.gain_db", json!(0.0)));
                    out.push(set("eq.bands", serde_json::to_value(amp_stack()).unwrap_or_default()));
                }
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
            Block::Spread => {
                let s = &tn.spread;
                knob_row(ui, t, col, &[
                    ("Width", s.width, 0.0, 1.0, 0.6, format!("{:.0}", s.width * 100.0), "spread.width"),
                    ("Time", s.time_ms, 5.0, 40.0, 14.0, format!("{:.0} ms", s.time_ms), "spread.time_ms"),
                    ("Drift", s.drift, 0.0, 1.0, 0.5, format!("{:.0}", s.drift * 100.0), "spread.drift"),
                    ("Tone", s.tone_hz, 1500.0, 12000.0, 6000.0, hz(s.tone_hz), "spread.tone_hz"),
                ], out);
                ui.add_space(6.0);
                ui.label(RichText::new("Makes the left and right speakers differ, so the guitar fills the space between and beyond them. In mono it is the plain guitar.").font(fonts::ui(12.0)).color(t.dim));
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
                let lv = aquafire_studio_devices::level_db(v.rig, c.level, Some(i));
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

/// Text with extra letter spacing (`em` of the font size), placed by `anchor`.
fn spaced(p: &egui::Painter, pos: Pos2, anchor: Align2, text: &str, font: egui::FontId, color: Color32, em: f32) -> Rect {
    let mut job = egui::text::LayoutJob::default();
    let size = font.size;
    job.append(text, 0.0, egui::TextFormat { font_id: font, color, extra_letter_spacing: size * em, ..Default::default() });
    let g = p.layout_job(job);
    let r = anchor.anchor_size(pos, g.size());
    p.galley(r.min, g, color);
    r
}

/// Names with the words they all start with taken off ("Mesa Mark IIC+ Rock" → "Rock").
fn trim_shared(names: &[&str]) -> Vec<String> {
    let words: Vec<Vec<&str>> = names.iter().map(|n| n.split_whitespace().collect()).collect();
    let mut k = 0;
    while names.len() > 1 && words.iter().all(|w| w.len() > k + 1 && w[k] == words[0][k]) {
        k += 1;
    }
    words.iter().map(|w| w[k..].join(" ")).collect()
}

/// An engraved label at the start of a row, `w` wide.
fn row_label(ui: &mut Ui, t: &Theme, text: &str, w: f32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 32.0), Sense::hover());
    crate::hw::engrave(ui.painter(), t, Pos2::new(r.left(), r.center().y), text, 10.0);
}

/// One LED ladder: 32 segments over −60…0 dB, yellow from −12, red from −3.
/// A cut slider, drawn as the app's sliders are: the cut-away side filled, a light thumb. Log scale between `lo` and
/// `hi`; drag, double-click resets. `low` lights the left side (a low cut).
#[allow(clippy::too_many_arguments)]
fn cut_slider(ui: &mut Ui, t: &Theme, label: &str, v: f32, lo: f32, hi: f32, default: f32, low: bool, w: f32) -> Option<f32> {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 42.0), Sense::click_and_drag());
    let resp = resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal).on_hover_text("Drag left or right · double-click resets");
    let track = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + 27.0), Pos2::new(rect.right(), rect.top() + 33.0));
    let to_f = |x: f32| ((x / lo).ln() / (hi / lo).ln()).clamp(0.0, 1.0);
    let from_f = |f: f32| lo * (hi / lo).powf(f.clamp(0.0, 1.0));
    let mut out = None;
    if (resp.dragged() || resp.drag_started())
        && let Some(pp) = resp.interact_pointer_pos()
    {
        let nv = from_f((pp.x - track.left()) / track.width());
        if (nv - v).abs() > 0.01 {
            out = Some(nv);
        }
    }
    if resp.double_clicked() {
        out = Some(default);
    }
    let shown = out.unwrap_or(v);
    let p = ui.painter();
    let g = crate::fl::caps(p, label, 10.0, t.dim);
    p.galley(Pos2::new(rect.left(), rect.top() + 9.0 - g.size().y / 2.0), g, t.dim);
    p.text(Pos2::new(rect.right(), rect.top() + 9.0), Align2::RIGHT_CENTER, hz(shown), fonts::mono(12.0), t.text);
    // The app's slider: the cut-away side filled, a light thumb.
    let hot = resp.hovered() || resp.dragged();
    let led = crate::hw::led_color(t);
    let fill = if hot { mix(led, Color32::WHITE, 0.15) } else { led };
    crate::fl::slider(p, t, track, if low { 0.0 } else { 1.0 }, to_f(shown), fill, 5.0, Vec2::new(7.0, 15.0));
    out
}

/// The Amp (or Pedal) editor as one rack unit (BASELINE › Changes › "Tone workbench as
/// hardware"; design board "Amp · B Rack preamp (A2)").
fn amp_unit(ui: &mut Ui, b: Block, v: &View, out: &mut Vec<Action>) {
    let t = v.t;
    let tn = v.tone;
    let amp = b == Block::Amp;
    let (c, info, key) = if amp { (&tn.amp, v.amp, "amp") } else { (&tn.pedal, v.pedal, "pedal") };
    let Some(i) = info else {
        let msg = match &c.model {
            Some(m) => format!("{} couldn't be loaded. Pick another capture in the library below.", m.display()),
            None => format!("No {key} capture yet. Pick one in the library below: .nam files go in the album's amps folder."),
        };
        ui.label(RichText::new(msg).font(fonts::ui(13.0)).color(t.dim));
        return;
    };
    let model = c.model.as_deref();
    // The other captures in the loaded one's folder, by name.
    let mut sibs: Vec<(&Path, &CaptureInfo)> = Vec::new();
    let mut here: Option<String> = None;
    if let (Some(lib), Some(m)) = (v.library, model)
        && let Some(me) = lib.captures.iter().find(|x| same_file(m, &x.rel, v.album))
    {
        here = Some(me.rel.display().to_string());
        let dir = me.rel.parent();
        sibs = lib.captures.iter().filter(|x| x.rel.parent() == dir).filter_map(|x| x.info.as_ref().ok().map(|i| (x.rel.as_path(), i))).collect();
        sibs.sort_by_key(|s| s.1.name.to_lowercase());
    }
    let pos = sibs.iter().position(|(p, _)| model.is_some_and(|m| same_file(m, p, v.album)));
    let folder = model.and_then(|m| m.parent()).and_then(|d| d.file_name()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let plays = aquafire_studio_devices::level_db(v.rig, c.level, Some(i));

    // The display.
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 174.0), Sense::hover());
    let p = ui.painter();
    // A readout like the toolbar's: the flat CRT face, cream text, grey captions.
    crate::fl::lcd_at(p, t, r, true);
    let led = t.lt;
    let soft = mix(t.lt, t.lcd, 0.35);
    let label_ink = t.dim;
    let x = r.left() + 16.0;
    let mut where_ = format!("{} › {}", if amp { "AMPS" } else { "PEDALS" }, folder.to_uppercase());
    if let (Some(k), n) = (pos, sibs.len())
        && n > 1
    {
        where_ += &format!(" · {} OF {n}", k + 1);
    }
    let big = if plays.abs() < 0.05 { "0.0".to_string() } else { format!("{plays:+.1}").replace('-', "−") };
    let br = p.text(Pos2::new(r.right() - 16.0, r.top() + 48.0), Align2::RIGHT_CENTER, &big, fonts::mono(44.0), led);
    spaced(p, Pos2::new(r.right() - 16.0, r.top() + 18.0), Align2::RIGHT_CENTER, "PLAYS AT · DB", fonts::bold(10.0), label_ink, 0.08);
    let left = p.with_clip_rect(Rect::from_min_max(r.min, Pos2::new(br.left() - 14.0, r.bottom())));
    spaced(&left, Pos2::new(x, r.top() + 18.0), Align2::LEFT_CENTER, &where_, fonts::bold(10.0), label_ink, 0.08);
    left.text(Pos2::new(x, r.top() + 48.0), Align2::LEFT_CENTER, &i.name, fonts::heading(30.0), led);
    let mut facts = Vec::new();
    if let Some(tt) = &i.tone_type {
        facts.push(tt.replace('_', " "));
    }
    match i.includes_cab {
        Some(true) => facts.push("includes a cab".into()),
        Some(false) => facts.push(if amp { "amp only".into() } else { "pedal".into() }),
        None => {}
    }
    facts.push(i.architecture.clone());
    facts.push(format!("{:.0}k", i.sample_rate / 1000.0));
    left.text(Pos2::new(x, r.top() + 78.0), Align2::LEFT_CENTER, facts.join(" · ").to_uppercase(), fonts::mono(11.0), soft);
    let mut who = Vec::new();
    if let Some(m) = &i.modeled_by {
        who.push(format!("by {m}"));
    } else if let Some(g) = &i.gear {
        who.push(g.clone());
    }
    if let Some(l) = i.loudness {
        who.push(format!("loudness {}", db(l)));
    }
    if let Some(d) = i.input_dbu {
        who.push(format!("calibrated {d:+.1} dBu"));
    }
    left.text(Pos2::new(x, r.top() + 94.0), Align2::LEFT_CENTER, who.join(" · ").to_uppercase(), fonts::mono(11.0), soft);
    let on = b.is_on(tn);
    let meters = [("GUITAR", v.levels[0]), ("INTO", if on && amp { v.levels[1] } else { -120.0 }), ("OUT", if on && amp { v.levels[2] } else { -120.0 })];
    let meters = if amp { &meters[..] } else { &meters[..1] };
    for (k, (name, lv)) in meters.iter().enumerate() {
        let y = r.top() + 120.0 + k as f32 * 17.0;
        spaced(p, Pos2::new(x, y), Align2::LEFT_CENTER, name, fonts::bold(10.0), label_ink, 0.08);
        let bar = Rect::from_min_max(Pos2::new(x + 58.0, y - 3.5), Pos2::new(r.right() - 76.0, y + 3.5));
        let n = ((bar.width() + 1.0) / 8.0).floor().max(8.0) as usize;
        // The app's meter, with unlit segments light enough to show on the dark face.
        let (level, sw) = (((*lv + 60.0) / 60.0).clamp(0.0, 1.0), (bar.width() - (n as f32 - 1.0)) / n as f32);
        for k in 0..n {
            let lit = level * n as f32 >= k as f32 + 0.5;
            let col = if !lit { mix(t.lcd, t.lt, 0.10) } else if k + n / 8 >= n { t.accent } else { t.ok };
            let sx = bar.left() + k as f32 * (sw + 1.0);
            p.rect_filled(Rect::from_min_max(Pos2::new(sx, bar.top()), Pos2::new(sx + sw, bar.bottom())), CornerRadius::ZERO, col);
        }
        let txt = if *lv <= -90.0 { "−∞ dB".to_string() } else { format!("{lv:.0} dB").replace('-', "−") };
        p.text(Pos2::new(r.right() - 16.0, y), Align2::RIGHT_CENTER, txt, fonts::mono(11.0), led);
    }

    // The knobs, spread across.
    let e = &tn.eq;
    let mut ks: Vec<(&str, f32, f32, f32, String, String)> = vec![("Gain", c.input_db, -24.0, 24.0, db(c.input_db), format!("{key}.input_db"))];
    if amp {
        for (label, k, path) in [("Bass", StackKnob::Bass, "eq.bass_db"), ("Middle", StackKnob::Mid, "eq.mid_db"), ("Treble", StackKnob::Treble, "eq.treble_db")] {
            let x = k.get(e).unwrap_or(0.0);
            ks.push((label, x, -12.0, 12.0, db(x), path.into()));
        }
    }
    ks.push(("Master", c.output_db, -24.0, 24.0, db(c.output_db), format!("{key}.output_db")));
    let n = ks.len() as f32;
    let gap = if amp { ((w - 84.0 * n) / (n - 1.0)).max(8.0) } else { 40.0 };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (label, val, lo, hi, text, path) in &ks {
            if let Some(nv) = knob(ui, t, label, *val, *lo, *hi, 0.0, text, t.accent) {
                if path.starts_with("eq.") && !e.on {
                    out.push(set("eq.on", json!(true)));
                }
                out.push(set(path, num(nv)));
            }
        }
    });

    // The cuts.
    if amp {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 28.0;
            let sw = (w - 28.0) / 2.0;
            // A cut the EQ does not have (or has switched off) shows where it does nothing.
            for (label, val, lo, hi, def, low, path) in [("Low cut", StackKnob::LowCut.get(e).unwrap_or(20.0), 20.0, 300.0, 80.0, true, "eq.low_cut_hz"), ("High cut", StackKnob::HighCut.get(e).unwrap_or(16000.0), 2000.0, 16000.0, 9000.0, false, "eq.high_cut_hz")] {
                if let Some(nv) = cut_slider(ui, t, label, val, lo, hi, def, low, sw) {
                    if !e.on {
                        out.push(set("eq.on", json!(true)));
                    }
                    out.push(set(path, num(nv)));
                }
            }
        });
    }

    // Level.
    let sel = match c.level {
        CaptureLevel::Raw => 0,
        CaptureLevel::Normalized => 1,
        CaptureLevel::Calibrated => 2,
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        row_label(ui, t, "Level", 64.0);
        for (k, name) in ["Raw", "Normalized", "Calibrated"].iter().enumerate() {
            if widgets::hw_button(ui, t, name, Some(sel == k), sel == k, 32.0, true).clicked() && sel != k {
                out.push(set(&format!("{key}.level"), json!(["raw", "normalized", "calibrated"][k])));
            }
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

    // The folder's other captures, star and Remove.
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        row_label(ui, t, "Folder", 64.0);
        let names: Vec<&str> = sibs.iter().map(|s| s.1.name.as_str()).collect();
        let short = trim_shared(&names);
        // As many as fit, starting just before the loaded one; the rest are in the library.
        let mut shown = 0;
        let first = pos.unwrap_or(0).saturating_sub(1);
        for (k, ((rel, _), name)) in sibs.iter().zip(&short).enumerate().skip(first) {
            let bw = ui.painter().layout_no_wrap(name.clone(), fonts::semi(12.0), t.text).size().x + 52.0;
            if ui.available_width() - bw < 190.0 {
                break;
            }
            let this = pos == Some(k);
            if widgets::hw_button(ui, t, name, Some(this), this, 32.0, true).on_hover_text(names[k]).clicked() && !this {
                out.push(Action::Load(Command::LoadCapture { slot: key.into(), path: rel.display().to_string() }));
            }
            shown += 1;
        }
        if sibs.len() > shown {
            ui.label(RichText::new(format!("+{}", sibs.len() - shown)).font(fonts::ui(12.0)).color(t.dim)).on_hover_text("The rest of this folder is in the library below");
        }
        if sibs.len() < 2 {
            dim(ui, t, "the only capture in its folder");
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::hw_button(ui, t, "Remove", None, false, 32.0, true).clicked() {
                out.push(Action::Load(Command::LoadCapture { slot: key.into(), path: "none".into() }));
            }
            if let Some(k) = &here {
                let starred = v.starred.contains(k);
                if widgets::hw_button(ui, t, "★", Some(starred), starred, 32.0, true).on_hover_text(if starred { "Starred (S): click to unstar" } else { "Star this capture (S)" }).clicked() {
                    out.push(Action::Star(k.clone()));
                }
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

/// The library card. `fixed` shows one tab without the tab switch (under a part's editors).
fn library(ui: &mut Ui, st: &mut State, v: &View, out: &mut Vec<Action>, fixed: Option<LibTab>) {
    match fixed {
        Some(tab) => {
            let keep = std::mem::replace(&mut st.tab, tab);
            library_card(ui, st, v, out, false);
            if st.tab == tab {
                st.tab = keep;
            }
        }
        None => library_card(ui, st, v, out, true),
    }
}

fn library_card(ui: &mut Ui, st: &mut State, v: &View, out: &mut Vec<Action>, tabs: bool) {
    let t = v.t;
    panel(ui, t, t.line, |ui| {
        ui.horizontal(|ui| {
            crate::widgets::card_fold(ui, t, if tabs { "Library" } else { ["Amps", "Pedals", "Cabs", "TONE3000"][st.tab as usize] }, true);
            let tab = st.tab as usize;
            if tabs && let Some(i) = widgets::segmented(ui, t, &["Amps", "Pedals", "Cabs", "TONE3000"], tab, 30.0, false) {
                st.tab = [LibTab::Amps, LibTab::Pedals, LibTab::Cabs, LibTab::Tone3000][i];
            }
            if st.tab == LibTab::Tone3000 {
                ui.add_space((ui.available_width() - 230.0).max(0.0));
            } else {
                ui.add(egui::TextEdit::singleline(&mut st.search).hint_text("Search name, gear, who captured it…").desired_width((ui.available_width() - 230.0).max(120.0)));
            }
            let dir = v.album.join(if st.tab == LibTab::Cabs || (st.tab == LibTab::Tone3000 && st.t3k.kind.is_ir()) { aquafire_studio_model::tone::CABS_DIR } else { aquafire_studio_model::tone::AMPS_DIR });
            if widgets::pill(ui, t, "Open folder").clicked() {
                out.push(Action::OpenFolder(dir));
            }
            if widgets::pill(ui, t, "Rescan").clicked() {
                out.push(Action::Rescan);
            }
        });
        if crate::widgets::folded(ui) {
            return;
        }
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
    /// The capture port the guitar input (or the armed track's own input) is connected to.
    pub port: Option<&'a str>,
    /// The armed audio track, and the interface input it records as it is (a microphone),
    /// if it does. `inputs` is how many there are to pick from.
    pub armed: Option<&'a str>,
    pub line: Option<u8>,
    pub inputs: u8,
    pub running: bool,
    /// Peaks in dBFS (short decay), and the input's slow peak for the level advice.
    pub in_db: f32,
    pub out_db: f32,
    pub in_hold_db: f32,
    pub gate_open: bool,
}

/// A reading that jitters, shown calmly: what is shown changes only once the new reading has
/// lasted `dwell_s`, so a level hovering at a threshold does not make the card flicker.
fn settled<T: Clone + PartialEq + Send + Sync + 'static>(ui: &Ui, key: &'static str, now: T, dwell_s: f64) -> T {
    let id = ui.scope_id().with(("settled", key));
    let time = ui.input(|i| i.time);
    // (shown, the reading waiting to replace it, since when it has been waiting)
    let (shown, waiting, since): (T, T, f64) = ui.data(|d| d.get_temp(id)).unwrap_or((now.clone(), now.clone(), time));
    let next = if now == shown {
        (shown, now, time)
    } else if now != waiting {
        (shown, now, time)
    } else if time - since >= dwell_s {
        (now.clone(), now, time)
    } else {
        (shown, waiting, since)
    };
    ui.data_mut(|d| d.insert_temp(id, next.clone()));
    next.0
}

fn meter(ui: &mut Ui, t: &Theme, name: &'static str, dbfs: f32, color: Color32) {
    ui.horizontal(|ui| {
        ui.set_height(20.0);
        ui.label(RichText::new(name).font(fonts::semi(11.0)).color(t.dim).extra_letter_spacing(1.0));
        let w = (ui.available_width() - 80.0).max(60.0);
        let (r, _) = ui.allocate_exact_size(Vec2::new(w, 14.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(r, CornerRadius::same(3), t.inp);
        let x = |d: f32| r.left() + r.width() * ((d + 60.0) / 60.0).clamp(0.0, 1.0);
        let fill = Rect::from_min_max(r.min, Pos2::new(x(dbfs), r.bottom()));
        let col = if dbfs > -1.0 { t.rec } else { color };
        if dbfs > -60.0 {
            p.rect_filled(fill, CornerRadius::same(3), col);
        }
        let mark = x(-12.0);
        p.line_segment([Pos2::new(mark, r.top() - 3.0), Pos2::new(mark, r.bottom() + 3.0)], Stroke::new(2.0, mix(t.bright, t.panel, 0.5)));
        // The number: whole dB, the loudest of the last moment, and silence below −60 (hum
        // and hiss are not worth reading out).
        let id = ui.scope_id().with(("meter-read", name));
        let time = ui.input(|i| i.time);
        let (mut read, mut at): (f32, f64) = ui.data(|d| d.get_temp(id)).unwrap_or((dbfs, time));
        let whole = dbfs.round();
        if whole > read || time - at > 0.6 {
            (read, at) = (whole, time);
        }
        ui.data_mut(|d| d.insert_temp(id, (read, at)));
        let txt = if read <= -60.0 { "  −∞ dB".to_string() } else { format!("{read:>4.0} dB").replace('-', "−") };
        ui.label(RichText::new(txt).font(fonts::mono(12.0)).color(if read <= -60.0 { t.dim } else { t.bright }));
    });
}

pub enum InputAction {
    Run(Command),
}

/// What a track made here records: the guitar input through the tone, or one of the
/// interface's inputs as it is (a microphone). One row of buttons.
pub fn input_row(ui: &mut Ui, t: &Theme, name: &str, line: Option<u8>, inputs: u8) -> Vec<Command> {
    let mut out = Vec::new();
    ui.horizontal_wrapped(|ui| {
        dim(ui, t, &format!("{name} records"));
        if widgets::fl_button(ui, t, "Guitar amp", Some(line.is_none()), crate::fl::Face::Up, 24.0).on_hover_text("The guitar input, played through the tone").clicked() && line.is_some() {
            out.push(Command::SetTrackInput { track: name.to_string(), input: None });
        }
        for n in 1..=inputs.max(2) {
            if widgets::fl_button(ui, t, &format!("Input {n}"), Some(line == Some(n)), crate::fl::Face::Up, 24.0).on_hover_text(format!("The interface's input {n} as it is: a microphone or a line, with no amp")).clicked() && line != Some(n) {
                out.push(Command::SetTrackInput { track: name.to_string(), input: Some(n) });
            }
        }
    });
    out
}

/// The inspector's Input card in Tone mode.
pub fn input_card(ui: &mut Ui, v: &InputView) -> Vec<InputAction> {
    let t = v.t;
    let mut out = Vec::new();
    widgets::card(ui, t, |ui| {
        ui.horizontal(|ui| {
            crate::widgets::card_fold(ui, t, "Input", true);
            let port = v.port.map(|p| p.rsplit(':').next().unwrap_or(p).to_string()).unwrap_or_else(|| "not connected".into());
            dim(ui, t, &port);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let on = v.rig.monitor;
                let r = widgets::fl_button(ui, t, if on { "Monitoring on (M)" } else { "Monitoring off (M)" }, Some(on), crate::fl::Face::Up, 26.0);
                if r.on_hover_text(if v.line.is_some() { "Hear the microphone as it is" } else { "Hear your guitar through the tone" }).clicked() {
                    out.push(InputAction::Run(Command::SetMonitor { on: Some(!on), db: None }));
                }
            });
        });
        if crate::widgets::folded(ui) {
            return;
        }
        // What the armed track records: the guitar through the tone, or an input as it is.
        if let Some(name) = v.armed {
            for cmd in input_row(ui, t, name, v.line, v.inputs) {
                out.push(InputAction::Run(cmd));
            }
        }
        if let Some(n) = v.line {
            meter(ui, t, "IN ", v.in_db, t.ok);
            let level = if v.in_hold_db > -3.0 {
                3
            } else if v.in_hold_db >= -24.0 {
                2
            } else if v.in_hold_db >= -50.0 {
                1
            } else {
                0
            };
            let level = if level == 3 { level } else { settled(ui, "mic-advice", level, 2.0) };
            let (advice, col) = match level {
                0 => (format!("No signal on input {n}. Is the microphone plugged in, INST off, and the gain up? (A condenser needs 48V.)"), t.dim),
                1 => ("Quiet. Turn the gain knob up until your loudest notes peak near the mark.".to_string(), t.text),
                3 => ("Too hot: it'll clip. Turn the gain knob down a little.".to_string(), t.rec),
                _ => ("Good level: the loudest notes should peak near the mark (−12 dB), never at the top.".to_string(), t.ok),
            };
            ui.label(RichText::new(advice).font(fonts::ui(13.0)).color(col));
            ui.horizontal(|ui| {
                if let Some(nv) = knob(ui, t, "Monitor level", v.rig.monitor_db, -30.0, 6.0, 0.0, &db(v.rig.monitor_db), t.ok) {
                    out.push(InputAction::Run(Command::SetMonitor { on: None, db: Some((nv * 10.0).round() / 10.0) }));
                }
                ui.vertical(|ui| {
                    ui.add_space(14.0);
                    dim(ui, t, &format!("Peak {:.0} dB · recorded as it is, no amp", v.in_hold_db.max(-99.0)));
                });
            });
            return;
        }
        if !v.running {
            ui.label(RichText::new("The guitar input isn't running (no audio, or the tone didn't start). See aquafire-studio.log.").font(fonts::ui(13.0)).color(t.rec));
        }
        meter(ui, t, "IN ", v.in_db, t.ok);
        meter(ui, t, "OUT", v.out_db, t.accent);
        // Which advice: a cable with no guitar on it hums somewhere under −45 dB, which is
        // no signal, not a quiet guitar. Too hot shows at once; the rest only once it has
        // lasted, so a level at an edge does not flip the line back and forth.
        let level = if v.in_hold_db > -3.0 {
            3
        } else if v.in_hold_db >= -30.0 {
            2
        } else if v.in_hold_db >= -45.0 {
            1
        } else {
            0
        };
        let level = if level == 3 { level } else { settled(ui, "advice", level, 2.0) };
        let (advice, col) = if v.port.is_none() {
            ("No capture port matched the rig's input. Is the Scarlett on and in Pro Audio?", t.rec)
        } else {
            match level {
                0 => ("No signal. Is the guitar in input 1 with INST on, and its volume up?", t.dim),
                1 => ("Quiet. Turn the Scarlett's gain knob up until hard playing peaks near the mark.", t.text),
                3 => ("Too hot: it'll clip. Turn the Scarlett's gain knob down a little.", t.rec),
                _ => ("Good level: hard playing peaks near the mark (−12 dB).", t.ok),
            }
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
                // Opening shows at once; closing only after it has stayed closed a while, so
                // hum chattering at the gate's threshold does not blink the label.
                let id = ui.scope_id().with("gate-last-open");
                let time = ui.input(|i| i.time);
                if v.gate_open {
                    ui.data_mut(|d| d.insert_temp(id, time));
                }
                let open = v.gate_open || ui.data(|d| d.get_temp::<f64>(id)).is_some_and(|at| time - at < 1.5);
                let (txt, col) = if open { ("Gate open", t.text) } else { ("Gate closed", t.dim) };
                ui.label(RichText::new(txt).font(fonts::semi(13.0)).color(col));
                if v.rig.interface_dbu.is_some() && widgets::pill_small(ui, t, "Clear interface level").clicked() {
                    out.push(InputAction::Run(Command::SetInterfaceLevel { dbu: None }));
                }
            });
        });
    });
    out
}

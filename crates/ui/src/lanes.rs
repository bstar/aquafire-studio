//! The song area: the whole song from top to bottom (BASELINE.md › Layout › Song area).
//!
//! Left: the section map (cards at x 8, width 244, radius 10) and bar numbers every 8 bars.
//! Right: one column per track with its waveform, the loop band, bar 1 and the playhead.

use crate::fonts;
use crate::theme::Theme;
use crate::widgets;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, Mesh, Pos2, Rect, Sense, Stroke, Ui, Vec2,
};
use aquafire_studio_model::{Clip, RIDE_OFF_DB, Ride, Role, Section, Snap, Song, Source, Track, clip_edit, fmt_position, same_line};
use std::collections::HashMap;
use std::sync::Arc;

pub const MAP_W: f32 = 278.0;
/// The range strip at the far left of the section map: drag in it to set the range that
/// loops and that a bounce of the range exports.
const RAIL_W: f32 = 18.0;
/// The section cards end here (from the map's left); the bar ruler fills the rest of the map.
const CARDS_R: f32 = 228.0;
pub const HEADER_H: f32 = 112.0;
const BODY_GAP: f32 = 0.0;
/// Track columns grow with the song area between these widths; below the minimum the lanes
/// scroll sideways (the section map stays put).
const COL_MIN: f32 = 96.0;
const COL_MAX: f32 = 420.0;
const SCROLLBAR_H: f32 = 12.0;
/// Space between the scrollbar and the song above it, and below it to the status bar.
const SCROLLBAR_GAP: f32 = 12.0;
const SCROLLBAR_BOTTOM: f32 = 8.0;
/// Peaks kept per second of audio (enough for the whole-song view at any monitor height).
pub const PEAKS_PER_SEC: usize = 200;

pub enum Action {
    Locate(f64),
    /// The playhead is held and moved (song seconds); the audio scrubs.
    Scrub(f64),
    /// The playhead was let go here (song seconds).
    ScrubEnd(f64),
    LoopSection(String),
    /// Loop these bars (several sections, shift-clicked).
    Loop(f64, f64),
    /// The snap setting was changed in the header.
    SetSnap(Snap),
    /// Any other edit, from a right-click menu.
    Run(aquafire_studio_engine::Command),
    Mute(String, bool),
    Solo(String, bool),
    /// A track's level was changed in its header (dB).
    Gain(String, f32),
    /// A track's left/right position was changed in its header (−1…+1).
    Pan(String, f32),
    /// Click (a point: `a_s == b_s`) or drag (a range) in a lane; `None` clears it.
    Select(Option<Selection>),
    /// Open this drum or keyboard track's notes in the editor (a double click).
    EditNotes(u32),
    /// A clip edge was dragged: the clip holding `at_s` gets a new start or end (song seconds).
    Trim {
        track: String,
        at_s: f64,
        start_s: Option<f64>,
        end_s: Option<f64>,
    },
    /// Arm this track for recording (`None` disarms).
    Arm(Option<String>),
    /// The + Track column was clicked.
    AddTrack,
    /// A take strip was clicked: play take `take` (its number) there.
    PickTake { track: String, take: u32 },
    /// A track's name was clicked: show it in the inspector (clicked again: hide it).
    SelectTrack(u32),
    /// A group's name was clicked: show it in the inspector (clicked again: hide it).
    SelectGroup(u32),
}

/// The strip above the track headers that holds the groups (only when the song has any).
pub const GROUP_H: f32 = 20.0;
/// The band over a group's tracks.
const GROUP_COLOR: Color32 = crate::theme::rgb(0x8a78a8);

/// Height of the lanes' header for this song.
pub fn header_h(s: &Song) -> f32 {
    HEADER_H + if s.groups.is_empty() { 0.0 } else { GROUP_H }
}

/// A column in the lanes: a track, or a folded group showing all its tracks in one.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Col {
    Track(usize),
    Folded(u32),
}

/// Columns left to right, and each track's column.
fn columns(s: &Song) -> (Vec<Col>, Vec<usize>) {
    let mut cols = Vec::new();
    let mut of = Vec::with_capacity(s.tracks.len());
    for (i, tr) in s.tracks.iter().enumerate() {
        match s.group_of(tr).filter(|g| g.folded) {
            Some(g) if cols.last() == Some(&Col::Folded(g.id)) => {}
            Some(g) => cols.push(Col::Folded(g.id)),
            None => cols.push(Col::Track(i)),
        }
        of.push(cols.len() - 1);
    }
    (cols, of)
}

/// Where a dragged track header would go if let go here.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Drop {
    /// Into this group.
    Group(u32),
    /// Into a new group with this (ungrouped) track.
    With(usize),
    /// Out of its group.
    Out,
}

/// Record mode's extras in the lanes.
#[derive(Debug, Clone, Copy, Default)]
pub struct RecView {
    pub armed: Option<u32>,
    pub recording: Option<u32>,
    /// The take being written: from where (song seconds) and its number.
    pub live: Option<(f64, u32)>,
}

/// What is selected in the lanes: a clip (by a time inside it) or a time range on a track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Selection {
    pub track: u32,
    pub a_s: f64,
    pub b_s: f64,
}

impl Selection {
    pub fn is_range(&self) -> bool {
        self.b_s - self.a_s > 1e-6
    }
}

/// A mouse gesture in the lanes that lasts several frames.
#[derive(Debug, Clone, Copy)]
enum Gesture {
    /// Dragging the start (`top`) or end of the clip that holds `at_s`.
    Edge { track: u32, at_s: f64, top: bool },
    /// Dragging out a range from `from_s`.
    Range { track: u32, from_s: f64 },
    /// Dragging a section border: section `idx`'s start (`start`) or end.
    SectionEdge { idx: usize, start: bool },
    /// Holding the playhead (grabbed, or dragged in the section map). It stays `offset_s` from
    /// the pointer, so grabbing it a few pixels off doesn't make it jump.
    Scrub { offset_s: f64 },
    /// Dragging out the range in the range strip, from bar `anchor`.
    Rail { anchor: f64 },
    /// Dragging a point of a track's volume line (see [`RideDrag`]).
    Ride,
}

/// A point of a volume line being dragged: the track, its points as they are right now (the
/// song's follow a moment later), which one is held, and the undo step the drag is.
#[derive(Debug, Clone)]
struct RideDrag {
    track: u32,
    points: Vec<Ride>,
    idx: usize,
    stroke: u64,
}

/// Space left and right of a lane that the volume line stays out of.
const RIDE_PAD: f32 = 10.0;
/// How close (px) the pointer has to be to a point of the volume line to grab it.
const RIDE_GRAB: f32 = 9.0;
/// The most a volume line is drawn up to, dB (the right edge of the lane).
const RIDE_TOP: f32 = 6.0;
/// Under this the line is in the lane's left fifth, down to silence at its edge.
const RIDE_KNEE: f32 = -24.0;

/// Where a ride level sits across a lane, 0–1: silence at the left, +6 dB at the right, with
/// most of the width for the top 30 dB.
fn ride_pos(db: f32) -> f32 {
    if db >= RIDE_KNEE { 0.2 + (db.min(RIDE_TOP) - RIDE_KNEE) / (RIDE_TOP - RIDE_KNEE) * 0.8 } else { ((db - RIDE_OFF_DB) / (RIDE_KNEE - RIDE_OFF_DB)).max(0.0) * 0.2 }
}

/// The ride level at a place across a lane (0–1), in half dB steps; silence at the far left.
fn ride_db(pos: f32) -> f32 {
    let pos = pos.clamp(0.0, 1.0);
    if pos < 0.03 {
        return RIDE_OFF_DB;
    }
    let db = if pos >= 0.2 { RIDE_KNEE + (pos - 0.2) / 0.8 * (RIDE_TOP - RIDE_KNEE) } else { RIDE_OFF_DB + pos / 0.2 * (RIDE_KNEE - RIDE_OFF_DB) };
    (db * 2.0).round() / 2.0
}

fn ride_text(db: f32) -> String {
    if db <= RIDE_OFF_DB { "silent".into() } else { format!("{db:+.1} dB") }
}

/// How close (px) the pointer has to be to a clip's top or bottom edge to grab it.
const EDGE_GRAB: f32 = 5.0;
/// How close (px) the pointer has to be to the playhead to grab it.
const PLAYHEAD_GRAB: f32 = 7.0;

/// The level range a track header's fader covers, dB (the engine allows down to −96).
const LEVEL_MIN: f32 = -48.0;
const LEVEL_MAX: f32 = 12.0;

/// Where `db` sits along the fader, 0–1. The top 24 dB take most of the width, as on a desk.
fn level_pos(db: f32) -> f32 {
    let x = ((db - LEVEL_MIN) / (LEVEL_MAX - LEVEL_MIN)).clamp(0.0, 1.0);
    x.powf(0.6)
}

/// A typed level: "-6", "−6.5 dB", "+2", "3,5". None if it isn't a number.
fn parse_db(s: &str) -> Option<f32> {
    let s = s.trim().to_lowercase().replace('−', "-").replace(',', ".");
    let s = s.trim_end_matches("db").trim();
    s.parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| v.clamp(-96.0, LEVEL_MAX))
}

/// What a header slider controls: its range, feel and text.
struct Knob {
    salt: &'static str,
    value: f32,
    lo: f32,
    hi: f32,
    /// Value → 0–1 along the bar.
    pos: fn(f32) -> f32,
    /// Where the fill starts from (0 for level: from the left; the centre for pan).
    from: f32,
    /// Value change per pixel dragged, normal and with Shift.
    per_px: (f32, f32),
    /// Value change per scroll notch, normal and with Shift.
    step: (f32, f32),
    /// Smallest change worth sending.
    quantum: f32,
    label: fn(f32) -> String,
    /// What the typing box starts with.
    typed: fn(f32) -> String,
    parse: fn(&str) -> Option<f32>,
    hint: &'static str,
}

/// A thin slider in a track header with its value written over it. Click to type a value,
/// drag left/right (Shift for fine), or scroll. `tag` replaces the text until hovered.
/// Returns a new value.
#[allow(clippy::too_many_arguments)]
fn header_slider(ui: &mut egui::Ui, p: &egui::Painter, t: &Theme, r: Rect, clip: Rect, (key, muted): (u32, bool), color: Color32, label: Color32, k: &Knob, tag: Option<(&str, Color32)>) -> Option<f32> {
    let id = ui.make_persistent_id((k.salt, key));
    let edit_id = id.with("typing");
    let changed = |v: f32| ((v - k.value).abs() >= k.quantum * 0.5).then_some(v);
    // Typing: Enter (or clicking away) sets it, Esc leaves it as it was.
    if let Some(mut text) = ui.data(|d| d.get_temp::<String>(edit_id)) {
        let field_id = id.with("field");
        let field = egui::TextEdit::singleline(&mut text).id(field_id).font(fonts::mono(11.0)).align(Align2::CENTER_CENTER).desired_width(r.width()).margin(egui::Margin::symmetric(2, 1));
        let fr = ui.put(Rect::from_center_size(r.center(), Vec2::new(r.width(), 20.0)), field);
        if !fr.has_focus() && !fr.lost_focus() {
            fr.request_focus();
            // Select it all, so typing replaces the old value.
            if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), field_id) {
                let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(text.chars().count()));
                st.cursor.set_char_range(Some(all));
                st.store(ui.ctx(), field_id);
            }
        }
        let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
        if esc {
            ui.data_mut(|d| d.remove::<String>(edit_id));
            return None;
        }
        if fr.lost_focus() || enter {
            ui.data_mut(|d| d.remove::<String>(edit_id));
            return (k.parse)(&text).map(|v| v.clamp(k.lo, k.hi)).and_then(changed);
        }
        ui.data_mut(|d| d.insert_temp(edit_id, text));
        return None;
    }
    let resp = ui.interact(r.intersect(clip), id, Sense::click_and_drag()).on_hover_text(k.hint);
    if resp.clicked() {
        ui.data_mut(|d| d.insert_temp(edit_id, (k.typed)(k.value)));
        ui.ctx().request_repaint();
    }
    let hot = resp.hovered() || resp.dragged();
    let fine = ui.input(|i| i.modifiers.shift);
    let mut out = None;
    // While dragging: the value the drag started from plus the distance dragged so far (kept
    // here, so it doesn't depend on the song snapshot catching up each frame).
    if resp.drag_started() {
        ui.data_mut(|d| d.insert_temp(id, k.value));
    }
    if resp.dragged() {
        let per_px = if fine { k.per_px.1 } else { k.per_px.0 * 84.0 / r.width().max(40.0) };
        let now = (ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(k.value) + resp.drag_delta().x * per_px).clamp(k.lo, k.hi);
        ui.data_mut(|d| d.insert_temp(id, now));
        out = changed((now / k.quantum).round() * k.quantum);
    }
    if hot && !resp.dragged() {
        let dy = ui.input(|i| i.smooth_scroll_delta.y);
        if dy != 0.0 {
            ui.input_mut(|i| i.smooth_scroll_delta.y = 0.0);
            let step = if fine { k.step.1 } else { k.step.0 };
            out = changed((k.value + dy.signum() * step).clamp(k.lo, k.hi));
        }
    }
    let v = out.unwrap_or(k.value);
    let p = p.with_clip_rect(clip);
    // The value over a 4 px trough with a small thumb.
    let bare = r.height() < 16.0;
    if !bare {
        let bar = Rect::from_center_size(Pos2::new(r.center().x, r.bottom() - 2.0), Vec2::new(r.width(), 4.0));
        let _ = muted;
        let fill = if hot { crate::theme::mix(color, Color32::WHITE, 0.15) } else { color };
        crate::fl::slider(&p, t, bar, k.from, (k.pos)(v), fill, 4.0, Vec2::new(5.0, 12.0));
    }
    let (text, col) = match tag {
        Some((s, c)) if !hot => (s.to_string(), c),
        _ => ((k.label)(v), if hot && label != t.ink { t.bright } else { label }),
    };
    if bare {
        if hot {
            p.rect_filled(r.expand2(Vec2::new(2.0, 1.0)), CornerRadius::same(2), Color32::from_white_alpha(50));
        }
        let text = text.trim_start_matches("◂ ").trim_end_matches(" ▸").to_string();
        p.text(r.center(), Align2::CENTER_CENTER, text, fonts::mono(11.0), col);
        return out;
    }
    p.text(Pos2::new(r.center().x, r.top() + 6.5), Align2::CENTER_CENTER, text, fonts::mono(11.0), col);
    out
}

const LEVEL: fn(f32) -> Knob = |db| Knob {
    salt: "track_level",
    value: db,
    lo: -96.0,
    hi: LEVEL_MAX,
    pos: level_pos,
    from: 0.0,
    per_px: (0.43, 0.05),
    step: (0.5, 0.1),
    quantum: 0.1,
    label: |v| format!("{v:+.1} dB").replace('-', "−"),
    typed: |v| format!("{v:.1}"),
    parse: parse_db,
    hint: "Track level: click to type it (0 for unity), drag ← → (Shift for fine), or scroll",
};

const PAN: fn(f32) -> Knob = |pan| Knob {
    salt: "track_pan",
    value: pan,
    lo: -1.0,
    hi: 1.0,
    pos: |v| (v + 1.0) / 2.0,
    from: 0.5,
    per_px: (0.025, 0.005),
    step: (0.05, 0.01),
    quantum: 0.01,
    label: |v| format!("◂ {} ▸", aquafire_studio_model::pan_label(v)),
    typed: aquafire_studio_model::pan_label,
    parse: aquafire_studio_model::parse_pan,
    hint: "Left/right: click to type it (C, L30, R15), drag ← → (Shift for fine), or scroll",
};

const GROUP_LEVEL: fn(f32) -> Knob = |db| Knob { salt: "group_level", hint: "Group level, added to each of its tracks: click to type it, drag ← → (Shift for fine), or scroll", ..LEVEL(db) };
const GROUP_PAN: fn(f32) -> Knob = |pan| Knob { salt: "group_pan", hint: "Group balance, on top of each track's pan: click to type it (C, L30, R15), drag ← → (Shift for fine), or scroll", ..PAN(pan) };

/// Fade gain at `k` seconds into a clip (the render's smoothstep, for drawing).
fn fade_gain(c: &Clip, k: f64) -> f32 {
    let curve = |x: f64| {
        let x = x.clamp(0.0, 1.0);
        (x * x * (3.0 - 2.0 * x)) as f32
    };
    let mut g = 1.0;
    if c.fade_in_s > 0.0 && k < c.fade_in_s {
        g *= curve(k / c.fade_in_s);
    }
    let left = c.len_s - k;
    if c.fade_out_s > 0.0 && left < c.fade_out_s {
        g *= curve(left / c.fade_out_s);
    }
    g
}

pub fn track_color(t: &Theme, track: &Track) -> Color32 {
    if track.is_midi() {
        return t.pink;
    }
    match (track.role, track.source) {
        (_, Source::Recorded) => t.amber,
        (Role::Drums | Role::Percussion, _) => t.orange,
        (Role::Bass, _) => t.blue,
        (Role::Guitar, _) => t.mag,
        (Role::Keys | Role::Strings, _) => t.cyan,
        (Role::Synth, _) => t.sage,
        (Role::LeadVocal, _) => t.cream,
        (Role::BackingVocal | Role::Other, _) => t.tan,
    }
}

pub fn section_color(t: &Theme, name: &str, index: usize) -> Color32 {
    let n = name.to_lowercase();
    let verse = crate::theme::rgb(0x7fa6e6);
    if n.contains("intro") {
        crate::theme::rgb(0xcbbf93)
    } else if n.contains("pre") {
        t.cyan
    } else if n.contains("chorus") {
        t.cream
    } else if n.contains("verse") || n.contains("vocal") {
        verse
    } else if n.contains("solo") {
        t.rose
    } else if n.contains("bridge") {
        t.mag
    } else if n.contains("outro") || n.contains("end") {
        t.sage
    } else if n.contains("break") || n.contains("instrumental") {
        t.cyan
    } else {
        [verse, t.cream, t.cyan, t.mag, t.rose, t.sage][index % 6]
    }
}

/// A track header's face: a bevel (lighter while the track is picked) under a strip of the
/// track's colour.
fn head_face(p: &egui::Painter, t: &Theme, col: Rect, picked: bool, color: Color32) {
    let (a, b) = if picked { (t.l2, t.b1) } else { (t.b1, t.b2) };
    p.extend(crate::hw::gradient(col, 0.0, |k| crate::theme::mix(a, b, k)));
    p.line_segment([Pos2::new(col.left() + 0.5, col.top()), Pos2::new(col.left() + 0.5, col.bottom())], Stroke::new(1.0, Color32::from_white_alpha(46)));
    p.line_segment([Pos2::new(col.right() - 0.5, col.top()), Pos2::new(col.right() - 0.5, col.bottom())], Stroke::new(1.0, t.line));
    p.rect_filled(Rect::from_min_max(col.min, Pos2::new(col.right() - 1.0, col.top() + 4.0)), CornerRadius::ZERO, color);
}

/// A track header's right-click menu. `armed`: whether it is armed, when tracks can be.
fn track_menu(ui: &mut Ui, t: &Theme, tr: &Track, armed: Option<bool>, actions: &mut Vec<Action>) {
    use aquafire_studio_engine::Command;
    use egui::RichText;
    ui.set_min_width(230.0);
    let name = || tr.name.clone();
    ui.label(RichText::new(&tr.name).font(fonts::semi(12.0)).color(t.dim));
    ui.separator();
    if ui.button("Duplicate track").on_hover_text("A whole copy right after this one: its audio, takes, notes and every setting").clicked() {
        actions.push(Action::Run(Command::DuplicateTrack { track: name(), name: None, settings_only: false }));
        ui.close();
    }
    if !tr.is_midi() {
        ui.menu_button("Make a harmony", |ui| {
            for (label, steps) in [("A third above", 2), ("A third below", -2), ("A fifth above", 4), ("A fourth below", -3), ("An octave above", 7), ("An octave below", -7)] {
                if ui.button(label).on_hover_text("A new track right after this one: this track sung again that far away, in the song's key, with a copy of its tape, EQ, compressor, echo and reverb send").clicked() {
                    actions.push(Action::Run(Command::Harmonize { track: name(), steps: Some(steps), semitones: None, key: None, name: None, parallel: false }));
                    ui.close();
                }
            }
        });
    }
    if ui.button("New track with these settings").on_hover_text("An empty track of the same kind with the same level, pan, tone, tape, EQ and instrument: nothing recorded on it").clicked() {
        actions.push(Action::Run(Command::DuplicateTrack { track: name(), name: None, settings_only: true }));
        ui.close();
    }
    ui.separator();
    // Rename, in place: Enter takes it.
    let id = egui::Id::unique(("track_menu_name", tr.id, &tr.name));
    let mut text = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(name);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Name").font(fonts::ui(12.0)).color(t.dim));
        let r = ui.add(egui::TextEdit::singleline(&mut text).desired_width(150.0));
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            if !text.trim().is_empty() && text.trim() != tr.name {
                actions.push(Action::Run(Command::RenameTrack { track: name(), name: text.trim().to_string() }));
            }
            ui.close();
        }
    });
    ui.data_mut(|d| d.insert_temp(id, text));
    ui.separator();
    let tick = |ui: &mut Ui, on: bool, label: &str| -> bool {
        let mut b = on;
        let hit = ui.checkbox(&mut b, label).changed();
        if hit {
            ui.close();
        }
        hit
    };
    if tick(ui, tr.mute, "Mute") {
        actions.push(Action::Mute(name(), !tr.mute));
    }
    if tick(ui, tr.solo, "Solo") {
        actions.push(Action::Solo(name(), !tr.solo));
    }
    if let Some(on) = armed
        && tick(ui, on, "Armed for recording")
    {
        actions.push(Action::Arm((!on).then(name)));
    }
    if tick(ui, tr.tape.on, "Tape") {
        let mut c = crate::tape::set(&tr.name);
        if let Command::SetTape { on, .. } = &mut c {
            *on = Some(!tr.tape.on);
        }
        actions.push(Action::Run(c));
    }
    if tick(ui, tr.eq.on, "EQ") {
        let mut c = crate::eq::set(&tr.name);
        if let Command::SetEq { on, .. } = &mut c {
            *on = Some(!tr.eq.on);
        }
        actions.push(Action::Run(c));
    }
    ui.separator();
    if (tr.gain_db != 0.0 || tr.pan != 0.0) && ui.button("Reset level and pan").clicked() {
        if tr.gain_db != 0.0 {
            actions.push(Action::Gain(name(), 0.0));
        }
        if tr.pan != 0.0 {
            actions.push(Action::Pan(name(), 0.0));
        }
        ui.close();
    }
    if tr.group_id.is_some() && ui.button("Take out of its group").clicked() {
        actions.push(Action::Run(Command::UngroupTracks { tracks: vec![name()] }));
        ui.close();
    }
    ui.menu_button("Delete track", |ui| {
        if ui.button(RichText::new(format!("Delete {}", tr.name)).color(t.rec)).on_hover_text("Undo brings it back; its audio stays on disk").clicked() {
            actions.push(Action::Run(Command::DeleteTrack { track: name() }));
            ui.close();
        }
    });
}

/// Max-abs peaks of all channels, `PEAKS_PER_SEC` per second.
pub fn peaks(audio: &aquafire_studio_project::Audio) -> Vec<f32> {
    let per = (audio.sample_rate as usize / PEAKS_PER_SEC).max(1);
    let n = audio.frames();
    (0..n.div_ceil(per))
        .map(|k| {
            let (a, b) = (k * per, ((k + 1) * per).min(n));
            audio
                .channels
                .iter()
                .fold(0.0f32, |m, c| c[a..b].iter().fold(m, |m, v| m.max(v.abs())))
        })
        .collect()
}

pub struct View<'a> {
    pub t: &'a Theme,
    pub song: &'a Song,
    pub peaks: &'a HashMap<u32, Arc<Vec<f32>>>,
    pub play_s: f64,
    pub loop_bars: Option<(f64, f64)>,
    /// What dragged section borders and splits snap to.
    pub snap: Snap,
    /// Track the sync analysis ran on (highlighted in Arrange).
    pub analysed: Option<u32>,
    pub show_bar1: bool,
    pub selection: Option<Selection>,
    /// Waveforms of recorded takes, by (track id, take id).
    pub take_peaks: &'a HashMap<(u32, u32), Arc<Vec<f32>>>,
    /// Set in Record mode: R buttons, the armed track, take strips and the + Track column.
    pub rec: Option<RecView>,
    /// The track shown in the inspector's Track card.
    pub selected_track: Option<u32>,
    /// The group shown in the inspector's Group card.
    pub selected_group: Option<u32>,
    /// The notes played so far in the MIDI take being recorded (on `rec.recording`).
    pub live_notes: &'a [aquafire_studio_model::Note],
    /// Drum tracks rendering ahead: track, how far through the song (0–1) and how strongly
    /// to show it (1, fading to 0 once it is done).
    pub rendered: &'a [(u32, f32, f32)],
    /// The track whose volume line can be edited in its lane (the others' are only shown).
    pub rides_edit: Option<u32>,
}

pub fn draw(ui: &mut Ui, rect: Rect, v: &View) -> Vec<Action> {
    let t = v.t;
    let s = v.song;
    let mut actions = Vec::new();
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::ZERO, t.bg);

    let armed = v.rec.and_then(|r| r.armed);
    let (cols, col_ix) = columns(s);
    // Record mode adds a column for + Track after the tracks.
    let n = (cols.len() + usize::from(v.rec.is_some())).max(1) as f32;
    let band_h = if s.groups.is_empty() { 0.0 } else { GROUP_H };
    let head_h = HEADER_H + band_h;
    // Everything right of the section map; the track columns scroll inside it.
    let lanes_area = Rect::from_min_max(Pos2::new(rect.left() + MAP_W, rect.top()), rect.max);
    let col_w = (lanes_area.width() / n).clamp(COL_MIN, COL_MAX);
    let max_off = (col_w * n - lanes_area.width()).max(0.0);
    let off_id = ui.make_persistent_id("lanes_scroll_x");
    let mut off: f32 = ui.data(|d| d.get_temp(off_id)).unwrap_or(0.0);
    if max_off > 0.0 && ui.rect_contains_pointer(lanes_area) {
        // Horizontal wheel/trackpad, or Shift + wheel (egui turns that into x).
        off -= ui.input(|i| i.smooth_scroll_delta.x);
    }
    off = off.clamp(0.0, max_off);
    let lane_painter = ui.painter_at(lanes_area);
    let header = Rect::from_min_size(rect.min, Vec2::new(rect.width(), head_h));
    // Track headers sit under the group strip.
    let heads_top = header.top() + band_h;
    // A gap between the track headings and the timeline, so the bar-1 marker (usually at the
    // very top of the song) doesn't read as the headings' underline.
    // When the lanes scroll sideways, the song stops above the scrollbar instead of under it.
    let bar_room = if max_off > 0.0 {
        SCROLLBAR_H + SCROLLBAR_GAP + SCROLLBAR_BOTTOM
    } else {
        0.0
    };
    let body = Rect::from_min_max(
        Pos2::new(rect.left(), header.bottom() + BODY_GAP),
        rect.max - Vec2::new(0.0, bar_room),
    );
    painter.rect_filled(header, CornerRadius::ZERO, t.col);
    painter.rect_filled(Rect::from_min_max(Pos2::new(rect.left(), header.bottom()), Pos2::new(rect.left() + MAP_W, rect.bottom())), CornerRadius::ZERO, t.map);
    painter.line_segment(
        [
            Pos2::new(rect.left(), header.bottom() - 0.5),
            Pos2::new(rect.right(), header.bottom() - 0.5),
        ],
        Stroke::new(1.0, t.line),
    );

    // ── Header: title cell + one column per track ──────────────────────────────────────────
    let title = Rect::from_min_size(header.min, Vec2::new(MAP_W, head_h));
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(title.shrink2(Vec2::new(10.0, 10.0))),
        |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.add_space((ui.available_height() - 15.0 - 8.0 - 22.0).max(0.0));
            ui.label(
                egui::RichText::new(format!("{} bars · {} BPM · {}/4", s.bar_count(), fmt_bpm(s.bpm), s.beats_per_bar))
                    .font(fonts::mono(12.0))
                    .color(t.dim),
            )
            .on_hover_text(
                "Drag in the strip at the far left to set the range that loops and exports (click it to clear)\n\
                 Click a section to go to it · drag a section border to move it\n\
                 Drag the playhead to scrub\n\
                 Right-click the playhead to split a section, a section to rename or delete it",
            );
            // The loop: what is looped, and a menu to turn it off or loop a section.
            ui.horizontal(|ui| {
                let cap = crate::fl::caps(ui.painter(), "Loop", 10.0, t.dim);
                let (c, _) = ui.allocate_exact_size(Vec2::new(cap.size().x, 22.0), Sense::hover());
                ui.painter().galley(Pos2::new(c.left(), c.center().y - cap.size().y / 2.0), cap, t.dim);
                let named = |a: f64, z: f64| s.sections.iter().find(|x| same_line(x.start_bar, a) && same_line(x.end_bar, z));
                let label = match v.loop_bars {
                    Some((a, z)) => match named(a, z) {
                        Some(x) => x.name.clone(),
                        None => format!("bars {}", crate::record::fmt_bar_span(a, z)),
                    },
                    None => "Off".into(),
                };
                let face = if v.loop_bars.is_some() { crate::fl::Face::Tint(t.accent) } else { crate::fl::Face::Up };
                let r = widgets::fl_button(ui, t, &format!("{} ▾", crate::short_label(&label, 11)), None, face, 22.0)
                    .on_hover_text("What plays round and round. Pick Off to clear the loop (L).");
                egui::Popup::from_toggle_button_response(&r).show(|ui| {
                    ui.set_min_width(190.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    if widgets::menu_item(ui, t, v.loop_bars.is_none(), "Off · no loop").clicked() && v.loop_bars.is_some() {
                        actions.push(Action::Run(aquafire_studio_engine::Command::ClearLoop));
                    }
                    for sec in &s.sections {
                        let on = v.loop_bars.is_some_and(|(a, z)| same_line(sec.start_bar, a) && same_line(sec.end_bar, z));
                        if widgets::menu_item(ui, t, on, &sec.name).clicked() && !on {
                            actions.push(Action::LoopSection(sec.name.clone()));
                        }
                    }
                });
                ui.add_space(6.0);
                let cap = crate::fl::caps(ui.painter(), "Snap", 10.0, t.dim);
                let (c, _) = ui.allocate_exact_size(Vec2::new(cap.size().x, 22.0), Sense::hover());
                ui.painter().galley(Pos2::new(c.left(), c.center().y - cap.size().y / 2.0), cap, t.dim);
                let r = widgets::fl_button(ui, t, &format!("{} ▾", v.snap.label()), None, crate::fl::Face::Up, 22.0)
                    .on_hover_text("Where dragged section borders and splits land. Hold Shift while dragging for no snap.");
                egui::Popup::from_toggle_button_response(&r).show(|ui| {
                    ui.set_min_width(190.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for sn in Snap::ALL {
                        let what = match sn {
                            Snap::Bar => "Bar · borders on bar lines",
                            Snap::Beat => "Beat · on any beat",
                            Snap::Eighth => "1/8 · on eighth notes",
                            Snap::Sixteenth => "1/16 · on sixteenths",
                            Snap::Off => "Off · exactly where you let go",
                        };
                        if widgets::menu_item(ui, t, v.snap == sn, what).clicked() {
                            actions.push(Action::SetSnap(sn));
                        }
                    }
                });
            });
        },
    );
    let col_x = |c: usize| lanes_area.left() + c as f32 * col_w - off;
    // A track header being dragged onto another track or a group, and one let go this frame.
    let mut dragging: Option<usize> = None;
    let mut dropped: Option<usize> = None;
    // A track being slid to a new place by its grip, and one let go this frame.
    let mut sliding: Option<usize> = None;
    let mut slid: Option<usize> = None;
    for (i, tr) in s.tracks.iter().enumerate() {
        if cols[col_ix[i]] != Col::Track(i) {
            continue;
        }
        let x = col_x(col_ix[i]);
        let col = Rect::from_min_size(Pos2::new(x, heads_top), Vec2::new(col_w, HEADER_H));
        if col.right() < lanes_area.left() || col.left() > lanes_area.right() {
            continue;
        }
        let painter = &lane_painter;
        let color = track_color(t, tr);
        let picked = v.selected_track == Some(tr.id);
        head_face(painter, t, col, picked, color);
        let name_ink = t.text;
        // The colour bar and the name select the track (its details open in the inspector).
        // The whole header face does (its buttons and sliders, drawn after, stay on top).
        let name_hit = col.intersect(lanes_area);
        let nresp = ui.interact(name_hit, ui.make_persistent_id(("track_pick", tr.id)), Sense::click_and_drag()).on_hover_text("Click to show this track's details and actions on the right.\nTo move it, drag the dots at its top left. Drag the name onto another track to group them, onto a group to put it in, or onto the bar numbers to take it out of its group.");
        if nresp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            dragging = Some(i);
        } else if nresp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if nresp.drag_stopped() {
            dropped = Some(i);
        }
        if nresp.clicked() || nresp.secondary_clicked() {
            actions.push(Action::SelectTrack(tr.id));
        }
        if nresp.double_clicked() && tr.is_midi() {
            actions.push(Action::EditNotes(tr.id));
        }
        let armed_here = Some(tr.id) == armed;
        widgets::typing_context_menu(&nresp, |ui| track_menu(ui, t, tr, v.rec.is_some().then_some(armed_here), &mut actions));
        // The grip (top left): slide the track to a new place. It never groups.
        let grip = Rect::from_min_size(Pos2::new(col.left() + 2.0, col.top() + 7.0), Vec2::new(14.0, 20.0));
        let gresp = ui.interact(grip.intersect(lanes_area), ui.make_persistent_id(("track_grip", tr.id)), Sense::drag()).on_hover_text("Drag to slide this track to a new place.\nIt does not group it.");
        if gresp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            sliding = Some(i);
        } else if gresp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if gresp.drag_stopped() {
            slid = Some(i);
        }
        // The grip's dots show while the pointer is over the header's top.
        let over = gresp.hovered() || gresp.dragged();
        if over || nresp.hovered() {
            let dot = if over { t.bright } else { t.dim.gamma_multiply(0.6) };
            for (dx, dy) in [(0.0, 0.0), (4.0, 0.0), (0.0, 4.0), (4.0, 4.0), (0.0, 8.0), (4.0, 8.0)] {
                painter.circle_filled(Pos2::new(grip.left() + 4.0 + dx, grip.top() + 6.0 + dy), 1.0, dot);
            }
        }
        // The name on one line, centred (cut at the column's edges when it is too long).
        let galley = ui.painter().layout_no_wrap(tr.name.clone(), fonts::semi(12.0), name_ink);
        let name_clip = Rect::from_min_max(Pos2::new(col.left() + 4.0, col.top() + 5.0), Pos2::new(col.right() - 5.0, col.top() + 30.0)).intersect(lanes_area);
        let nx = if galley.size().x <= col_w - 9.0 { col.center().x - galley.size().x / 2.0 } else { col.left() + 5.0 };
        painter.with_clip_rect(name_clip).galley(Pos2::new(nx, col.top() + 16.0 - galley.size().y / 2.0), galley, name_ink);
        let btns = Rect::from_center_size(
            Pos2::new(col.center().x, col.top() + 38.0),
            Vec2::new(if v.rec.is_some() { 63.0 } else { 41.0 }, 16.0),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(btns), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(lanes_area));
            ui.spacing_mut().item_spacing.x = 3.0;
            ui.spacing_mut().interact_size.y = 16.0;
            ui.horizontal(|ui| {
                if widgets::square(ui, t, "M", tr.mute, t.accent).clicked() {
                    actions.push(Action::Mute(tr.name.clone(), !tr.mute));
                }
                if widgets::square(ui, t, "S", tr.solo, t.ok).clicked() {
                    actions.push(Action::Solo(tr.name.clone(), !tr.solo));
                }
                if v.rec.is_some() {
                    let on = Some(tr.id) == armed;
                    if widgets::square(ui, t, "R", on, t.rec).on_hover_text(if on { "Armed: Record (R) records onto this track. Click to disarm" } else { "Arm this track for recording" }).clicked() {
                        actions.push(Action::Arm((!on).then(|| tr.name.clone())));
                    }
                }
            });
        });
        let tag = if Some(tr.id) == armed {
            Some(("● armed", t.rec))
        } else if Some(tr.id) == v.analysed {
            Some(("analysed", t.dim))
        } else {
            None
        };
        let w = (col_w - 16.0).clamp(40.0, 90.0);
        if let Some(db) = header_slider(ui, painter, t, Rect::from_center_size(Pos2::new(col.center().x, col.top() + 63.5), Vec2::new(w, 23.0)), lanes_area, (tr.id, tr.mute), color, t.dim, &LEVEL(tr.gain_db), tag) {
            actions.push(Action::Gain(tr.name.clone(), db));
        }
        if let Some(pan) = header_slider(ui, painter, t, Rect::from_center_size(Pos2::new(col.center().x, col.top() + 93.5), Vec2::new(w, 23.0)), lanes_area, (tr.id, tr.mute), color, t.dim, &PAN(tr.pan), None) {
            actions.push(Action::Pan(tr.name.clone(), pan));
        }
    }

    // ── Groups: a strip over their tracks' headers, and a folded group's one column ─────────
    for g in &s.groups {
        let members: Vec<usize> = (0..s.tracks.len()).filter(|i| s.tracks[*i].group_id == Some(g.id)).collect();
        let (Some(&first), Some(&last)) = (members.first(), members.last()) else { continue };
        let color = track_color(t, &s.tracks[first]);
        let span = Rect::from_min_max(Pos2::new(col_x(col_ix[first]) + 2.0, header.top() + 3.0), Pos2::new(col_x(col_ix[last]) + col_w - 2.0, header.bottom() - 2.0));
        if span.right() < lanes_area.left() || span.left() > lanes_area.right() {
            continue;
        }
        let painter = &lane_painter;
        let picked = v.selected_group == Some(g.id);
        // The band: the group's colour with dark text, over its tracks' headers.
        let span = Rect::from_min_max(Pos2::new(span.left() - 2.0, header.top()), Pos2::new(span.right() + 1.0, header.bottom()));
        let band = Rect::from_min_max(span.min, Pos2::new(span.right(), header.top() + band_h));
        if g.folded {
            head_face(painter, t, Rect::from_min_size(Pos2::new(col_x(col_ix[first]), heads_top), Vec2::new(col_w, HEADER_H)), picked, color);
        }
        painter.rect_filled(band, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, if g.mute { crate::theme::mix(GROUP_COLOR, t.b2, 0.5) } else { GROUP_COLOR });
        if picked {
            painter.rect_stroke(span, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, Stroke::new(2.0, t.accent), egui::StrokeKind::Inside);
        }
        let clip = band.intersect(lanes_area);
        // Fold chevron.
        let chev = Rect::from_min_size(Pos2::new(band.left() + 3.0, band.top() + 2.0), Vec2::new(16.0, band.height() - 4.0));
        let cr = ui.interact(chev.intersect(clip), ui.make_persistent_id(("group_fold", g.id)), Sense::click()).on_hover_text(if g.folded { "Unfold: show each track" } else { "Fold: show the group as one column" });
        if cr.hovered() {
            painter.rect_filled(chev, CornerRadius::same(3), Color32::from_white_alpha(70));
        }
        painter.text(chev.center(), Align2::CENTER_CENTER, if g.folded { "▸" } else { "▾" }, fonts::semi(12.0), t.ink);
        if cr.clicked() {
            actions.push(Action::Run(aquafire_studio_engine::Command::SetGroup { group: g.name.clone(), name: None, db: None, pan: None, mute: None, solo: None, folded: Some(!g.folded) }));
        }
        // Controls at the right when the strip is wide enough; a folded group has them in its column.
        let wide = !g.folded && band.width() >= 190.0;
        let ctl_w = if !wide { 0.0 } else if band.width() >= 300.0 { 150.0 } else { 106.0 };
        let name_r = Rect::from_min_max(Pos2::new(chev.right() + 4.0, band.top()), Pos2::new(band.right() - ctl_w - 4.0, band.bottom()));
        let nr = ui.interact(name_r.intersect(clip), ui.make_persistent_id(("group_pick", g.id)), Sense::click()).on_hover_text("Click to show this group's details and actions on the right");
        if nr.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if nr.clicked() {
            actions.push(Action::SelectGroup(g.id));
        }
        let galley = crate::fl::caps(ui.painter(), &g.name, 11.0, t.ink);
        let gw = galley.size().x;
        painter.with_clip_rect(name_r.intersect(lanes_area)).galley(Pos2::new(name_r.left(), name_r.center().y - galley.size().y / 2.0), galley, t.ink);
        if name_r.width() - gw > 30.0 {
            painter.with_clip_rect(name_r.intersect(lanes_area)).text(Pos2::new(name_r.left() + gw + 6.0, name_r.center().y), Align2::LEFT_CENTER, members.len().to_string(), fonts::mono(11.0), t.ink.gamma_multiply(0.7));
        }
        if wide {
            let mut x = band.right() - ctl_w;
            let bt = Rect::from_min_size(Pos2::new(x, band.center().y - 8.0), Vec2::new(41.0, 16.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(bt), |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(lanes_area));
                ui.spacing_mut().item_spacing.x = 3.0;
                ui.spacing_mut().interact_size.y = 16.0;
                ui.horizontal(|ui| {
                    if widgets::square(ui, t, "M", g.mute, t.accent).on_hover_text("Mute the group").clicked() {
                        actions.push(Action::Run(aquafire_studio_engine::Command::SetGroup { group: g.name.clone(), name: None, db: None, pan: None, mute: Some(!g.mute), solo: None, folded: None }));
                    }
                    if widgets::square(ui, t, "S", g.solo, t.ok).on_hover_text("Solo the group: all its tracks play").clicked() {
                        actions.push(Action::Run(aquafire_studio_engine::Command::SetGroup { group: g.name.clone(), name: None, db: None, pan: None, mute: None, solo: Some(!g.solo), folded: None }));
                    }
                });
            });
            x += 47.0;
            if let Some(db) = header_slider(ui, painter, t, Rect::from_min_size(Pos2::new(x, band.center().y - 7.0), Vec2::new(52.0, 14.0)), lanes_area, (g.id, g.mute), t.ink, t.ink, &GROUP_LEVEL(g.gain_db), None) {
                actions.push(Action::Run(aquafire_studio_engine::Command::SetGroup { group: g.name.clone(), name: None, db: Some(db), pan: None, mute: None, solo: None, folded: None }));
            }
            if ctl_w >= 150.0 {
                x += 52.0;
                painter.with_clip_rect(clip).text(Pos2::new(x + 5.0, band.center().y), Align2::CENTER_CENTER, "·", fonts::mono(11.0), t.ink);
                x += 10.0;
                if let Some(pan) = header_slider(ui, painter, t, Rect::from_min_size(Pos2::new(x, band.center().y - 7.0), Vec2::new(band.right() - x - 6.0, 14.0)), lanes_area, (g.id, g.mute), t.ink, t.ink, &GROUP_PAN(g.pan), None) {
                    actions.push(Action::Run(aquafire_studio_engine::Command::SetGroup { group: g.name.clone(), name: None, db: None, pan: Some(pan), mute: None, solo: None, folded: None }));
                }
            }
        }
        if g.folded {
            // The folded column: the group's controls where a track has its own.
            let col = Rect::from_min_size(Pos2::new(col_x(col_ix[first]), heads_top), Vec2::new(col_w, HEADER_H));
            let mut x = col.center().x - 6.0 * (members.len() as f32 - 1.0);
            for &m in &members {
                painter.rect_filled(Rect::from_center_size(Pos2::new(x, col.top() + 9.0), Vec2::new(9.0, 4.0)), CornerRadius::same(3), track_color(t, &s.tracks[m]));
                x += 12.0;
            }
            let names = members.iter().map(|m| s.tracks[*m].name.as_str()).collect::<Vec<_>>().join(", ");
            let names_ink = t.text;
            let galley = ui.painter().layout_no_wrap(names, fonts::ui(11.0), names_ink);
            let nx = if galley.size().x <= col_w - 10.0 { col.center().x - galley.size().x / 2.0 } else { col.left() + 5.0 };
            painter.with_clip_rect(Rect::from_min_max(Pos2::new(col.left() + 5.0, col.top() + 12.0), Pos2::new(col.right() - 5.0, col.top() + 30.0)).intersect(lanes_area)).galley(Pos2::new(nx, col.top() + 21.0 - galley.size().y / 2.0), galley, names_ink);
            let btns = Rect::from_center_size(Pos2::new(col.center().x, col.top() + 38.0), Vec2::new(41.0, 16.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(btns), |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(lanes_area));
                ui.spacing_mut().item_spacing.x = 3.0;
                ui.spacing_mut().interact_size.y = 16.0;
                ui.horizontal(|ui| {
                    if widgets::square(ui, t, "M", g.mute, t.accent).on_hover_text("Mute the group").clicked() {
                        actions.push(Action::Run(aquafire_studio_engine::Command::SetGroup { group: g.name.clone(), name: None, db: None, pan: None, mute: Some(!g.mute), solo: None, folded: None }));
                    }
                    if widgets::square(ui, t, "S", g.solo, t.ok).on_hover_text("Solo the group: all its tracks play").clicked() {
                        actions.push(Action::Run(aquafire_studio_engine::Command::SetGroup { group: g.name.clone(), name: None, db: None, pan: None, mute: None, solo: Some(!g.solo), folded: None }));
                    }
                });
            });
            let w = (col_w - 16.0).clamp(40.0, 90.0);
            if let Some(db) = header_slider(ui, painter, t, Rect::from_center_size(Pos2::new(col.center().x, col.top() + 63.5), Vec2::new(w, 23.0)), lanes_area, (g.id, g.mute), color, t.dim, &GROUP_LEVEL(g.gain_db), None) {
                actions.push(Action::Run(aquafire_studio_engine::Command::SetGroup { group: g.name.clone(), name: None, db: Some(db), pan: None, mute: None, solo: None, folded: None }));
            }
            if let Some(pan) = header_slider(ui, painter, t, Rect::from_center_size(Pos2::new(col.center().x, col.top() + 93.5), Vec2::new(w, 23.0)), lanes_area, (g.id, g.mute), color, t.dim, &GROUP_PAN(g.pan), None) {
                actions.push(Action::Run(aquafire_studio_engine::Command::SetGroup { group: g.name.clone(), name: None, db: None, pan: Some(pan), mute: None, solo: None, folded: None }));
            }
        }
    }

    // ── Dragging a track header: onto a track (a new group), a group (join it), or the bar
    // numbers (out of its group) ──────────────────────────────────────────────────────────────
    if let Some(i) = dragging.or(dropped)
        && let Some(p) = ui.input(|inp| inp.pointer.latest_pos())
    {
        let tr = &s.tracks[i];
        let target = if p.x < lanes_area.left() && p.x >= rect.left() && rect.contains(p) {
            tr.group_id.map(|_| Drop::Out)
        } else if lanes_area.contains(p) {
            let c = ((p.x - lanes_area.left() + off) / col_w).floor();
            let in_band = p.y < header.top() + band_h;
            match (c >= 0.0).then(|| cols.get(c as usize)).flatten() {
                Some(Col::Folded(g)) => Some(Drop::Group(*g)),
                Some(Col::Track(j)) if *j != i => match s.tracks[*j].group_id {
                    Some(g) => Some(Drop::Group(g)),
                    None => Some(Drop::With(*j)),
                },
                Some(Col::Track(_)) if in_band => tr.group_id.map(Drop::Group),
                Some(Col::Track(_)) => None,
                None => tr.group_id.map(|_| Drop::Out),
            }
        } else {
            None
        }
        .filter(|d| *d != Drop::Group(tr.group_id.unwrap_or(u32::MAX)));
        let label = match target {
            Some(Drop::Group(g)) => format!("{} → {}", tr.name, s.group(g).map(|g| g.name.as_str()).unwrap_or("group")),
            Some(Drop::With(j)) => format!("{} + {} → new group", tr.name, s.tracks[j].name),
            Some(Drop::Out) => format!("{} → out of {}", tr.name, s.group_of(tr).map(|g| g.name.as_str()).unwrap_or("its group")),
            None => tr.name.clone(),
        };
        // Outline where it would go.
        let hl = |r: Rect| {
            lane_painter.rect_stroke(r, CornerRadius::same(3), Stroke::new(2.0, t.accent), egui::StrokeKind::Inside);
        };
        match target {
            Some(Drop::Group(g)) => {
                let ms: Vec<usize> = (0..s.tracks.len()).filter(|k| s.tracks[*k].group_id == Some(g)).collect();
                if let (Some(a), Some(b)) = (ms.first(), ms.last()) {
                    hl(Rect::from_min_max(Pos2::new(col_x(col_ix[*a]) + 2.0, header.top() + 3.0), Pos2::new(col_x(col_ix[*b]) + col_w - 2.0, header.bottom() - 2.0)));
                }
            }
            Some(Drop::With(j)) => hl(Rect::from_min_size(Pos2::new(col_x(col_ix[j]) + 2.0, heads_top + 2.0), Vec2::new(col_w - 4.0, HEADER_H - 4.0))),
            Some(Drop::Out) => {
                painter.rect_stroke(Rect::from_min_max(Pos2::new(rect.left() + CARDS_R + 4.0, header.bottom() + 4.0), Pos2::new(lanes_area.left() - 2.0, rect.bottom() - 4.0)), CornerRadius::same(8), Stroke::new(2.0, t.accent), egui::StrokeKind::Inside);
            }
            None => {}
        }
        let galley = ui.painter().layout_no_wrap(label, fonts::semi(12.0), t.ink);
        let r = Rect::from_min_size(p + Vec2::new(14.0, 10.0), galley.size() + Vec2::new(16.0, 8.0));
        let fg = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("track_drag_label")));
        fg.rect_filled(r, CornerRadius::same(3), if target.is_some() { t.accent } else { t.dim });
        fg.galley(r.min + Vec2::new(8.0, 4.0), galley, t.ink);
        if dropped.is_some() {
            use aquafire_studio_engine::Command;
            match target {
                Some(Drop::Group(g)) => actions.push(Action::Run(Command::GroupTracks { tracks: vec![tr.name.clone()], group: s.group(g).map(|g| g.name.clone()).unwrap_or_default() })),
                Some(Drop::With(j)) => {
                    let other = &s.tracks[j];
                    actions.push(Action::Run(Command::GroupTracks { tracks: vec![other.name.clone(), tr.name.clone()], group: s.new_group_name(&[other, tr]) }));
                }
                Some(Drop::Out) => actions.push(Action::Run(Command::UngroupTracks { tracks: vec![tr.name.clone()] })),
                None => {}
            }
        }
    }

    // ── Sliding a track by its grip: an accent line shows the gap it would go to ──────────────
    if let Some(i) = sliding.or(slid)
        && let Some(p) = ui.input(|inp| inp.pointer.latest_pos())
    {
        let tr = &s.tracks[i];
        let group_at = |c: usize| match cols.get(c) {
            Some(Col::Track(j)) => s.tracks[*j].group_id,
            Some(Col::Folded(g)) => Some(*g),
            None => None,
        };
        // The gap between columns nearest the pointer (0 = before the first column).
        let mut gap = (((p.x - lanes_area.left() + off) / col_w).round().max(0.0) as usize).min(cols.len());
        match tr.group_id {
            // A grouped track stays inside its group.
            Some(g) => {
                let a = (0..cols.len()).find(|c| group_at(*c) == Some(g)).unwrap_or(0);
                let z = (0..cols.len()).rfind(|c| group_at(*c) == Some(g)).map_or(cols.len(), |c| c + 1);
                gap = gap.clamp(a, z);
            }
            // An ungrouped one goes to the nearer edge of a group it is over.
            None => {
                if gap > 0 && gap < cols.len() && group_at(gap).is_some() && group_at(gap - 1) == group_at(gap) {
                    let g = group_at(gap);
                    let a = (0..cols.len()).find(|c| group_at(*c) == g).unwrap_or(gap);
                    let z = (0..cols.len()).rfind(|c| group_at(*c) == g).map_or(gap, |c| c + 1);
                    gap = if gap - a <= z - gap { a } else { z };
                }
            }
        }
        let first_in = |c: usize| match cols.get(c) {
            Some(Col::Track(j)) => Some(*j),
            Some(Col::Folded(g)) => s.tracks.iter().position(|x| x.group_id == Some(*g)),
            None => None,
        };
        let before = first_in(gap);
        let stays = gap == col_ix[i] || gap == col_ix[i] + 1;
        let label = match (stays, before) {
            (true, _) => tr.name.clone(),
            (false, Some(j)) => format!("{} → before {}", tr.name, s.tracks[j].name),
            (false, None) => format!("{} → to the end", tr.name),
        };
        if !stays {
            let x = col_x(gap).clamp(lanes_area.left() + 1.5, lanes_area.right() - 1.5);
            lane_painter.line_segment([Pos2::new(x, heads_top + 2.0), Pos2::new(x, rect.bottom() - 4.0)], Stroke::new(3.0, t.accent));
        }
        lane_painter.rect_filled(Rect::from_min_size(Pos2::new(col_x(col_ix[i]), heads_top), Vec2::new(col_w, HEADER_H)), CornerRadius::ZERO, t.accent.gamma_multiply(0.10));
        let galley = ui.painter().layout_no_wrap(label, fonts::semi(12.0), t.ink);
        let r = Rect::from_min_size(p + Vec2::new(14.0, 10.0), galley.size() + Vec2::new(16.0, 8.0));
        let fg = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("track_slide_label")));
        fg.rect_filled(r, CornerRadius::same(3), if stays { t.dim } else { t.accent });
        fg.galley(r.min + Vec2::new(8.0, 4.0), galley, t.ink);
        if slid.is_some() && !stays {
            actions.push(Action::Run(aquafire_studio_engine::Command::MoveTrack { track: tr.name.clone(), before: before.map(|j| s.tracks[j].name.clone()) }));
        }
    }

    if v.rec.is_some() {
        let x = col_x(cols.len());
        let col = Rect::from_min_size(Pos2::new(x, heads_top), Vec2::new(col_w, HEADER_H));
        if col.right() >= lanes_area.left() && col.left() <= lanes_area.right() {
            let b = Rect::from_center_size(col.center(), Vec2::new((col_w - 16.0).clamp(40.0, 110.0), 26.0));
            let r = ui.interact(b.intersect(lanes_area), ui.make_persistent_id("add_track"), Sense::click()).on_hover_text("Add a track to record on (guitar, bass or vocal)");
            let hot = r.hovered();
            crate::fl::button(&lane_painter, t, b, crate::fl::R, crate::fl::Face::Up, hot);
            lane_painter.text(b.center(), Align2::CENTER_CENTER, "+ Track", fonts::semi(13.0), t.text);
            if r.clicked() {
                actions.push(Action::AddTrack);
            }
        }
    }

    // ── Body ───────────────────────────────────────────────────────────────────────────────
    let len = s.length_s.max(1.0);
    let y_of = |sec: f64| body.top() + (sec / len) as f32 * body.height();
    let lanes_left = rect.left() + MAP_W;
    // The lanes: 4-bar bands, alternately `bg` and a shade lighter.
    let band2 = crate::theme::rgb(0x34444e);
    lane_painter.rect_filled(Rect::from_min_max(Pos2::new(lanes_left, header.bottom()), rect.max), CornerRadius::ZERO, t.bg);
    {
        let bars = s.bar_count();
        let mut b = 5;
        while b <= bars {
            let (ya, yz) = (y_of(s.bar_to_s(b as f64)).round(), y_of(s.bar_to_s((b + 4).min(bars + 1) as f64)).round());
            lane_painter.rect_filled(Rect::from_min_max(Pos2::new(lanes_left, ya), Pos2::new(rect.right(), yz)), CornerRadius::ZERO, band2);
            b += 8;
        }
    }
    for (i, _) in s.tracks.iter().enumerate() {
        let x = lanes_left + col_ix[i] as f32 * col_w - off;
        let xr = (x + col_w).round();
        lane_painter.rect_filled(Rect::from_min_max(Pos2::new(xr - 1.0, header.bottom()), Pos2::new(xr, rect.bottom())), CornerRadius::ZERO, Color32::from_black_alpha(56));
    }
    // Each group's edges run down the lanes, so its tracks read as one container.
    for g in &s.groups {
        let ms: Vec<usize> = (0..s.tracks.len()).filter(|k| s.tracks[*k].group_id == Some(g.id)).collect();
        if let (Some(a), Some(z)) = (ms.first(), ms.last()) {
            let c = GROUP_COLOR.gamma_multiply(0.3);
            for x in [lanes_left + col_ix[*a] as f32 * col_w - off + 1.0, lanes_left + (col_ix[*z] + 1) as f32 * col_w - off - 1.0] {
                lane_painter.line_segment([Pos2::new(x, header.bottom()), Pos2::new(x, body.bottom())], Stroke::new(1.0, c));
            }
        }
    }
    // Bar lines across the lanes: one crisp pixel at the top of every bar.
    let bars = s.bar_count();
    let bpb = s.beats_per_bar.max(1);
    let bar_px = body.height() * (s.bar_s() / len) as f32;
    for b in 1..=bars + 1 {
        // A stretch with its own tempo has its own bar lines.
        if s.tempo_section_at(s.bar_to_s(b as f64)).is_some() {
            continue;
        }
        let y = y_of(s.bar_to_s(b as f64));
        let phrase = (b - 1) % 4 == 0;
        if !phrase && bar_px < 6.0 {
            continue;
        }
        let y = y.round();
        painter.rect_filled(Rect::from_min_max(Pos2::new(lanes_left, y), Pos2::new(rect.right(), y + 1.0)), CornerRadius::ZERO, Color32::from_black_alpha(30));
    }
    for r in &s.tempo_sections {
        for (_, at) in r.beats().filter(|(k, _)| k % bpb == 0) {
            let y = y_of(at).round();
            painter.rect_filled(Rect::from_min_max(Pos2::new(lanes_left, y), Pos2::new(rect.right(), y + 1.0)), CornerRadius::ZERO, Color32::from_black_alpha(30));
        }
    }
    // Loop band.
    if let Some((a, z)) = v.loop_bars {
        let (ya, yz) = (y_of(s.bar_to_s(a)), y_of(s.bar_to_s(z)));
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(lanes_left, ya), Pos2::new(rect.right(), yz)),
            CornerRadius::ZERO,
            t.accent.gamma_multiply(0.09),
        );
    }
    // Section map.
    let looping = v.loop_bars;
    for (k, sec) in s.sections.iter().enumerate() {
        let (y0, y1) = (
            y_of(s.bar_to_s(sec.start_bar)) + 1.0,
            y_of(s.bar_to_s(sec.end_bar)) - 1.0,
        );
        if y1 - y0 < 4.0 {
            continue;
        }
        let col = section_color(t, &sec.name, k);
        let r = Rect::from_min_max(
            Pos2::new(rect.left() + RAIL_W + 6.0, y0),
            Pos2::new(rect.left() + CARDS_R, y1),
        );
        // A header strip in the section's colour over a tinted body.
        painter.rect_filled(r, CornerRadius::same(3), crate::theme::mix(t.map, col, 0.32));
        let head = Rect::from_min_max(r.min, Pos2::new(r.right(), (r.top() + 17.0).min(r.bottom())));
        let whole = head.height() >= r.height() - 0.5;
        painter.rect_filled(head, if whole { CornerRadius::same(3) } else { CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 } }, col);
        if head.height() >= 11.0 {
            painter.with_clip_rect(head).text(Pos2::new(r.left() + 6.0, head.center().y), Align2::LEFT_CENTER, &sec.name, fonts::bold(12.0), t.ink);
        }
        let body_clip = painter.with_clip_rect(r.shrink(2.0));
        if r.height() >= 34.0 {
            body_clip.text(Pos2::new(r.left() + 6.0, r.top() + 26.0), Align2::LEFT_CENTER, sec.span(bpb), fonts::mono(11.0), t.text);
        }
        if r.height() >= 50.0 && !sec.note.is_empty() {
            body_clip.text(Pos2::new(r.left() + 6.0, r.top() + 41.0), Align2::LEFT_CENTER, &sec.note, fonts::ui(11.0), t.dim);
        }
    }
    // Range strip: the range that loops and exports, set by dragging here.
    let rail = Rect::from_min_max(Pos2::new(rect.left() + 3.0, body.top()), Pos2::new(rect.left() + RAIL_W, body.bottom()));
    painter.rect_filled(rail, CornerRadius::same(3), crate::theme::mix(t.map, t.bg, 0.55));
    painter.rect_stroke(rail, CornerRadius::same(3), Stroke::new(1.0, t.line), egui::StrokeKind::Inside);
    if let Some((a, z)) = looping {
        let r = Rect::from_min_max(Pos2::new(rail.left() + 2.0, y_of(s.bar_to_s(a)).max(rail.top())), Pos2::new(rail.right() - 2.0, y_of(s.bar_to_s(z)).min(rail.bottom())));
        if r.height() > 0.0 {
            painter.rect_filled(r, CornerRadius::same(2), t.accent.gamma_multiply(0.75));
            for y in [r.top(), r.bottom() - 3.0] {
                painter.rect_filled(Rect::from_min_max(Pos2::new(r.left(), y), Pos2::new(r.right(), (y + 3.0).min(r.bottom()))), CornerRadius::same(1), t.ink);
            }
        }
    }
    // Bar ruler between the section cards and the lanes: a tick per bar (longer on each 4-bar
    // phrase, with its number), and beat ticks when there is room for them.
    let ruler = Rect::from_min_max(Pos2::new(rect.left() + CARDS_R + 4.0, body.top()), Pos2::new(lanes_left, body.bottom()));
    painter.line_segment([Pos2::new(ruler.left() + 0.5, header.bottom()), Pos2::new(ruler.left() + 0.5, rect.bottom())], Stroke::new(1.0, t.line));
    painter.line_segment([Pos2::new(ruler.right() - 0.5, header.bottom()), Pos2::new(ruler.right() - 0.5, rect.bottom())], Stroke::new(1.0, t.line));
    if let Some((a, z)) = v.loop_bars {
        let band = Rect::from_min_max(Pos2::new(ruler.left() + 1.0, y_of(s.bar_to_s(a))), Pos2::new(ruler.right() - 1.0, y_of(s.bar_to_s(z))));
        painter.rect_filled(band, CornerRadius::ZERO, t.accent.gamma_multiply(0.35));
    }
    let beat_px = bar_px / bpb as f32;
    let label_every = if bar_px >= 14.0 { 4 } else { 8 };
    let tick_x = ruler.right() - 1.0;
    // A stretch with its own tempo: a tinted band with its own bar and beat ticks, and its
    // tempo where there is room.
    for r in &s.tempo_sections {
        let (y0, y1) = (y_of(r.from_s), y_of(r.to_s));
        painter.rect_filled(Rect::from_min_max(Pos2::new(ruler.left() + 1.0, y0), Pos2::new(ruler.right() - 1.0, y1)), CornerRadius::ZERO, t.accent.gamma_multiply(0.14));
        let own_beat_px = (y1 - y0) / ((r.to_s - r.from_s) / r.beat_s()) as f32;
        for (k, at) in r.beats() {
            let y = y_of(at).floor() + 0.5;
            if k % bpb == 0 {
                painter.line_segment([Pos2::new(tick_x - 14.0, y), Pos2::new(tick_x, y)], Stroke::new(1.0, t.accent.gamma_multiply(0.9)));
            } else if own_beat_px >= 3.0 {
                painter.line_segment([Pos2::new(tick_x - 4.0, y), Pos2::new(tick_x, y)], Stroke::new(1.0, t.accent.gamma_multiply(0.5)));
            }
        }
        if y1 - y0 >= 13.0 {
            painter.with_clip_rect(Rect::from_min_max(Pos2::new(ruler.left(), y0), Pos2::new(ruler.right(), y1))).text(Pos2::new(ruler.left() + 4.0, y0 + 2.0), Align2::LEFT_TOP, fmt_bpm(r.bpm), fonts::mono(10.0), t.accent);
        }
    }
    for b in 1..=bars + 1 {
        if s.tempo_section_at(s.bar_to_s(b as f64)).is_some() {
            continue;
        }
        let y = y_of(s.bar_to_s(b as f64)).floor() + 0.5;
        let phrase = (b - 1) % 4 == 0;
        if phrase || bar_px >= 4.0 {
            let len_px = if phrase { 14.0 } else { 7.0 };
            painter.line_segment([Pos2::new(tick_x - len_px, y), Pos2::new(tick_x, y)], Stroke::new(1.0, t.dim.gamma_multiply(if phrase { 0.9 } else { 0.5 })));
        }
        if beat_px >= 6.0 && b <= bars {
            for k in 1..bpb {
                if s.tempo_section_at(s.bar_to_s(b as f64 + k as f64 / bpb as f64)).is_some() {
                    continue;
                }
                let yb = y_of(s.bar_to_s(b as f64 + k as f64 / bpb as f64));
                painter.line_segment([Pos2::new(tick_x - 3.0, yb), Pos2::new(tick_x, yb)], Stroke::new(1.0, t.dim.gamma_multiply(0.3)));
            }
        }
        if (b - 1) % label_every == 0 && b <= bars {
            painter.text(Pos2::new(ruler.left() + 5.0, y + 2.0), Align2::LEFT_TOP, b.to_string(), fonts::mono(11.0), t.text);
        }
    }

    // Clips: a box per clip, its waveform as one horizontal quad per pixel row (from the peak
    // cache), shaped by its fades. Gaps where audio was cut out stay empty.
    let mut mesh = Mesh::default();
    // A clip that starts below the top of its lane gets a thin cap in the track's colour.
    let mut caps: Vec<(Rect, Color32)> = Vec::new();
    let rows = body.height().max(1.0) as usize;
    let dt = len / rows as f64;
    for (i, tr) in s.tracks.iter().enumerate() {
        let color = track_color(t, tr);
        let x0 = lanes_left + col_ix[i] as f32 * col_w - off + 1.0;
        let w = col_w - 3.0;
        if x0 + w < lanes_area.left() || x0 > lanes_area.right() {
            continue;
        }
        let dimmed = !s.audible(tr);
        let mid = x0 + w / 2.0;
        let sel_clip = v
            .selection
            .filter(|sel| sel.track == tr.id && !sel.is_range())
            .and_then(|sel| clip_edit::at(tr.clips(), sel.a_s, 0.0));
        // Rendering ahead: a faint green wash from the top of the lane down to where the
        // render has got to, with a thin leading edge.
        if let Some((_, p, a)) = v.rendered.iter().find(|r| r.0 == tr.id) {
            let y = y_of(*p as f64 * len).clamp(body.top(), body.bottom());
            lane_painter.rect_filled(Rect::from_min_max(Pos2::new(x0, body.top()), Pos2::new(x0 + w, y)), CornerRadius::ZERO, t.ok.gamma_multiply(0.10 * a));
            if *p < 1.0 {
                lane_painter.rect_filled(Rect::from_min_max(Pos2::new(x0, y - 1.0), Pos2::new(x0 + w, y)), CornerRadius::ZERO, t.ok.gamma_multiply(0.45 * a));
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
        }
        // Drum notes: a tick per hit, across the lane by what it hits (kick left … cymbals
        // right), brighter the harder.
        if tr.is_midi()
            && let Some(first) = tr.notes().iter().map(|n| n.t_s).reduce(f64::min)
        {
            // The part as one clip, from the bar of its first hit (which may be before bar 1,
            // or a note played early, just before the top of the song) to the end of the song.
            let from = s.bar_to_s(s.s_to_bar(first).floor()).max(0.0).min(first.max(0.0));
            let r = Rect::from_min_max(Pos2::new(x0, y_of(from) + 1.0), Pos2::new(x0 + w, body.bottom() - 1.0));
            let k = if dimmed { 0.5 } else { 1.0 };
            lane_painter.rect_filled(r, CornerRadius::same(3), crate::theme::mix(t.bg, color, 0.38 * k));
            if r.top() > body.top() + 3.0 {
                caps.push((Rect::from_min_max(r.min, Pos2::new(r.right(), r.top() + 2.0)), crate::theme::mix(t.bg, color, k)));
            }
            let tick = crate::theme::mix(color, Color32::WHITE, 0.6);
            let (top, bottom) = (r.top() + 2.0, r.bottom());
            let half = (w * 0.067).max(3.0);
            // A keyboard's notes: low keys left, high right, as long as they are held.
            let keys = tr.is_keys();
            let (lo, hi) = tr.notes().iter().fold((127u8, 0u8), |(a, b), n| (a.min(n.key), b.max(n.key)));
            let span = hi.saturating_sub(lo).max(12) as f32;
            for n in tr.notes().iter().filter(|_| keys) {
                let (y, y1) = (y_of(n.t_s), y_of(n.t_s + n.len_s.max(0.0)));
                if y1 < top || y > bottom {
                    continue;
                }
                let kw = ((w - 6.0) / (span + 1.0)).clamp(2.0, 9.0);
                let cx = x0 + 3.0 + (w - 6.0 - kw) * (n.key.saturating_sub(lo) as f32 / span);
                let a = if dimmed { 0.35 } else { 0.45 + 0.55 * n.vel as f32 / 127.0 };
                lane_painter.rect_filled(Rect::from_min_max(Pos2::new(cx, y.max(top)), Pos2::new(cx + kw, y1.max(y + 2.0).min(bottom))), CornerRadius::ZERO, tick.gamma_multiply(a));
            }
            for n in tr.notes().iter().filter(|_| !keys) {
                let y = y_of(n.t_s);
                if y < top || y > bottom {
                    continue;
                }
                let cx = x0 + half + 3.0 + (w - 2.0 * half - 6.0) * drum_column(n.key);
                let a = if dimmed { 0.35 } else { 0.45 + 0.55 * n.vel as f32 / 127.0 };
                lane_painter.rect_filled(Rect::from_min_max(Pos2::new(cx - half, y - 1.0), Pos2::new(cx + half, y + 1.0)), CornerRadius::ZERO, tick.gamma_multiply(a));
            }
        }
        // The take being played in, as it is played: a key still held grows with the playhead.
        if tr.is_midi() && v.rec.is_some_and(|r| r.recording == Some(tr.id)) && !v.live_notes.is_empty() {
            let (top, bottom) = (body.top() + 2.0, body.bottom());
            let ink = crate::theme::mix(t.rec, Color32::WHITE, 0.35);
            if tr.is_keys() {
                let (lo, hi) = tr.notes().iter().chain(v.live_notes).fold((127u8, 0u8), |(a, b), n| (a.min(n.key), b.max(n.key)));
                let span = hi.saturating_sub(lo).max(12) as f32;
                let kw = ((w - 6.0) / (span + 1.0)).clamp(3.0, 9.0);
                for n in v.live_notes {
                    let end = if n.len_s > 0.0 { n.t_s + n.len_s } else { v.play_s.max(n.t_s) };
                    let (y, y1) = (y_of(n.t_s), y_of(end));
                    let cx = x0 + 3.0 + (w - 6.0 - kw) * (n.key.saturating_sub(lo) as f32 / span);
                    lane_painter.rect_filled(Rect::from_min_max(Pos2::new(cx, y.max(top)), Pos2::new(cx + kw, y1.max(y + 3.0).min(bottom))), CornerRadius::ZERO, ink);
                }
            } else {
                let half = (w * 0.067).max(3.0);
                for n in v.live_notes {
                    let y = y_of(n.t_s);
                    let cx = x0 + half + 3.0 + (w - 2.0 * half - 6.0) * drum_column(n.key);
                    lane_painter.rect_filled(Rect::from_min_max(Pos2::new(cx - half, y - 1.5), Pos2::new(cx + half, y + 1.5)), CornerRadius::ZERO, ink);
                }
            }
        }
        for (ci, c) in tr.clips().iter().enumerate() {
            let (ya, yb) = (y_of(c.start_s), y_of(c.end_s()));
            let r = Rect::from_min_max(
                Pos2::new(x0, ya + 1.0),
                Pos2::new(x0 + w, (yb - 1.0).max(ya + 2.0)),
            );
            let ink = if c.mute { t.dim } else { color };
            let radius = CornerRadius::same(3);
            let k = if dimmed { 0.5 } else { 1.0 };
            lane_painter.rect_filled(r, radius, crate::theme::mix(t.bg, ink, if c.mute { 0.14 } else { 0.38 * k }));
            if r.top() > body.top() + 3.0 && r.height() >= 6.0 {
                caps.push((Rect::from_min_max(r.min, Pos2::new(r.right(), r.top() + 2.0)), crate::theme::mix(t.bg, ink, if c.mute { 0.45 } else { k })));
            }
            let selected = sel_clip == Some(ci);
            if selected {
                lane_painter.rect_stroke(r, radius, Stroke::new(2.0, t.bright), egui::StrokeKind::Inside);
            }
            let p = match c.take {
                Some(k) => v.take_peaks.get(&(tr.id, k)),
                None => v.peaks.get(&tr.id),
            };
            let Some(p) = p else {
                continue;
            };
            let fill = crate::theme::mix(crate::theme::mix(t.bg, ink, 0.38 * k), crate::theme::mix(ink, Color32::WHITE, 0.45), if c.mute { 0.3 } else if dimmed { 0.6 } else { 1.0 });
            let wave_top = r.top();
            let row_a = (((c.start_s / len) * rows as f64).floor().max(0.0)) as usize;
            let row_b = (((c.end_s() / len) * rows as f64).ceil() as usize).min(rows);
            for row in row_a..row_b {
                let t0 = (row as f64 * dt).max(c.start_s);
                let t1 = ((row + 1) as f64 * dt).min(c.end_s());
                if t1 <= t0 {
                    continue;
                }
                let k = t0 - c.start_s;
                let src0 = c.src_s + k;
                let a = (src0 * PEAKS_PER_SEC as f64) as usize;
                let z = (((src0 + (t1 - t0)) * PEAKS_PER_SEC as f64).ceil() as usize)
                    .max(a + 1)
                    .min(p.len());
                let pk = p
                    .get(a..z)
                    .map(|s| s.iter().fold(0.0f32, |m, v| m.max(*v)))
                    .unwrap_or(0.0);
                let g = fade_gain(c, k + (t1 - t0) / 2.0) * aquafire_studio_engine::db_to_gain(c.gain_db);
                let half = ((pk * g).sqrt() * w * 0.43).max(0.4);
                let y = body.top() + row as f32;
                // Inside the clip, under its name strip.
                if y < wave_top || y + 1.0 > r.bottom() {
                    continue;
                }
                mesh.add_colored_rect(
                    Rect::from_min_max(Pos2::new(mid - half, y), Pos2::new(mid + half, y + 1.0)),
                    fill,
                );
            }
            // Fade lines: from the clip's centre at its edge out to full width where the fade ends.
            let fade_stroke = Stroke::new(1.0, t.bright.gamma_multiply(0.7));
            if c.fade_in_s > 0.0 {
                let yf = y_of(c.start_s + c.fade_in_s);
                lane_painter.line_segment(
                    [Pos2::new(mid, ya + 1.0), Pos2::new(x0 + 1.0, yf)],
                    fade_stroke,
                );
                lane_painter.line_segment(
                    [Pos2::new(mid, ya + 1.0), Pos2::new(x0 + w - 1.0, yf)],
                    fade_stroke,
                );
            }
            if c.fade_out_s > 0.0 {
                let yf = y_of(c.end_s() - c.fade_out_s);
                lane_painter.line_segment(
                    [Pos2::new(x0 + 1.0, yf), Pos2::new(mid, yb - 1.0)],
                    fade_stroke,
                );
                lane_painter.line_segment(
                    [Pos2::new(x0 + w - 1.0, yf), Pos2::new(mid, yb - 1.0)],
                    fade_stroke,
                );
            }
            if c.mute && r.height() >= 20.0 {
                lane_painter.text(
                    Pos2::new(mid, r.top() + 10.0),
                    Align2::CENTER_CENTER,
                    "muted",
                    fonts::mono_medium(10.0),
                    t.dim,
                );
            }
        }
    }
    lane_painter.add(egui::Shape::mesh(mesh));
    // The grid again, faintly, over the clips and their waveforms, so bars can be read through a
    // track: every fourth bar a little stronger, beats when there is room for them.
    {
        let beat_px = bar_px / bpb as f32;
        let line = |y: f32, alpha: u8| {
            let y = y.round();
            lane_painter.rect_filled(Rect::from_min_max(Pos2::new(lanes_left, y), Pos2::new(rect.right(), y + 1.0)), CornerRadius::ZERO, Color32::from_black_alpha(alpha));
        };
        for b in 1..=bars + 1 {
            let phrase = (b - 1) % 4 == 0;
            if phrase || bar_px >= 6.0 {
                line(y_of(s.bar_to_s(b as f64)), if phrase { 24 } else { 14 });
            }
            if beat_px >= 8.0 && b <= bars {
                for k in 1..bpb {
                    line(y_of(s.bar_to_s(b as f64 + k as f64 / bpb as f64)), 7);
                }
            }
        }
    }
    for (r, fill) in caps {
        lane_painter.rect_filled(r, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, fill);
    }

    // The producer's marks: a flag at the lane's left edge over the bars to listen to again.
    let mut flags: Vec<(Rect, usize, u32, aquafire_studio_model::Mark)> = Vec::new();
    for (i, tr) in s.tracks.iter().enumerate().filter(|(_, tr)| !tr.grades.is_empty()) {
        let x0 = lanes_left + col_ix[i] as f32 * col_w - off + 2.0;
        if x0 + 8.0 < lanes_area.left() || x0 > lanes_area.right() || cols[col_ix[i]] != Col::Track(i) {
            continue;
        }
        for (take, m) in tr.marks() {
            let (ya, yb) = (y_of(m.t_s), y_of(m.end_s));
            let r = Rect::from_min_max(Pos2::new(x0, ya + 0.5), Pos2::new(x0 + 7.0, (yb - 0.5).max(ya + 5.0)));
            let c = crate::producer::mark_color(t, m.kind);
            if m.dismissed.is_some() {
                lane_painter.rect_stroke(r, CornerRadius::same(2), Stroke::new(1.0, c.gamma_multiply(0.45)), egui::StrokeKind::Inside);
            } else {
                lane_painter.rect_filled(r, CornerRadius::same(2), c);
            }
            flags.push((r, i, take, m));
        }
    }

    // Record: a strip per take where a run made more than one (the picked one strong), and the
    // take being recorded as a dashed outline growing down to the playhead.
    let mut strips: Vec<(Rect, String, u32)> = Vec::new();
    if let Some(rv) = v.rec {
        for (i, tr) in s.tracks.iter().enumerate() {
            let x0 = lanes_left + col_ix[i] as f32 * col_w - off + 4.0;
            let w = col_w - 8.0;
            if x0 + w < lanes_area.left() || x0 > lanes_area.right() || cols[col_ix[i]] != Col::Track(i) {
                continue;
            }
            let mut groups: Vec<u32> = tr.takes.iter().map(|k| k.group).collect();
            groups.sort_unstable();
            groups.dedup();
            for g in groups {
                let mut ks: Vec<&aquafire_studio_model::Take> = tr.group(g).collect();
                if ks.len() < 2 {
                    continue;
                }
                ks.sort_by_key(|k| k.number);
                // Right-aligned in the column, 23 px wide and 26 apart, narrower when crowded.
                let pitch = (26.0f32).min((w * 0.6) / ks.len() as f32);
                let sw = (pitch - 3.0).max(4.0);
                for (j, k) in ks.iter().enumerate() {
                    let sx = x0 + w - 2.0 - (ks.len() - j) as f32 * pitch;
                    let (ya, yb) = (y_of(k.start_s), y_of(k.end_s()));
                    let r = Rect::from_min_max(Pos2::new(sx, ya + 1.0), Pos2::new(sx + sw, (yb - 1.0).max(ya + 4.0)));
                    let col = crate::record::take_color(t, k.number);
                    let picked = tr.picked(k.id);
                    lane_painter.rect_filled(r, CornerRadius::same(3), col.gamma_multiply(if picked { 0.85 } else { 0.28 }));
                    let tg = Rect::from_min_size(Pos2::new(r.center().x - 11.0, r.top() + 3.0), Vec2::new(22.0, 18.0));
                    if sw >= 14.0 && r.height() >= 24.0 {
                        lane_painter.rect_filled(tg, CornerRadius::same(3), if picked { t.ink } else { col });
                        lane_painter.text(tg.center(), Align2::CENTER_CENTER, k.number.to_string(), fonts::mono(11.0), if picked { col } else { t.ink });
                    }
                    strips.push((r, tr.name.clone(), k.number));
                }
            }
        }
        if let (Some(id), Some((from_s, number))) = (rv.recording, rv.live)
            && let Some(i) = s.tracks.iter().position(|x| x.id == id)
        {
            let x0 = lanes_left + col_ix[i] as f32 * col_w - off + 4.0;
            let w = col_w - 8.0;
            let (ya, yb) = (y_of(from_s), y_of(v.play_s));
            if yb > ya + 1.0 {
                let r = Rect::from_min_max(Pos2::new(x0, ya), Pos2::new(x0 + w, yb));
                lane_painter.rect_filled(r, CornerRadius::ZERO, t.rec.gamma_multiply(0.10));
                dashed_rect(&lane_painter, r, Stroke::new(1.5, t.rec));
                if r.height() >= 24.0 {
                    lane_painter.text(Pos2::new(r.center().x, r.top() + 12.0), Align2::CENTER_CENTER, format!("● take {number}"), fonts::mono(11.0), t.rec);
                }
            }
        }
    }

    // The range selection, and a range or edge being dragged right now.
    let gesture_id = ui.make_persistent_id("lanes_gesture");
    let gesture: Option<Gesture> = ui.data(|d| d.get_temp(gesture_id));
    // The offset the lanes were drawn with this frame (the scrollbar below may still move it).
    let drawn_off = off;
    // ── Volume lines: a track's level through the song, time down and level across its lane.
    let ride_id = ui.make_persistent_id("lanes_ride_drag");
    let ride_drag: Option<RideDrag> = ui.data(|d| d.get_temp(ride_id));
    let ride_edit = v.rides_edit.and_then(|id| s.tracks.iter().position(|tr| tr.id == id)).filter(|i| matches!(cols.get(col_ix[*i]), Some(Col::Track(_))));
    let ride_x0 = |i: usize| lanes_left + col_ix[i] as f32 * col_w - drawn_off;
    let ride_x = |i: usize, db: f32| ride_x0(i) + RIDE_PAD + ride_pos(db) * (col_w - 2.0 * RIDE_PAD);
    // The points of the lane being edited: the ones in hand while dragging.
    let ride_points = |i: usize| -> Vec<Ride> {
        match &ride_drag {
            Some(d) if d.track == s.tracks[i].id => d.points.clone(),
            _ => s.tracks[i].strip.rides.clone(),
        }
    };
    for (i, tr) in s.tracks.iter().enumerate() {
        let editing = ride_edit == Some(i);
        if !matches!(cols.get(col_ix[i]), Some(Col::Track(_))) || (tr.strip.rides.is_empty() && !editing) {
            continue;
        }
        let pts = ride_points(i);
        if editing {
            // Where the fader's own level is.
            let x = ride_x(i, 0.0);
            lane_painter.add(egui::Shape::dashed_line(&[Pos2::new(x, body.top()), Pos2::new(x, body.bottom())], Stroke::new(1.0, t.dim.gamma_multiply(0.7)), 4.0, 6.0));
        }
        let mut line = Vec::with_capacity(pts.len() + 2);
        line.push(Pos2::new(ride_x(i, pts.first().map_or(0.0, |p| p.db)), body.top()));
        line.extend(pts.iter().map(|p| Pos2::new(ride_x(i, p.db), y_of(p.t_s))));
        line.push(Pos2::new(ride_x(i, pts.last().map_or(0.0, |p| p.db)), body.bottom()));
        if editing {
            lane_painter.add(egui::Shape::line(line.clone(), Stroke::new(4.0, Color32::from_black_alpha(110))));
        }
        lane_painter.add(egui::Shape::line(line, Stroke::new(if editing { 2.0 } else { 1.25 }, if editing { t.bright } else { t.lt.gamma_multiply(0.55) })));
        if editing {
            for (k, p) in pts.iter().enumerate() {
                let c = Pos2::new(ride_x(i, p.db), y_of(p.t_s));
                let held = ride_drag.as_ref().is_some_and(|d| d.idx == k);
                lane_painter.rect_filled(Rect::from_center_size(c, Vec2::splat(if held { 11.0 } else { 9.0 })), CornerRadius::same(2), Color32::from_black_alpha(160));
                lane_painter.rect_filled(Rect::from_center_size(c, Vec2::splat(if held { 8.0 } else { 6.0 })), CornerRadius::same(1), if held { t.accent } else { t.bright });
                if held {
                    let right = c.x < ride_x0(i) + col_w * 0.6;
                    tag(&lane_painter, Pos2::new(if right { c.x + 10.0 } else { c.x - 74.0 }, c.y - 9.0), Vec2::new(64.0, 18.0), &ride_text(p.db), t.b2, t.bright);
                }
            }
        }
    }
    let in_ride_col = |p: Pos2| ride_edit.is_some_and(|i| p.x >= ride_x0(i).max(lanes_area.left()) && p.x < (ride_x0(i) + col_w).min(lanes_area.right()) && p.y >= body.top() && p.y <= body.bottom());
    let ride_point_at = |p: Pos2| -> Option<usize> {
        let i = ride_edit.filter(|_| in_ride_col(p))?;
        let d = |r: &Ride| (Pos2::new(ride_x(i, r.db), y_of(r.t_s)) - p).length();
        s.tracks[i].strip.rides.iter().enumerate().map(|(k, r)| (k, d(r))).filter(|(_, d)| *d <= RIDE_GRAB).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(k, _)| k)
    };
    let ride_level_at = |i: usize, x: f32| ride_db((x - ride_x0(i) - RIDE_PAD) / (col_w - 2.0 * RIDE_PAD));
    let ride_cmd = |i: usize, pts: &[Ride], stroke: Option<u64>| {
        let points = pts.iter().map(|r| aquafire_studio_engine::RidePoint { at: aquafire_studio_engine::Pos::At(format!("{:.4}s", r.t_s)), db: r.db }).collect();
        Action::Run(aquafire_studio_engine::Command::SetRides { track: s.tracks[i].name.clone(), points, stroke })
    };
    // `pts` with a point put in at its time: the new list and where the point is in it.
    let ride_with = |pts: &[Ride], new: Ride| -> (Vec<Ride>, usize) {
        let mut pts: Vec<Ride> = pts.iter().copied().filter(|r| (r.t_s - new.t_s).abs() > 0.005).collect();
        let k = pts.partition_point(|r| r.t_s < new.t_s);
        pts.insert(k, new);
        (pts, k)
    };
    let col_of = |id: u32| {
        s.tracks
            .iter()
            .position(|t| t.id == id)
            .map(|i| lanes_left + col_ix[i] as f32 * col_w - drawn_off)
    };
    let band = |a: f64, b: f64, id: u32, fill: Color32, edge: Color32| {
        if let Some(x) = col_of(id) {
            let r = Rect::from_min_max(
                Pos2::new(x + 2.0, y_of(a)),
                Pos2::new(x + col_w - 2.0, y_of(b).max(y_of(a) + 2.0)),
            );
            lane_painter.rect_filled(r, CornerRadius::ZERO, fill);
            lane_painter.rect_stroke(
                r,
                CornerRadius::ZERO,
                Stroke::new(1.5, edge),
                egui::StrokeKind::Inside,
            );
        }
    };
    if let Some(sel) = v.selection.filter(|x| x.is_range()) {
        band(
            sel.a_s,
            sel.b_s,
            sel.track,
            t.accent.gamma_multiply(0.18),
            t.accent,
        );
    }

    // Bar 1 marker (Arrange) and the playhead.
    if v.show_bar1 {
        let y = y_of(s.bar1_offset_s);
        painter.line_segment(
            [Pos2::new(rect.left() + RAIL_W + 8.0, y), Pos2::new(rect.right(), y)],
            Stroke::new(1.0, t.blue),
        );
        tag(
            &painter,
            Pos2::new(rect.left() + RAIL_W + 150.0, y + 3.0),
            Vec2::new(98.0, 18.0),
            &format!("bar 1 · {:.3}s", s.bar1_offset_s),
            t.blue,
            t.ink,
        );
    }
    // While the playhead is held it sits under the pointer, not where the audio has got to.
    let held = match gesture {
        Some(Gesture::Scrub { offset_s }) => ui
            .input(|i| i.pointer.latest_pos())
            .map(|p| (((p.y - body.top()) / body.height()) as f64 * len + offset_s).clamp(0.0, len)),
        _ => None,
    };
    let play_s = held.unwrap_or(v.play_s);
    let py = y_of(play_s);
    painter.line_segment(
        [
            Pos2::new(rect.left() + RAIL_W + 6.0, py),
            Pos2::new(rect.right(), py),
        ],
        Stroke::new(1.0, t.accent),
    );
    // Its marker: a triangle pointing into the lanes.
    painter.add(egui::Shape::convex_polygon(vec![Pos2::new(lanes_left - 7.0, py - 5.0), Pos2::new(lanes_left, py), Pos2::new(lanes_left - 7.0, py + 5.0)], t.accent, Stroke::NONE));
    let (bar, beat) = s.bar_beat(play_s);
    tag(
        &painter,
        Pos2::new(rect.left() + RAIL_W + 180.0, py - 9.0),
        Vec2::new(62.0, 18.0),
        &format!("{}.{}", bar.max(0), beat),
        t.accent,
        t.ink,
    );

    // Horizontal scrollbar, only when the lanes don't fit.
    let mut bar_hit = None;
    if max_off > 0.0 {
        let track = Rect::from_min_max(
            Pos2::new(lanes_area.left() + 12.0, rect.bottom() - SCROLLBAR_H - SCROLLBAR_BOTTOM),
            Pos2::new(lanes_area.right() - 12.0, rect.bottom() - SCROLLBAR_BOTTOM),
        );
        let content_w = col_w * n;
        let thumb_w = (track.width() * lanes_area.width() / content_w).max(40.0);
        let thumb_x = track.left() + (track.width() - thumb_w) * (off / max_off);
        let thumb = Rect::from_min_size(
            Pos2::new(thumb_x, track.top()),
            Vec2::new(thumb_w, track.height()),
        );
        let r = ui.interact(
            track,
            ui.make_persistent_id("lanes_hbar"),
            Sense::click_and_drag(),
        );
        if r.dragged() {
            off = (off + r.drag_delta().x * (max_off / (track.width() - thumb_w).max(1.0)))
                .clamp(0.0, max_off);
        } else if r.clicked()
            && let Some(p) = r.interact_pointer_pos()
        {
            off = ((p.x - track.left() - thumb_w / 2.0) / (track.width() - thumb_w).max(1.0)
                * max_off)
                .clamp(0.0, max_off);
        }
        painter.rect_filled(track, CornerRadius::same(3), t.inp);
        let hot = r.hovered() || r.dragged();
        painter.rect_filled(
            thumb,
            CornerRadius::same(3),
            if hot { t.l2 } else { t.b1 },
        );
        bar_hit = Some(track);
    }
    ui.data_mut(|d| d.insert_temp(off_id, off));

    // Pointer: a section card loops it. In the lanes, a click moves the playhead and selects
    // the clip there, a drag selects a range (snapped to beats; Shift for no snap), and
    // dragging a clip's top or bottom edge trims it.
    let resp = ui.interact(
        body,
        ui.make_persistent_id("lanes"),
        Sense::click_and_drag(),
    );
    let to_s = |y: f32| (((y - body.top()) / body.height()) as f64 * len).clamp(0.0, len);
    let free = ui.input(|i| i.modifiers.shift);
    let snap = |sec: f64| {
        if free {
            sec
        } else {
            let beat = s.beat_s();
            (s.bar1_offset_s + ((sec - s.bar1_offset_s) / beat).round() * beat).clamp(0.0, len)
        }
    };
    let track_at = |x: f32| -> Option<&Track> {
        if x < lanes_area.left() || x > lanes_area.right() {
            return None;
        }
        let c = ((x - lanes_left + drawn_off) / col_w).floor();
        // A folded group's column is for listening, not editing.
        match (c >= 0.0).then(|| cols.get(c as usize)).flatten() {
            Some(Col::Track(i)) => s.tracks.get(*i),
            _ => None,
        }
    };
    // Which clip edge (if any) is under the pointer: (track, a time inside the clip, top edge?).
    let edge_at = |pos: Pos2| -> Option<(u32, f64, bool)> {
        let tr = track_at(pos.x)?;
        tr.clips().iter().find_map(|c| {
            let (ya, yb) = (y_of(c.start_s), y_of(c.end_s()));
            if yb - ya < EDGE_GRAB * 3.0 {
                return None;
            }
            let inside = c.start_s + c.len_s / 2.0;
            if (pos.y - ya).abs() <= EDGE_GRAB {
                Some((tr.id, inside, true))
            } else if (pos.y - yb).abs() <= EDGE_GRAB {
                Some((tr.id, inside, false))
            } else {
                None
            }
        })
    };
    let in_bar = |p: Pos2| bar_hit.is_some_and(|b: Rect| b.contains(p));
    // Section borders, in the section map. A border two sections share belongs to the later
    // one's start (moving it moves both). In the map a border wins over the playhead, which
    // often sits on one; the playhead can still be grabbed in the lanes.
    let section_edge_at = |p: Pos2| -> Option<(usize, bool)> {
        if p.x < rect.left() + RAIL_W + 8.0 || p.x >= lanes_area.left() {
            return None;
        }
        let near = |bar: f64| (p.y - y_of(s.bar_to_s(bar))).abs() <= EDGE_GRAB;
        s.sections.iter().enumerate().find_map(|(i, x)| {
            let shared_end = s.sections.get(i + 1).is_some_and(|n| same_line(n.start_bar, x.end_bar));
            if near(x.start_bar) {
                Some((i, true))
            } else if !shared_end && near(x.end_bar) {
                Some((i, false))
            } else {
                None
            }
        })
    };
    // The range strip, and which end of the range (if any) is under the pointer there.
    let in_rail = |p: Pos2| p.x < rect.left() + RAIL_W + 2.0 && p.y >= body.top();
    let rail_edge_at = |p: Pos2| -> Option<f64> {
        let (a, z) = v.loop_bars?;
        let near = |bar: f64| (p.y - y_of(s.bar_to_s(bar))).abs() <= EDGE_GRAB + 1.0;
        // The other end stays put.
        if near(a) { Some(z) } else if near(z) { Some(a) } else { None }
    };
    let on_playhead =
        |p: Pos2| (p.y - py).abs() <= PLAYHEAD_GRAB && p.x >= rect.left() + RAIL_W + 8.0 && section_edge_at(p).is_none();
    if let Some(hp) = resp.hover_pos()
        && gesture.is_none()
    {
        if in_rail(hp) {
            ui.ctx().set_cursor_icon(if rail_edge_at(hp).is_some() { egui::CursorIcon::ResizeVertical } else { egui::CursorIcon::Crosshair });
        } else if section_edge_at(hp).is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        } else if on_playhead(hp) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        } else if in_ride_col(hp) {
            ui.ctx().set_cursor_icon(if ride_point_at(hp).is_some() { egui::CursorIcon::Grab } else { egui::CursorIcon::Crosshair });
        } else if hp.x >= lanes_area.left() && edge_at(hp).is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
    }
    // Pressing on the playhead grabs it at once, before any drag: playback freezes under the
    // hand until it moves or lets go.
    if gesture.is_none()
        && resp.is_pointer_button_down_on()
        && ui.input(|i| i.pointer.primary_pressed())
        && let Some(o) = ui.input(|i| i.pointer.press_origin())
        && !in_bar(o)
        && on_playhead(o)
    {
        let g = Gesture::Scrub { offset_s: play_s - to_s(o.y) };
        ui.data_mut(|d| d.insert_temp(gesture_id, g));
        actions.push(Action::Scrub(play_s));
    }
    if resp.drag_started()
        && ui.data(|d| d.get_temp::<Gesture>(gesture_id)).is_none()
        && let Some(o) = ui.input(|i| i.pointer.press_origin())
        && !in_bar(o)
    {
        let g = if in_rail(o) {
            Some(Gesture::Rail { anchor: rail_edge_at(o).unwrap_or_else(|| s.s_to_bar(snap(to_s(o.y)))) })
        } else if let Some((idx, start)) = section_edge_at(o) {
            Some(Gesture::SectionEdge { idx, start })
        } else if on_playhead(o) || o.x < lanes_area.left() {
            Some(Gesture::Scrub { offset_s: 0.0 })
        } else if let Some(i) = ride_edit.filter(|_| in_ride_col(o)) {
            // A point of the volume line: the one under the pointer, or a new one there.
            let stroke = ui.input(|x| x.time).to_bits();
            let (points, idx) = match ride_point_at(o) {
                Some(k) => (s.tracks[i].strip.rides.clone(), k),
                None => ride_with(&s.tracks[i].strip.rides, Ride { t_s: snap(to_s(o.y)), db: ride_level_at(i, o.x) }),
            };
            actions.push(ride_cmd(i, &points, Some(stroke)));
            ui.data_mut(|d| d.insert_temp(ride_id, RideDrag { track: s.tracks[i].id, points, idx, stroke }));
            Some(Gesture::Ride)
        } else {
            match edge_at(o) {
            Some((track, at_s, top)) => Some(Gesture::Edge { track, at_s, top }),
            None => track_at(o.x).map(|tr| Gesture::Range {
                track: tr.id,
                from_s: snap(to_s(o.y)),
            }),
            }
        };
        ui.data_mut(|d| match g {
            Some(g) => {
                d.insert_temp(gesture_id, g);
            }
            None => d.remove::<Gesture>(gesture_id),
        });
    }
    let gesture: Option<Gesture> = ui.data(|d| d.get_temp(gesture_id));
    let mut scrub_ended = false;
    if let (Some(g), Some(pos)) = (gesture, resp.interact_pointer_pos().or(resp.hover_pos())) {
        let now = snap(to_s(pos.y));
        match g {
            Gesture::Rail { anchor } => {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
                let end = s.s_to_bar(now).clamp(s.first_line(), bars as f64 + 1.0);
                let (a, z) = if end < anchor { (end, anchor) } else { (anchor, end) };
                let (ya, yz) = (y_of(s.bar_to_s(a)), y_of(s.bar_to_s(z)));
                painter.rect_filled(Rect::from_min_max(Pos2::new(rect.left() + 5.0, ya), Pos2::new(rect.left() + RAIL_W - 2.0, yz)), CornerRadius::same(2), t.accent);
                painter.rect_filled(Rect::from_min_max(Pos2::new(rect.left() + RAIL_W, ya), Pos2::new(rect.right(), yz)), CornerRadius::ZERO, t.accent.gamma_multiply(0.07));
                for y in [ya, yz] {
                    painter.line_segment([Pos2::new(rect.left() + 3.0, y), Pos2::new(rect.right(), y)], Stroke::new(1.0, t.accent));
                }
                let span = Section { name: String::new(), start_bar: a, end_bar: z, note: String::new() }.span(bpb);
                tag(&painter, Pos2::new(rect.left() + RAIL_W + 6.0, y_of(s.bar_to_s(end)) - 11.0), Vec2::new(150.0, 22.0), &span, t.accent, t.ink);
                if resp.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                    if z - a > 1e-6 {
                        actions.push(Action::Loop(a, z));
                    }
                    ui.data_mut(|d| d.remove::<Gesture>(gesture_id));
                }
            }
            Gesture::Scrub { offset_s } => {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                let at = (to_s(pos.y) + offset_s).clamp(0.0, len);
                if resp.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                    scrub_ended = true;
                    actions.push(Action::ScrubEnd(at));
                    ui.data_mut(|d| d.remove::<Gesture>(gesture_id));
                } else {
                    actions.push(Action::Scrub(at));
                }
            }
            Gesture::SectionEdge { idx, start } => {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
                if let Some(sec) = s.sections.get(idx) {
                    // Shift: no snap, like everywhere else in the lanes.
                    let sn = if free { Snap::Off } else { v.snap };
                    let min_len = aquafire_studio_engine::section_min_len(sn, bpb);
                    let (lo, hi, _) = aquafire_studio_model::section_edge_range(&s.sections, idx, start, s.first_line(), bars as f64 + 1.0, min_len);
                    let bar = sn.apply(s.s_to_bar(to_s(pos.y)), bpb).clamp(lo, hi);
                    // The grid it snaps to, around the border, so it's clear where it can land.
                    if let Some(step) = sn.step(bpb) {
                        let step_px = bar_px * step as f32;
                        if step_px >= 3.0 {
                            let mut g = sn.apply(bar - 4.0, bpb);
                            while g <= bar + 4.0 {
                                let gy = y_of(s.bar_to_s(g));
                                let on_bar = (g - g.round()).abs() < 1e-6;
                                painter.line_segment(
                                    [Pos2::new(rect.left() + RAIL_W + 8.0, gy), Pos2::new(ruler.right(), gy)],
                                    Stroke::new(1.0, t.accent.gamma_multiply(if on_bar { 0.45 } else { 0.2 })),
                                );
                                g += step;
                            }
                        }
                    }
                    let y = y_of(s.bar_to_s(bar));
                    painter.line_segment(
                        [Pos2::new(rect.left() + RAIL_W + 8.0, y), Pos2::new(ruler.right(), y)],
                        Stroke::new(2.0, t.accent),
                    );
                    tag(
                        &painter,
                        Pos2::new(rect.left() + CARDS_R - 128.0, y - 11.0),
                        Vec2::new(124.0, 22.0),
                        &fmt_position(bar, bpb),
                        t.accent,
                        t.ink,
                    );
                    if resp.drag_stopped() {
                        let now = if start { sec.start_bar } else { sec.end_bar };
                        if !same_line(bar, now) {
                            actions.push(Action::Run(aquafire_studio_engine::Command::MoveSectionEdge {
                                name: sec.name.clone(),
                                edge: if start {
                                    aquafire_studio_engine::SectionEdge::Start
                                } else {
                                    aquafire_studio_engine::SectionEdge::End
                                },
                                to_bar: bar.into(),
                                // Already snapped (or deliberately free with Shift).
                                snap: Snap::Off,
                            }));
                        }
                    }
                }
                if resp.drag_stopped() {
                    ui.data_mut(|d| d.remove::<Gesture>(gesture_id));
                }
            }
            Gesture::Edge { track, at_s, top } => {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
                if let Some(x) = col_of(track) {
                    let y = y_of(now);
                    lane_painter.line_segment(
                        [Pos2::new(x + 2.0, y), Pos2::new(x + col_w - 2.0, y)],
                        Stroke::new(2.0, t.accent),
                    );
                    let (bar, beat) = s.bar_beat(now + 1e-6);
                    tag(
                        &lane_painter,
                        Pos2::new(x + col_w / 2.0 - 34.0, if top { y - 26.0 } else { y + 4.0 }),
                        Vec2::new(68.0, 22.0),
                        &format!("{bar}.{beat}"),
                        t.accent,
                        t.ink,
                    );
                }
                if resp.drag_stopped() {
                    if let Some(tr) = s.track(track) {
                        actions.push(Action::Trim {
                            track: tr.name.clone(),
                            at_s,
                            start_s: top.then_some(now),
                            end_s: (!top).then_some(now),
                        });
                    }
                    ui.data_mut(|d| d.remove::<Gesture>(gesture_id));
                }
            }
            Gesture::Ride => {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                if let (Some(mut d), Some(i)) = (ride_drag.clone(), ride_edit) {
                    // It stays between its neighbours.
                    let lo = d.idx.checked_sub(1).map_or(0.0, |k| d.points[k].t_s + 0.01);
                    let hi = d.points.get(d.idx + 1).map_or(len, |r| r.t_s - 0.01);
                    let new = Ride { t_s: now.clamp(lo, hi.max(lo)), db: ride_level_at(i, pos.x) };
                    if d.points.get(d.idx).is_some_and(|r| *r != new) {
                        d.points[d.idx] = new;
                        actions.push(ride_cmd(i, &d.points, Some(d.stroke)));
                        ui.data_mut(|x| x.insert_temp(ride_id, d));
                    }
                }
                if resp.drag_stopped() || ride_drag.is_none() || ride_edit.is_none() {
                    ui.data_mut(|d| {
                        d.remove::<Gesture>(gesture_id);
                        d.remove::<RideDrag>(ride_id);
                    });
                }
            }
            Gesture::Range { track, from_s } => {
                let (a, b) = if now < from_s {
                    (now, from_s)
                } else {
                    (from_s, now)
                };
                band(a, b, track, t.accent.gamma_multiply(0.18), t.accent);
                if resp.drag_stopped() {
                    actions.push(Action::Select((b - a > 1e-6).then_some(Selection {
                        track,
                        a_s: a,
                        b_s: b,
                    })));
                    ui.data_mut(|d| d.remove::<Gesture>(gesture_id));
                }
            }
        }
    }
    // Let go outside the window (no pointer position): end the scrub where the playhead was.
    if matches!(ui.data(|d| d.get_temp::<Gesture>(gesture_id)), Some(Gesture::Scrub { .. }))
        && !ui.input(|i| i.pointer.primary_down())
    {
        scrub_ended = true;
        actions.push(Action::ScrubEnd(play_s));
        ui.data_mut(|d| d.remove::<Gesture>(gesture_id));
    }
    // A click on the playhead was a grab and let go; it already put the playhead back.
    if resp.clicked()
        && !scrub_ended
        && let Some(pos) = resp.interact_pointer_pos()
        && !in_bar(pos)
    {
        let sec_s = to_s(pos.y);
        let bar = s.s_to_bar(sec_s);
        if in_rail(pos) {
            // A click in the range strip (no drag) clears the range.
            if v.loop_bars.is_some() {
                actions.push(Action::Run(aquafire_studio_engine::Command::ClearLoop));
            }
        } else if pos.x < rect.left() + MAP_W {
            // A section is a place to go to; the range is set in the strip, not here.
            if let Some(sec) = s.section_at_bar(bar) {
                actions.push(Action::Locate(sec.start_bar));
            }
        } else if let Some(i) = ride_edit.filter(|_| in_ride_col(pos)) {
            // A click on the lane being edited puts a point of its volume line there.
            if ride_point_at(pos).is_none() {
                let (points, _) = ride_with(&s.tracks[i].strip.rides, Ride { t_s: snap(sec_s), db: ride_level_at(i, pos.x) });
                actions.push(ride_cmd(i, &points, None));
            }
        } else {
            // To the nearest beat (Shift: exactly where clicked).
            actions.push(Action::Locate(s.s_to_bar(snap(sec_s))));
            // A click on a MIDI track's notes picks the whole part (Delete removes it).
            let part = track_at(pos.x).filter(|tr| tr.is_midi()).and_then(|tr| {
                let a = tr.notes().iter().map(|n| n.t_s).reduce(f64::min)?;
                let b = tr.notes().iter().map(|n| n.t_s + n.len_s.max(0.05)).reduce(f64::max)?;
                (sec_s >= a - 0.5 && sec_s <= b + 0.5).then_some(Selection { track: tr.id, a_s: a, b_s: b })
            });
            let sel = part.or_else(|| {
                track_at(pos.x)
                    .filter(|tr| clip_edit::at(tr.clips(), sec_s, 0.0).is_some())
                    .map(|tr| Selection {
                        track: tr.id,
                        a_s: sec_s,
                        b_s: sec_s,
                    })
            });
            actions.push(Action::Select(sel));
        }
    }
    // A double click on a drum or keyboard track's lane opens its notes in the editor.
    if resp.double_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some(tr) = track_at(pos.x).filter(|tr| tr.is_midi())
    {
        actions.push(Action::SelectTrack(tr.id));
        actions.push(Action::EditNotes(tr.id));
    }
    // Take strips sit over the lanes and take their clicks.
    for (k, (r, track, take)) in strips.into_iter().enumerate() {
        let r = r.intersect(lanes_area);
        if r.width() <= 0.0 || r.height() <= 0.0 {
            continue;
        }
        let hit = ui.interact(r, ui.make_persistent_id(("take_strip", k)), Sense::click()).on_hover_text(format!("Take {take}: click to play it here"));
        if hit.hovered() {
            lane_painter.rect_stroke(r, CornerRadius::same(3), Stroke::new(1.5, t.bright), egui::StrokeKind::Inside);
        }
        if hit.clicked() {
            actions.push(Action::PickTake { track, take });
        }
    }
    // The producer's marks take their clicks too: click to go there, right-click to dismiss.
    for (r, i, take, m) in flags {
        let tr = &s.tracks[i];
        let r = r.expand2(Vec2::new(2.0, 0.0)).intersect(lanes_area);
        if r.width() <= 0.0 || r.height() <= 0.0 {
            continue;
        }
        let id = ui.make_persistent_id(("producer_mark", tr.id, (m.t_s * 1000.0) as i64, m.kind.label()));
        let said = match &m.dismissed {
            Some(why) if why.is_empty() => format!("{} (take {take})\nDismissed. Right-click to count it again", m.text),
            Some(why) => format!("{} (take {take})\nDismissed: {why}. Right-click to count it again", m.text),
            None => format!("{} (take {take})\nClick to go there. Right-click if it is not a fault", m.text),
        };
        let hit = ui.interact(r, id, Sense::click()).on_hover_text(said);
        if hit.hovered() {
            lane_painter.rect_stroke(r, CornerRadius::same(2), Stroke::new(1.5, t.bright), egui::StrokeKind::Outside);
        }
        if hit.clicked() {
            actions.push(Action::Locate(s.s_to_bar(m.t_s)));
        }
        widgets::typing_context_menu(&hit, |ui| {
            ui.set_min_width(300.0);
            ui.label(egui::RichText::new(&m.text).font(fonts::ui(12.0)).color(t.bright));
            if m.dismissed.is_some() {
                if ui.button("Count it again").clicked() {
                    actions.push(Action::Run(crate::producer::dismiss(s, tr, &m, "", true)));
                    ui.close();
                }
                return;
            }
            let mut why: String = ui.data(|d| d.get_temp(id)).unwrap_or_default();
            ui.label(egui::RichText::new("Not a fault? It is left out of every take's score here. Say why: the producer learns from it.").font(fonts::ui(12.0)).color(t.dim));
            let edit = ui.add(egui::TextEdit::singleline(&mut why).hint_text("Reason").desired_width(280.0));
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button("Dismiss").clicked() || enter {
                actions.push(Action::Run(crate::producer::dismiss(s, tr, &m, &why, false)));
                why.clear();
                ui.close();
            }
            ui.data_mut(|d| d.insert_temp(id, why));
        });
    }
    // A right-click on a point of the volume line takes it out.
    let ride_hit = resp.secondary_clicked().then(|| resp.interact_pointer_pos()).flatten().and_then(|p| Some((ride_edit?, ride_point_at(p)?)));
    if let Some((i, k)) = ride_hit {
        let mut points = s.tracks[i].strip.rides.clone();
        points.remove(k);
        actions.push(ride_cmd(i, &points, None));
        return actions;
    }
    context_menu(ui, &resp, s, play_s, v.snap, rect, &on_playhead, &to_s, &mut actions);
    actions
}

/// What a right-click landed on; kept while its menu is open.
#[derive(Debug, Clone)]
enum MenuFor {
    /// The playhead, at this position (snapped when right-clicked).
    Playhead { bar: f64 },
    /// A section card in the section map.
    Section { name: String },
    /// A stretch of the section map with no section, at this position.
    Gap { bar: f64 },
}

/// Right-click menus: on the playhead, split the section there; on a section card, delete it
/// and choose what happens to its bars.
#[allow(clippy::too_many_arguments)]
fn context_menu(
    ui: &mut Ui,
    resp: &egui::Response,
    s: &Song,
    play_s: f64,
    snap: Snap,
    rect: Rect,
    on_playhead: &dyn Fn(Pos2) -> bool,
    to_s: &dyn Fn(f32) -> f64,
    actions: &mut Vec<Action>,
) {
    use egui::RichText;
    use aquafire_studio_engine::{Command, SectionGap};
    let menu_id = ui.make_persistent_id("lanes_menu");
    let name_id = ui.make_persistent_id("lanes_menu_name");
    if resp.secondary_clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let target = if on_playhead(p) {
            Some(MenuFor::Playhead { bar: snap.apply(s.s_to_bar(play_s), s.beats_per_bar).max(1.0) })
        } else if p.x < rect.left() + MAP_W {
            let bar = s.s_to_bar(to_s(p.y));
            Some(match s.section_at_bar(bar) {
                Some(x) => MenuFor::Section { name: x.name.clone() },
                None => MenuFor::Gap { bar },
            })
        } else {
            None
        };
        ui.data_mut(|d| {
            d.remove::<String>(name_id);
            match target {
                Some(t) => {
                    d.insert_temp(menu_id, t);
                }
                None => d.remove::<MenuFor>(menu_id),
            }
        });
    }
    let Some(target) = ui.data(|d| d.get_temp::<MenuFor>(menu_id)) else {
        return;
    };
    resp.context_menu(|ui| {
        ui.set_min_width(280.0);
        match &target {
            MenuFor::Playhead { bar } => {
                let bar = *bar;
                let bpb = s.beats_per_bar;
                let at = fmt_position(bar, bpb);
                let Some(sec) = s.sections.iter().find(|x| x.start_bar - 1e-6 <= bar && bar < x.end_bar - 1e-6) else {
                    ui.label(format!("No section at {at} to split."));
                    return;
                };
                if same_line(sec.start_bar, bar) {
                    ui.label(format!("{at} is where {} starts.\nPut the playhead inside a section to split it.", sec.name));
                    return;
                }
                let first = Section { end_bar: bar, ..sec.clone() };
                let second = Section { start_bar: bar, ..sec.clone() };
                ui.label(RichText::new(format!("Split {} at {at}", sec.name)).strong());
                ui.label(format!("{} keeps {}; the new section gets {}.", sec.name, first.span(bpb), second.span(bpb)));
                let mut name = ui.data(|d| d.get_temp::<String>(name_id)).unwrap_or_default();
                let field = ui.add(egui::TextEdit::singleline(&mut name).hint_text("New section name").desired_width(260.0));
                if !field.has_focus() && name.is_empty() {
                    field.request_focus();
                }
                let taken = s.sections.iter().any(|x| x.name.eq_ignore_ascii_case(name.trim()));
                if taken {
                    ui.label(format!("There is already a section called “{}”.", name.trim()));
                }
                let ok = !name.trim().is_empty() && !taken;
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let split = crate::widgets::hw_button(ui, &crate::theme::FL, "Split", None, false, 30.0, ok).clicked() || (ok && enter);
                ui.data_mut(|d| d.insert_temp(name_id, name.clone()));
                if split {
                    actions.push(Action::Run(Command::SplitSection { at_bar: bar.into(), name: name.trim().to_string(), snap: Snap::Off }));
                    ui.data_mut(|d| d.remove::<MenuFor>(menu_id));
                    ui.close();
                }
            }
            MenuFor::Gap { bar } => {
                let bar = *bar;
                ui.label(RichText::new("New section here").strong());
                ui.label(if bar < 1.0 { "It takes the lead-in, up to the next section." } else { "It takes the whole stretch that has no section." });
                let mut name = ui.data(|d| d.get_temp::<String>(name_id)).unwrap_or_default();
                let field = ui.add(egui::TextEdit::singleline(&mut name).hint_text("New section name").desired_width(260.0));
                if !field.has_focus() && name.is_empty() {
                    field.request_focus();
                }
                let taken = s.sections.iter().any(|x| x.name.eq_ignore_ascii_case(name.trim()));
                if taken {
                    ui.label(format!("There is already a section called “{}”.", name.trim()));
                }
                let ok = !name.trim().is_empty() && !taken;
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let add = crate::widgets::hw_button(ui, &crate::theme::FL, "Add section", None, false, 30.0, ok).clicked() || (ok && enter);
                ui.data_mut(|d| d.insert_temp(name_id, name.clone()));
                if add {
                    let at_bar = if bar < 1.0 { 0.0 } else { bar };
                    actions.push(Action::Run(Command::AddSection { at_bar: at_bar.into(), name: name.trim().to_string() }));
                    ui.data_mut(|d| d.remove::<MenuFor>(menu_id));
                    ui.close();
                }
            }
            MenuFor::Section { name } => {
                let Some(i) = s.sections.iter().position(|x| &x.name == name) else {
                    ui.close();
                    return;
                };
                let sec = &s.sections[i];
                let bpb = s.beats_per_bar;
                let span = sec.span(bpb);
                // Rename.
                ui.label(RichText::new(format!("Rename {name}")).strong());
                let mut new_name = ui.data(|d| d.get_temp::<String>(name_id)).unwrap_or_else(|| name.clone());
                let mut rename = false;
                let taken = s.sections.iter().any(|x| x.name.eq_ignore_ascii_case(new_name.trim()) && !x.name.eq_ignore_ascii_case(name));
                ui.horizontal(|ui| {
                    let field = ui.add(egui::TextEdit::singleline(&mut new_name).hint_text("Section name").desired_width(190.0));
                    let ok = !new_name.trim().is_empty() && new_name.trim() != name && !taken;
                    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    rename = crate::widgets::hw_button(ui, &crate::theme::FL, "Rename", None, false, 30.0, ok).clicked() || (ok && enter);
                });
                if taken {
                    ui.label(format!("There is already a section called “{}”.", new_name.trim()));
                }
                ui.data_mut(|d| d.insert_temp(name_id, new_name.clone()));
                if rename {
                    actions.push(Action::Run(Command::RenameSection { from: name.clone(), to: new_name.trim().to_string() }));
                    ui.data_mut(|d| d.remove::<MenuFor>(menu_id));
                    ui.close();
                    return;
                }
                ui.separator();
                let n = aquafire_studio_engine::fmt_bar(sec.bars());
                let unit = if n == "1" { "bar" } else { "bars" };
                ui.label(RichText::new(format!("Delete {name} ({span})")).strong());
                ui.label("What should happen to its bars?");
                ui.add_space(4.0);
                let mut choice = None;
                let prev = i.checked_sub(1).map(|p| &s.sections[p]);
                let next = s.sections.get(i + 1);
                if ui
                    .add_enabled(prev.is_some(), egui::Button::new(match prev {
                        Some(p) => format!("{} takes them\n{} then runs {}", p.name, p.name, Section { end_bar: sec.end_bar, ..p.clone() }.span(bpb)),
                        None => "Previous section takes them\n(there is none)".into(),
                    }))
                    .clicked()
                {
                    choice = Some(SectionGap::MergePrevious);
                }
                if ui
                    .add_enabled(next.is_some(), egui::Button::new(match next {
                        Some(x) => format!("{} takes them\n{} then runs {}", x.name, x.name, Section { start_bar: sec.start_bar, ..x.clone() }.span(bpb)),
                        None => "Next section takes them\n(there is none)".into(),
                    }))
                    .clicked()
                {
                    choice = Some(SectionGap::MergeNext);
                }
                if ui.button(format!("Leave them without a section\n{span} stay as they are")).clicked() {
                    choice = Some(SectionGap::LeaveGap);
                }
                if ui
                    .button(format!("Take them out of the song\nremoves their audio; everything after moves up {n} {unit}"))
                    .clicked()
                {
                    choice = Some(SectionGap::CloseGap);
                }
                if let Some(then) = choice {
                    actions.push(Action::Run(Command::DeleteSection { name: name.clone(), then }));
                    ui.data_mut(|d| d.remove::<MenuFor>(menu_id));
                    ui.close();
                }
            }
        }
    });
}

/// "121" or "120.5".
/// Where a General MIDI drum note's ticks sit across a drum lane (0 left … 1 right).
pub fn drum_column(key: u8) -> f32 {
    match key {
        35 | 36 => 0.1,
        37..=40 => 0.27,
        42 | 44 | 46 => 0.44,
        41 | 43 | 45 | 47 | 48 | 50 => 0.62,
        49 | 51..=53 | 55 | 57 | 59 => 0.86,
        _ => 0.5,
    }
}

fn fmt_bpm(bpm: f64) -> String {
    aquafire_studio_engine::fmt_bar((bpm * 10.0).round() / 10.0)
}

fn tag(p: &egui::Painter, min: Pos2, size: Vec2, text: &str, fill: Color32, fg: Color32) {
    let r = Rect::from_min_size(min, size);
    p.rect_filled(r, CornerRadius::same(3), fill);
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        text,
        fonts::mono(11.0),
        fg,
    );
}

/// A dashed outline (Record's + Track button and the take being recorded).
fn dashed_rect(p: &egui::Painter, r: Rect, stroke: Stroke) {
    let seg = |a: Pos2, b: Pos2| {
        let len = a.distance(b);
        let d = (b - a) / len.max(1e-3);
        let mut k = 0.0;
        while k < len {
            let e = (k + 6.0).min(len);
            p.line_segment([a + d * k, a + d * e], stroke);
            k += 11.0;
        }
    };
    seg(r.left_top(), r.right_top());
    seg(r.right_top(), r.right_bottom());
    seg(r.right_bottom(), r.left_bottom());
    seg(r.left_bottom(), r.left_top());
}

#[cfg(test)]
mod tests {
    use super::parse_db;

    #[test]
    fn typed_levels() {
        assert_eq!(parse_db("-6"), Some(-6.0));
        assert_eq!(parse_db(" −6.5 dB"), Some(-6.5));
        assert_eq!(parse_db("+2"), Some(2.0));
        assert_eq!(parse_db("3,5db"), Some(3.5));
        assert_eq!(parse_db("40"), Some(12.0));
        assert_eq!(parse_db("-200"), Some(-96.0));
        assert_eq!(parse_db("loud"), None);
        assert_eq!(parse_db(""), None);
    }
}

//! The drum editor (BASELINE › Drum editor): a drum track's written notes over the whole song
//! area. Time runs top to bottom like the lanes; each drum of the kit is a column and each row
//! a step of the grid. Click to write a hit, right-click to remove one, drag to move. The
//! track's feel is not shown here: this is the part as written (with each hit's own nudge).
//! A keyboard track opens in the same editor: its keys are the columns, low to high, and a
//! note is as long as the key is held (drag its upper or lower edge: where it starts or ends).

use crate::fonts;
use crate::lanes;
use crate::theme::Theme;
use crate::widgets;
use eframe::egui::{self, Align2, Color32, CornerRadius, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use aquafire_studio_engine::{Command, NoteAt, NoteIn};
use aquafire_studio_model::{FEEL_PRESETS, Note, Pattern, Song, Track};
use aquafire_studio_plugins::Kit;
use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

const BAR_H: f32 = 44.0;
const HEAD_H: f32 = 46.0;
const RAIL_W: f32 = 132.0;
const SECTIONS_W: f32 = 84.0;
const VEL_W: f32 = 76.0;
pub const ZOOM_MIN: f32 = 16.0;
pub const ZOOM_MAX: f32 = 320.0;

/// The editor's grid: what a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Step {
    Eighth,
    #[default]
    Sixteenth,
    ThirtySecond,
    EighthTriplet,
    SixteenthTriplet,
}

impl Step {
    pub const ALL: [Step; 5] = [Step::Eighth, Step::Sixteenth, Step::ThirtySecond, Step::EighthTriplet, Step::SixteenthTriplet];
    pub fn label(self) -> &'static str {
        match self {
            Step::Eighth => "1/8",
            Step::Sixteenth => "1/16",
            Step::ThirtySecond => "1/32",
            Step::EighthTriplet => "1/8T",
            Step::SixteenthTriplet => "1/16T",
        }
    }
    pub fn beats(self) -> f64 {
        match self {
            Step::Eighth => 0.5,
            Step::Sixteenth => 0.25,
            Step::ThirtySecond => 0.125,
            Step::EighthTriplet => 1.0 / 3.0,
            Step::SixteenthTriplet => 1.0 / 6.0,
        }
    }
    pub fn parse(s: &str) -> Option<Step> {
        let s = s.trim().to_lowercase();
        Step::ALL.into_iter().find(|x| x.label().to_lowercase() == s)
    }
}

/// One drum of the kit: a column.
#[derive(Debug, Clone, PartialEq)]
pub struct Col {
    pub name: String,
    /// The note a new hit is written with.
    pub key: u8,
    /// Every note that plays this drum.
    pub keys: Vec<u8>,
}

/// The editor's columns: the kit's drums in the lanes' left-to-right order (kick … cymbals),
/// then any notes the kit has no drum for. `only_used`: just the drums the track plays.
pub fn columns(kit: Option<&Kit>, notes: &[Note], only_used: bool) -> Vec<Col> {
    let count = |k: u8| notes.iter().filter(|n| n.key == k).count();
    let mut cols: Vec<Col> = Vec::new();
    if let Some(kit) = kit {
        for (key, name) in &kit.map {
            match cols.iter_mut().find(|c| &c.name == name) {
                Some(c) => c.keys.push(*key),
                None => cols.push(Col { name: name.clone(), key: *key, keys: vec![*key] }),
            }
        }
    } else {
        for key in [36u8, 38, 42, 46, 44, 48, 45, 43, 51, 49, 57] {
            cols.push(Col { name: aquafire_studio_model::gm_drum_name(key).unwrap_or("Drum").to_string(), key, keys: vec![key] });
        }
    }
    for n in notes {
        if !cols.iter().any(|c| c.keys.contains(&n.key)) {
            cols.push(Col { name: aquafire_studio_model::gm_drum_name(n.key).map_or_else(|| format!("Note {}", n.key), str::to_string), key: n.key, keys: vec![n.key] });
        }
    }
    for c in &mut cols {
        // New hits use the note the track already plays this drum with.
        c.key = c.keys.iter().copied().max_by_key(|k| (count(*k), std::cmp::Reverse(*k))).unwrap_or(c.key);
    }
    if only_used {
        cols.retain(|c| c.keys.iter().any(|k| count(*k) > 0));
    }
    cols.sort_by(|a, b| lanes::drum_column(a.key).total_cmp(&lanes::drum_column(b.key)).then(a.key.cmp(&b.key)));
    cols
}

/// A keyboard's columns: one per key, low to high, from C3 to C6 or as far as the notes go.
pub fn pitch_columns(notes: &[Note]) -> Vec<Col> {
    let lo = notes.iter().map(|n| n.key).min().map_or(48, |k| k.saturating_sub(5).min(48)) / 12 * 12;
    let hi = notes.iter().map(|n| n.key).max().map_or(84, |k| k.saturating_add(5).max(84)) as u32;
    let hi = (hi.div_ceil(12) * 12).min(127) as u8;
    (lo..=hi).map(|k| Col { name: aquafire_studio_model::tab::pitch_name(k), key: k, keys: vec![k] }).collect()
}

/// The editor's columns for `track`: its kit's drums, or a keyboard's keys.
pub fn cols_of(track: &Track, kit: Option<&Kit>, only_used: bool) -> Vec<Col> {
    if track.is_keys() { pitch_columns(track.notes()) } else { columns(kit, track.notes(), only_used) }
}

fn black_key(key: u8) -> bool {
    matches!(key % 12, 1 | 3 | 6 | 8 | 10)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Drag {
    /// A keyboard note's lower edge: the note, and how long it is now held (beats).
    Len { t_s: f64, key: u8, beats: f64 },
    /// A keyboard note's upper edge: the note, and the beat it now starts on (it still ends
    /// where it did).
    Start { t_s: f64, key: u8, beat: f64 },
    None,
    /// Moving the selection: where the pointer went down, the beat the grabbed note is
    /// written on (that note lands on the grid), and how far it has gone.
    Move { from: Pos2, anchor: f64, beats: f64, cols: i32, free: bool },
    /// Dragging the playhead in the bar rail: the beat it was last put on.
    Seek { last: f64 },
    Box { a: Pos2, b: Pos2 },
    Paint { col: usize, last: i64 },
    Vel,
}

pub struct State {
    /// The track being edited.
    pub open: Option<u32>,
    pub step: Step,
    /// Pixels per beat.
    pub zoom: f32,
    /// The beat (from bar 1) at the top of the view; NaN until first shown.
    pub top_beat: f64,
    pub follow: bool,
    /// B: dragging writes a hit on every step.
    pub paint: bool,
    pub only_used: bool,
    /// The selected hits: where each is written (seconds) and its note.
    pub sel: Vec<(f64, u8)>,
    /// The column last touched (its hits show in the strength strip).
    pub column: Option<u8>,
    /// How long a new keyboard note is held, beats (0: one step).
    pub len_beats: f64,
    last_vel: HashMap<u8, u8>,
    drag: Drag,
    /// Copied hits: beats from the start of the bar the first was in, note, strength, nudge.
    clip: Vec<(f64, u8, u8, f32, f64)>,
    stroke: u32,
    patterns: Vec<Pattern>,
    patterns_at: Option<Instant>,
    name: String,
    /// What the pointer is over, for the readout.
    pub hover: String,
}

impl Default for State {
    fn default() -> State {
        State {
            open: None,
            step: Step::Sixteenth,
            zoom: 72.0,
            top_beat: f64::NAN,
            follow: true,
            paint: false,
            only_used: false,
            sel: Vec::new(),
            column: None,
            len_beats: 0.0,
            last_vel: HashMap::new(),
            drag: Drag::None,
            clip: Vec::new(),
            stroke: 1,
            patterns: Vec::new(),
            patterns_at: None,
            name: String::new(),
            hover: String::new(),
        }
    }
}

impl State {
    /// Opens the editor on `track` (or closes it with `None`).
    pub fn show(&mut self, track: Option<u32>) {
        if self.open != track {
            self.open = track;
            self.sel.clear();
            self.drag = Drag::None;
            self.top_beat = f64::NAN;
        }
    }

    /// Puts `bar` near the top of the view.
    pub fn go_to(&mut self, bar: f64, beats_per_bar: u32) {
        self.top_beat = (bar - 1.0) * beats_per_bar as f64 - 1.0;
    }

    fn is_sel(&self, n: &Note) -> bool {
        self.sel.iter().any(|(t, k)| *k == n.key && (t - n.t_s).abs() < 1e-3)
    }
}

pub enum Action {
    Run(Command),
    /// Play a drum now.
    Hit(u8, u8),
    Locate(f64),
    Close,
}

pub struct View<'a> {
    pub t: &'a Theme,
    pub song: &'a Song,
    pub track: &'a Track,
    pub kit: Option<&'a Kit>,
    pub color: Color32,
    pub play_s: f64,
    pub playing: bool,
    pub loop_bars: Option<(f64, f64)>,
    pub album: &'a Path,
}

impl View<'_> {
    /// Beats from bar 1.
    fn beat_of(&self, s: f64) -> f64 {
        (s - self.song.bar1_offset_s) / self.song.beat_s()
    }
    fn s_of(&self, beat: f64) -> f64 {
        self.song.bar1_offset_s + beat * self.song.beat_s()
    }
    fn bar_of_beat(&self, beat: f64) -> f64 {
        1.0 + beat / self.song.beats_per_bar as f64
    }
    fn at(&self, n: &Note) -> NoteAt {
        NoteAt { bar: self.song.s_to_bar(n.t_s), key: n.key }
    }
    fn name(&self) -> String {
        self.track.name.clone()
    }
    fn selected(&self, st: &State) -> Vec<Note> {
        self.track.notes().iter().filter(|n| st.is_sel(n)).copied().collect()
    }
    fn edit(&self, st: &State, remove: Vec<NoteAt>, add: Vec<NoteIn>, stroke: bool) -> Action {
        Action::Run(Command::EditNotes { track: self.name(), remove, add, stroke: stroke.then_some(st.stroke) })
    }
}

/// The selection moved by `beats` and `cols` columns, as one edit. `free`: keep what is off
/// the grid as each hit's nudge.
fn moved(v: &View, st: &mut State, cols: &[Col], beats: f64, dcol: i32, free: bool) -> Option<Action> {
    let sel = v.selected(st);
    if sel.is_empty() || (beats == 0.0 && dcol == 0) {
        return None;
    }
    let step = st.step.beats();
    let mut add = Vec::new();
    for n in &sel {
        let raw = v.beat_of(n.t_s) + beats;
        let (written, nudge) = if free {
            let w = (raw / step).round() * step;
            (w, n.nudge_ms + ((raw - w) * v.song.beat_s() * 1000.0) as f32)
        } else {
            (raw, n.nudge_ms)
        };
        let key = if dcol == 0 {
            n.key
        } else {
            let i = cols.iter().position(|c| c.keys.contains(&n.key))? as i32 + dcol;
            cols.get(usize::try_from(i).ok()?)?.key
        };
        let t = v.s_of(written);
        if t < 0.0 || t >= v.song.length_s {
            return None;
        }
        add.push(NoteIn { bar: v.bar_of_beat(written), key, vel: n.vel, nudge_ms: nudge, stop_s: n.len_s });
    }
    let remove = sel.iter().map(|n| v.at(n)).collect();
    st.sel = add.iter().map(|a| (v.song.bar_to_s(a.bar), a.key)).collect();
    Some(v.edit(st, remove, add, false))
}

/// The editor's keys (when no text field has the keyboard). Keys it uses are taken, so the
/// lanes' own hotkeys don't also fire.
pub fn keys(ctx: &egui::Context, v: &View, st: &mut State) -> Vec<Action> {
    let mut out = Vec::new();
    let cols = cols_of(v.track, v.kit, st.only_used);
    let none = egui::Modifiers::NONE;
    let cmd = egui::Modifiers::COMMAND;
    let (esc, del, all, dup, paint, up, down) = ctx.input_mut(|i| {
        (
            i.consume_key(none, Key::Escape),
            i.consume_key(none, Key::Delete) || i.consume_key(none, Key::Backspace),
            i.consume_key(cmd, Key::A),
            i.consume_key(cmd, Key::D),
            i.consume_key(none, Key::B),
            i.consume_key(none, Key::ArrowUp),
            i.consume_key(none, Key::ArrowDown),
        )
    });
    let (left, right) = if st.sel.is_empty() { (false, false) } else { ctx.input_mut(|i| (i.consume_key(none, Key::ArrowLeft), i.consume_key(none, Key::ArrowRight))) };
    let (copy, cut, paste) = ctx.input(|i| {
        let has = |f: fn(&egui::Event) -> bool| i.events.iter().any(f);
        (has(|e| matches!(e, egui::Event::Copy)), has(|e| matches!(e, egui::Event::Cut)), has(|e| matches!(e, egui::Event::Paste(_))))
    });
    if esc {
        if st.sel.is_empty() {
            out.push(Action::Close);
        } else {
            st.sel.clear();
        }
    }
    if paint {
        st.paint = !st.paint;
    }
    if all {
        st.sel = v.track.notes().iter().map(|n| (n.t_s, n.key)).collect();
    }
    let sel = v.selected(st);
    if (copy || cut) && !sel.is_empty() {
        let bpb = v.song.beats_per_bar as f64;
        let first = sel.iter().map(|n| v.beat_of(n.t_s)).fold(f64::INFINITY, f64::min);
        let base = (first / bpb + 1e-6).floor() * bpb;
        st.clip = sel.iter().map(|n| (v.beat_of(n.t_s) - base, n.key, n.vel, n.nudge_ms, n.len_s)).collect();
        // So the system clipboard has something and Ctrl+V reaches us.
        ctx.copy_text(format!("{} notes", st.clip.len()));
    }
    if (del || cut) && !sel.is_empty() {
        out.push(v.edit(st, sel.iter().map(|n| v.at(n)).collect(), Vec::new(), false));
        st.sel.clear();
    }
    if paste && !st.clip.is_empty() {
        let bpb = v.song.beats_per_bar as f64;
        let base = (v.beat_of(v.play_s) / bpb + 1e-6).floor() * bpb;
        let add: Vec<NoteIn> = st.clip.iter().map(|(b, key, vel, nudge, stop)| NoteIn { bar: v.bar_of_beat(base + b), key: *key, vel: *vel, nudge_ms: *nudge, stop_s: *stop }).filter(|n| v.song.bar_to_s(n.bar) < v.song.length_s).collect();
        st.sel = add.iter().map(|a| (v.song.bar_to_s(a.bar), a.key)).collect();
        out.push(v.edit(st, Vec::new(), add, false));
    }
    if dup && !sel.is_empty() {
        let bpb = v.song.beats_per_bar as f64;
        let (a, b) = sel.iter().map(|n| v.beat_of(n.t_s)).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| (a.min(x), b.max(x)));
        let span = b - a + st.step.beats();
        // Whole beats, or whole bars once it is most of a bar.
        let len = if span > bpb * 0.75 { (span / bpb - 1e-6).ceil() * bpb } else { (span - 1e-6).ceil().max(1.0) };
        let add: Vec<NoteIn> = sel.iter().map(|n| NoteIn { bar: v.bar_of_beat(v.beat_of(n.t_s) + len), key: n.key, vel: n.vel, nudge_ms: n.nudge_ms, stop_s: n.len_s }).filter(|n| v.song.bar_to_s(n.bar) < v.song.length_s).collect();
        st.sel = add.iter().map(|a| (v.song.bar_to_s(a.bar), a.key)).collect();
        out.push(v.edit(st, Vec::new(), add, false));
    }
    let step = st.step.beats();
    if up || down {
        if st.sel.is_empty() {
            st.top_beat += if up { -1.0 } else { 1.0 } * v.song.beats_per_bar as f64;
        } else if let Some(a) = moved(v, st, &cols, if up { -step } else { step }, 0, false) {
            out.push(a);
        }
    }
    if (left || right)
        && let Some(a) = moved(v, st, &cols, 0.0, if left { -1 } else { 1 }, false)
    {
        out.push(a);
    }
    out
}

fn short(name: &str) -> String {
    name.replace('_', " ")
}

pub fn draw(ui: &mut Ui, rect: Rect, v: &View, st: &mut State) -> Vec<Action> {
    let t = v.t;
    let mut out = Vec::new();
    let song = v.song;
    let notes = v.track.notes();
    let bpb = song.beats_per_bar as f64;
    let pitched = v.track.is_keys();
    let cols = cols_of(v.track, v.kit, st.only_used);
    let step = st.step.beats();
    let (first_beat, last_beat) = (v.beat_of(0.0), v.beat_of(song.length_s));
    if st.patterns_at.is_none_or(|at| at.elapsed().as_secs() >= 4) {
        st.patterns = Pattern::list(v.album);
        st.patterns_at = Some(Instant::now());
    }

    let bar = Rect::from_min_max(rect.min, Pos2::new(rect.right() - 12.0, rect.top() + BAR_H));
    let head = Rect::from_min_max(Pos2::new(rect.left(), bar.bottom()), Pos2::new(rect.right() - 12.0, bar.bottom() + HEAD_H));
    let body = Rect::from_min_max(Pos2::new(rect.left(), head.bottom()), Pos2::new(rect.right() - 12.0, rect.bottom() - 8.0));
    let rail = Rect::from_min_max(body.min, Pos2::new(body.left() + RAIL_W, body.bottom()));
    let strip = Rect::from_min_max(Pos2::new(body.right() - VEL_W, body.top()), body.max);
    let grid = Rect::from_min_max(Pos2::new(rail.right(), body.top()), Pos2::new(strip.left() - 8.0, body.bottom()));
    let col_w = if cols.is_empty() { grid.width() } else { (grid.width() / cols.len() as f32).min(96.0) };
    let grid = Rect::from_min_max(grid.min, Pos2::new(grid.left() + col_w * cols.len().max(1) as f32, grid.bottom()));

    // The view: where it starts, following the playhead.
    let visible = (body.height() / st.zoom) as f64;
    let play_beat = v.beat_of(v.play_s);
    if st.top_beat.is_nan() {
        st.top_beat = (play_beat / bpb).floor() * bpb - 1.0;
    }
    if st.follow && v.playing && st.drag == Drag::None && !(st.top_beat + visible * 0.05..st.top_beat + visible * 0.8).contains(&play_beat) {
        st.top_beat = play_beat - visible * 0.15;
    }

    // ---- The bar: grid, modes, feel, patterns, tidy ------------------------------------
    ui.scope_builder(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.add_space(8.0);
        ui.label(egui::RichText::new(format!("{} · notes", v.track.name)).font(fonts::heading(18.0)).color(t.bright));
        ui.add_space(6.0);
        let labels: Vec<&str> = Step::ALL.iter().map(|s| s.label()).collect();
        if let Some(i) = widgets::segmented(ui, t, &labels, Step::ALL.iter().position(|s| *s == st.step).unwrap_or(1), 28.0, false) {
            st.step = Step::ALL[i];
        }
        let chip = |ui: &mut Ui, text: &str, on: bool, tip: &str| widgets::pill_sized(ui, t, text, on, 28.0).on_hover_text(tip).clicked();
        if chip(ui, "Follow", st.follow, "Keep the playhead in view while the song plays") {
            st.follow = !st.follow;
        }
        if chip(ui, "Paint", st.paint, "B · dragging writes a hit on every step it crosses") {
            st.paint = !st.paint;
        }
        if !pitched && chip(ui, if st.only_used { "Used drums" } else { "All drums" }, st.only_used, "Show every drum of the kit, or only the ones this track plays") {
            st.only_used = !st.only_used;
        }
        // Feel.
        let feel = v.track.midi.as_ref().map(|m| m.feel).unwrap_or_default();
        if !pitched {
        ui.menu_button(egui::RichText::new(format!("Feel: {} ▾", feel.preset_name().unwrap_or("Your own"))).font(fonts::semi(13.0)).color(t.bright), |ui| {
            ui.set_min_width(300.0);
            ui.label(egui::RichText::new("How the written notes are played. The notes here never change.").font(fonts::ui(12.0)).color(t.dim));
            for (id, name, about) in FEEL_PRESETS {
                if ui.selectable_label(feel.preset_name() == Some(name), format!("{name} · {about}")).clicked() {
                    out.push(Action::Run(feel_cmd(v, |c| {
                        if let Command::SetFeel { preset, .. } = c {
                            *preset = Some(id.to_string());
                        }
                    })));
                }
            }
            if !feel.is_off() {
                ui.separator();
                let mut pct = feel.amount * 100.0;
                if ui.add(egui::Slider::new(&mut pct, 5.0..=100.0).suffix("%").text("How much")).changed() {
                    out.push(Action::Run(feel_cmd(v, |c| {
                        if let Command::SetFeel { amount, .. } = c {
                            *amount = Some(pct / 100.0);
                        }
                    })));
                }
                let mut sw = feel.swing * 100.0;
                if ui.add(egui::Slider::new(&mut sw, 0.0..=100.0).suffix("%").text("Swing")).changed() {
                    out.push(Action::Run(feel_cmd(v, |c| {
                        if let Command::SetFeel { swing, .. } = c {
                            *swing = Some(sw / 100.0);
                        }
                    })));
                }
                if widgets::pill_small(ui, t, "Another take").on_hover_text("The same feel, played a little differently").clicked() {
                    out.push(Action::Run(feel_cmd(v, |c| {
                        if let Command::SetFeel { seed, .. } = c {
                            *seed = Some(feel.seed.wrapping_add(1));
                        }
                    })));
                }
            }
        });
        }
        // Patterns.
        let sel = v.selected(st);
        let (from_bar, bars) = if !sel.is_empty() {
            let (a, b) = sel.iter().map(|n| song.s_to_bar(n.t_s)).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| (a.min(x), b.max(x)));
            ((a + 1e-6).floor(), ((b + 1e-6).floor() - (a + 1e-6).floor()) as u32 + 1)
        } else if let Some((a, b)) = v.loop_bars {
            (a.round(), (b - a).round().max(1.0) as u32)
        } else {
            ((song.s_to_bar(v.play_s) + 1e-6).floor().max(1.0), 1)
        };
        if !pitched {
        widgets::typing_menu_button(ui, egui::RichText::new("Patterns ▾").font(fonts::semi(13.0)).color(t.bright), |ui| {
            ui.set_min_width(320.0);
            let what = if bars == 1 { format!("bar {from_bar:.0}") } else { format!("bars {from_bar:.0}–{:.0}", from_bar + bars as f64 - 1.0) };
            ui.label(egui::RichText::new(format!("Save {what} as a pattern (from the selection, the loop, or the bar at the playhead)")).font(fonts::ui(12.0)).color(t.dim));
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut st.name).hint_text("Name").desired_width(180.0));
                if widgets::hw_button(ui, t, "Save", None, false, 30.0, !st.name.trim().is_empty()).clicked() {
                    out.push(Action::Run(Command::SavePattern { track: v.name(), name: st.name.trim().to_string(), from_bar, bars }));
                    st.name.clear();
                    st.patterns_at = None;
                    ui.close();
                }
            });
            ui.separator();
            if st.patterns.is_empty() {
                ui.label(egui::RichText::new("No patterns saved in this album yet.").font(fonts::ui(12.0)).color(t.dim));
            }
            let at = (song.s_to_bar(v.play_s) + 1e-6).floor().max(1.0);
            for p in &st.patterns {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(format!("{} · {} bar{}", p.name, p.bars, if p.bars == 1 { "" } else { "s" })).font(fonts::semi(13.0)).color(t.bright));
                    if widgets::pill_small(ui, t, &format!("Stamp at bar {at:.0}")).on_hover_text("Writes it from the bar the playhead is in, replacing what is there").clicked() {
                        out.push(Action::Run(Command::StampPattern { track: v.name(), name: p.name.clone(), at_bar: at, times: None, replace: None }));
                        ui.close();
                    }
                    if let Some((a, b)) = v.loop_bars
                        && widgets::pill_small(ui, t, "Fill the loop").on_hover_text("Repeats it across the looped bars").clicked()
                    {
                        let times = ((b - a) / p.bars as f64 - 1e-6).ceil().max(1.0) as u32;
                        out.push(Action::Run(Command::StampPattern { track: v.name(), name: p.name.clone(), at_bar: a, times: Some(times), replace: None }));
                        ui.close();
                    }
                    if widgets::pill_small(ui, t, "Delete").clicked() {
                        out.push(Action::Run(Command::DeletePattern { name: p.name.clone() }));
                        st.patterns_at = None;
                        ui.close();
                    }
                });
            }
        });
        }
        // Tidy: onto the grid.
        let nudged = notes.iter().filter(|n| n.nudge_ms != 0.0).count();
        let off = notes.iter().filter(|n| {
            let b = v.beat_of(n.t_s);
            (b - aquafire_studio_model::Grid::Auto.nearest(b)).abs() * song.beat_s() > 0.0005
        }).count();
        ui.menu_button(egui::RichText::new("Grid ▾").font(fonts::semi(13.0)).color(if off > 0 { t.orange } else { t.bright }), |ui| {
            ui.set_min_width(320.0);
            let range = (!sel.is_empty()).then(|| (from_bar, from_bar + bars as f64));
            let scope = if range.is_some() { "the selected bars" } else { "the whole track" };
            ui.label(egui::RichText::new(format!("{off} of {} notes are written off the grid · {nudged} have a nudge", notes.len())).font(fonts::ui(12.0)).color(t.dim));
            if widgets::pill_small(ui, t, &format!("Quantize {scope} to {}", st.step.label())).on_hover_text(if pitched { "Moves every note onto the nearest step of the editor's grid and rounds how long it is held: it plays exactly in time" } else { "Moves every note onto the nearest step of the editor's grid: it plays exactly in time" }).clicked() {
                out.push(Action::Run(Command::Quantize { track: v.name(), grid: Some(st.step.label().to_string()), strength: None, lengths: Some(pitched), from_bar: range.map(|r| r.0), to_bar: range.map(|r| r.1) }));
            }
            if widgets::pill_small(ui, t, "Quantize half way").on_hover_text("The same, but each note only goes half the way to its step: tighter, still played by hand").clicked() {
                out.push(Action::Run(Command::Quantize { track: v.name(), grid: Some(st.step.label().to_string()), strength: Some(0.5), lengths: None, from_bar: range.map(|r| r.0), to_bar: range.map(|r| r.1) }));
            }
            ui.separator();
            if widgets::pill_small(ui, t, &format!("Straighten {scope}")).on_hover_text("Writes every note on the grid and keeps the difference as its nudge: nothing sounds different").clicked() {
                out.push(Action::Run(Command::Straighten { track: v.name(), grid: None, from_bar: range.map(|r| r.0), to_bar: range.map(|r| r.1) }));
            }
            if widgets::hw_button(ui, t, &format!("Clear the nudges of {scope}"), None, false, 30.0, nudged > 0).on_hover_text("Every note exactly where it is written. Feel is what makes it human after that").clicked() {
                out.push(Action::Run(Command::ClearNudges { track: v.name(), from_bar: range.map(|r| r.0), to_bar: range.map(|r| r.1) }));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::pill_small(ui, t, "Close").on_hover_text("Esc · back to the tracks").clicked() {
                out.push(Action::Close);
            }
            ui.label(egui::RichText::new(&st.hover).font(fonts::mono(11.0)).color(t.dim));
        });
    });

    // ---- Pointer ---------------------------------------------------------------------
    let resp = ui.interact(body, ui.make_persistent_id("drum_editor_body"), Sense::click_and_drag());
    let head_resp = ui.interact(head, ui.make_persistent_id("drum_editor_head"), Sense::click());
    let (pos, primary_pressed, primary_down, primary_released, secondary_down, mods) =
        ui.input(|i| (i.pointer.latest_pos(), i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.primary_released(), i.pointer.secondary_down(), i.modifiers));
    let over = resp.hovered() || resp.is_pointer_button_down_on();
    if resp.hovered() {
        let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
        if zoom != 1.0
            && let Some(p) = pos
        {
            let at = st.top_beat + ((p.y - body.top()) / st.zoom) as f64;
            st.zoom = (st.zoom * zoom).clamp(ZOOM_MIN, ZOOM_MAX);
            st.top_beat = at - ((p.y - body.top()) / st.zoom) as f64;
        } else if scroll != 0.0 && !mods.alt {
            st.top_beat -= (scroll / st.zoom) as f64;
        }
    }
    st.top_beat = st.top_beat.clamp(first_beat - 2.0, (last_beat - visible * 0.5).max(first_beat - 2.0));
    let (top, zoom) = (st.top_beat, st.zoom);
    let y_of = |beat: f64| body.top() + ((beat - top) as f32) * zoom;
    let beat_at = |y: f32| top + ((y - body.top()) / zoom) as f64;
    let col_at = |x: f32| (((x - grid.left()) / col_w).floor() as i64).clamp(0, cols.len() as i64 - 1) as usize;
    let col_of = |key: u8| cols.iter().position(|c| c.keys.contains(&key));
    let note_h = ((step as f32) * zoom - 1.0).clamp(5.0, 26.0);
    let cell_of = |beat: f64| (beat / step + 1e-6).floor() as i64;
    // A keyboard note is as tall as it is long (one with no length written plays half a beat).
    let held = |n: &Note| if n.len_s > 0.0 { n.len_s / song.beat_s() } else { 0.5 };
    let h_of = |n: &Note| if pitched { ((held(n) as f32) * zoom - 1.0).max(5.0) } else { note_h };
    let new_len = if st.len_beats > 0.0 { st.len_beats } else { step };
    let new_stop = if pitched { new_len * song.beat_s() } else { 0.0 };
    let note_under = |p: Pos2| {
        if !grid.contains(p) || cols.is_empty() {
            return None;
        }
        let c = col_at(p.x);
        notes.iter().filter(|n| col_of(n.key) == Some(c)).filter(|n| (y_of(v.beat_of(n.t_s)) - 1.0..=y_of(v.beat_of(n.t_s)) + h_of(n)).contains(&p.y)).max_by(|a, b| a.t_s.total_cmp(&b.t_s)).copied()
    };
    // The lower edge of a keyboard note, where its end is dragged, and the upper edge, where
    // its start is (a note too short for both has the lower one).
    let on_edge = |n: &Note, p: Pos2| pitched && p.y >= y_of(v.beat_of(n.t_s)) + h_of(n) - (h_of(n) * 0.35).min(7.0);
    let on_top = |n: &Note, p: Pos2| pitched && h_of(n) >= 14.0 && p.y <= y_of(v.beat_of(n.t_s)) + (h_of(n) * 0.3).min(6.0);
    // The playhead goes where the pointer is: on the grid, or anywhere with Shift.
    let seek_beat = |y: f32, free: bool| (if free { beat_at(y) } else { (beat_at(y) / step).round() * step }).max(first_beat);
    // The hits the strength strip shows.
    let shown: Vec<Note> = if !st.sel.is_empty() { v.selected(st) } else { notes.iter().filter(|n| st.column.is_some_and(|k| col_of(k) == col_of(n.key))).copied().collect() };
    let set_vel = |p: Pos2, st: &mut State, out: &mut Vec<Action>| {
        let vel = (((p.x - strip.left()) / strip.width()).clamp(0.0, 1.0) * 126.0).round() as u8 + 1;
        if let Some(n) = shown.iter().filter(|n| (y_of(v.beat_of(n.t_s)) - 3.0..=y_of(v.beat_of(n.t_s)) + note_h + 3.0).contains(&p.y)).min_by(|a, b| (y_of(v.beat_of(a.t_s)) - p.y).abs().total_cmp(&(y_of(v.beat_of(b.t_s)) - p.y).abs()))
            && n.vel != vel
        {
            st.last_vel.insert(n.key, vel);
            out.push(Action::Run(Command::SetVelocity { track: v.name(), notes: vec![v.at(n)], vel: Some(vel), by: None }));
        }
    };

    st.hover.clear();
    if let Some(p) = pos.filter(|p| over && grid.contains(*p) && !cols.is_empty()) {
        let b = beat_at(p.y);
        let c = &cols[col_at(p.x)];
        let bar_n = (b / bpb).floor();
        let under = note_under(p);
        st.hover = format!("bar {} · beat {:.2} · {}{}", bar_n as i64 + 1, b - bar_n * bpb + 1.0, short(&c.name), under.map_or(String::new(), |n| format!(" · {}{}", n.vel, if n.nudge_ms != 0.0 { format!(" · {:+.0} ms", n.nudge_ms) } else { String::new() }) + &if pitched { format!(" · held {:.2} beats", held(&n)) } else if n.len_s > 0.0 { format!(" · stopped after {:.2} s", n.len_s) } else { String::new() }));
        if under.is_some_and(|n| on_edge(&n, p) || on_top(&n, p)) && st.drag == Drag::None {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        // Alt + wheel: how hard the hit under the pointer is.
        let wheel = ui.input(|i| if i.modifiers.alt { i.smooth_scroll_delta.y + i.smooth_scroll_delta.x } else { 0.0 });
        if let Some(n) = under
            && wheel != 0.0
        {
            let by = if wheel > 0.0 { 4 } else { -4 };
            st.last_vel.insert(n.key, (n.vel as i32 + by).clamp(1, 127) as u8);
            out.push(Action::Run(Command::SetVelocity { track: v.name(), notes: vec![v.at(&n)], vel: None, by: Some(by) }));
        }
    }

    // Right button: erase what it passes over.
    if secondary_down
        && over
        && let Some(n) = pos.and_then(note_under)
    {
        st.sel.retain(|(t, k)| !(*k == n.key && (t - n.t_s).abs() < 1e-3));
        out.push(v.edit(st, vec![v.at(&n)], Vec::new(), true));
    }

    if primary_pressed
        && over
        && let Some(p) = pos
    {
        if rail.contains(p) || (mods.alt && grid.contains(p)) {
            // The playhead: a click puts it there, a drag takes it along.
            let b = seek_beat(p.y, mods.shift);
            out.push(Action::Locate(v.bar_of_beat(b)));
            st.drag = Drag::Seek { last: b };
        } else if strip.contains(p) {
            st.drag = Drag::Vel;
        } else if grid.contains(p) && !cols.is_empty() {
            let c = col_at(p.x);
            st.column = Some(cols[c].key);
            if let Some(n) = note_under(p) {
                if mods.command {
                    if st.is_sel(&n) {
                        st.sel.retain(|(t, k)| !(*k == n.key && (t - n.t_s).abs() < 1e-3));
                    } else {
                        st.sel.push((n.t_s, n.key));
                    }
                } else {
                    if !st.is_sel(&n) {
                        st.sel = vec![(n.t_s, n.key)];
                    }
                    st.last_vel.insert(n.key, n.vel);
                    if pitched {
                        st.len_beats = held(&n);
                    }
                    if on_edge(&n, p) {
                        st.drag = Drag::Len { t_s: n.t_s, key: n.key, beats: held(&n) };
                    } else if on_top(&n, p) {
                        st.drag = Drag::Start { t_s: n.t_s, key: n.key, beat: v.beat_of(n.t_s) };
                    } else {
                        out.push(Action::Hit(n.key, n.vel));
                        st.drag = Drag::Move { from: p, anchor: v.beat_of(n.t_s), beats: 0.0, cols: 0, free: false };
                    }
                }
            } else if mods.command {
                st.sel.clear();
                st.drag = Drag::Box { a: p, b: p };
            } else {
                let cell = cell_of(beat_at(p.y));
                let beat = cell as f64 * step;
                let key = cols[c].key;
                let vel = st.last_vel.get(&key).copied().unwrap_or(100);
                if (0.0..song.length_s).contains(&v.s_of(beat)) {
                    out.push(v.edit(st, Vec::new(), vec![NoteIn { bar: v.bar_of_beat(beat), key, vel, nudge_ms: 0.0, stop_s: new_stop }], st.paint));
                    out.push(Action::Hit(key, vel));
                    st.sel = vec![(v.s_of(beat), key)];
                    st.drag = if st.paint { Drag::Paint { col: c, last: cell } } else { Drag::Move { from: p, anchor: beat, beats: 0.0, cols: 0, free: false } };
                }
            }
        }
    }
    if primary_down
        && let Some(p) = pos
    {
        match &mut st.drag {
            Drag::Move { from, anchor, beats, cols: dc, free } => {
                let raw = ((p.y - from.y) / zoom) as f64;
                *free = mods.shift;
                // The grabbed note's start lands on a step, wherever it was before.
                *beats = if (p.y - from.y).abs() < 4.0 { 0.0 } else if mods.shift { raw } else { ((*anchor + raw) / step).round() * step - *anchor };
                if beats.abs() < 1e-9 {
                    *beats = 0.0;
                }
                *dc = if cols.is_empty() { 0 } else { col_at(p.x) as i32 - col_at(from.x) as i32 };
            }
            Drag::Len { t_s, beats, .. } => {
                // The end lands on a step (the start stays where it is).
                let start = v.beat_of(*t_s);
                let mut end = if mods.shift { beat_at(p.y) } else { (beat_at(p.y) / step).round() * step };
                if !mods.shift && end < start + step * 0.25 {
                    end = ((start + step * 0.25) / step).ceil() * step;
                }
                *beats = (end - start).max(0.03125);
            }
            Drag::Start { t_s, key, beat } => {
                // The start lands on a step; the end stays where it is.
                let (t0, k0) = (*t_s, *key);
                if let Some(n) = notes.iter().find(|n| n.key == k0 && (n.t_s - t0).abs() < 1e-3) {
                    let end = v.beat_of(n.t_s) + held(n);
                    let mut b = if mods.shift { beat_at(p.y) } else { (beat_at(p.y) / step).round() * step };
                    if !mods.shift && b > end - step * 0.25 {
                        b = ((end - step * 0.25) / step).floor() * step;
                    }
                    *beat = b.min(end - 0.03125).max(first_beat.max(v.beat_of(0.0)));
                }
            }
            Drag::Seek { last } => {
                let b = seek_beat(p.y.clamp(body.top(), body.bottom()), mods.shift);
                if (b - *last).abs() > 1e-6 {
                    *last = b;
                    out.push(Action::Locate(v.bar_of_beat(b)));
                }
            }
            Drag::Box { b, .. } => *b = p,
            Drag::Paint { col, last } => {
                let cell = cell_of(beat_at(p.y));
                if cell != *last {
                    *last = cell;
                    let (c, beat) = (*col, cell as f64 * step);
                    let key = cols[c].key;
                    let vel = st.last_vel.get(&key).copied().unwrap_or(100);
                    if (0.0..song.length_s).contains(&v.s_of(beat)) && !notes.iter().any(|n| col_of(n.key) == Some(c) && (v.beat_of(n.t_s) - beat).abs() < step * 0.4) {
                        out.push(v.edit(st, Vec::new(), vec![NoteIn { bar: v.bar_of_beat(beat), key, vel, nudge_ms: 0.0, stop_s: new_stop }], true));
                        out.push(Action::Hit(key, vel));
                    }
                }
            }
            Drag::Vel => set_vel(p, st, &mut out),
            Drag::None => {}
        }
        // Dragging past the top or bottom scrolls.
        if st.drag != Drag::None && st.drag != Drag::Vel && !matches!(st.drag, Drag::Seek { .. }) {
            if p.y > body.bottom() - 24.0 {
                st.top_beat += 0.25;
            } else if p.y < body.top() + 24.0 {
                st.top_beat -= 0.25;
            }
            ui.ctx().request_repaint();
        }
    }
    if primary_released || !primary_down {
        match st.drag {
            Drag::Move { beats, cols: dc, free, .. } => {
                if let Some(a) = moved(v, st, &cols, beats, dc, free) {
                    out.push(a);
                }
            }
            Drag::Len { t_s, key, beats } => {
                let grabbed = notes.iter().find(|n| n.key == key && (n.t_s - t_s).abs() < 1e-3);
                if grabbed.is_some_and(|n| (held(n) - beats).abs() > 1e-6) {
                    // Every picked note gets the length, or just this one.
                    let which: Vec<NoteAt> = if st.sel.len() > 1 { v.selected(st).iter().map(|n| v.at(n)).collect() } else { grabbed.map(|n| v.at(n)).into_iter().collect() };
                    out.push(Action::Run(Command::SetNoteLength { track: v.name(), notes: which, beats }));
                    st.len_beats = beats;
                }
            }
            Drag::Start { t_s, key, beat } => {
                if let Some(n) = notes.iter().find(|n| n.key == key && (n.t_s - t_s).abs() < 1e-3).copied()
                    && (v.beat_of(n.t_s) - beat).abs() > 1e-6
                {
                    let end = v.beat_of(n.t_s) + held(&n);
                    st.sel = vec![(v.s_of(beat), key)];
                    st.len_beats = end - beat;
                    out.push(v.edit(st, vec![v.at(&n)], vec![NoteIn { bar: v.bar_of_beat(beat), key, vel: n.vel, nudge_ms: 0.0, stop_s: (end - beat) * song.beat_s() }], false));
                }
            }
            Drag::Box { a, b } => {
                let r = Rect::from_two_pos(a, b);
                st.sel = notes.iter().filter(|n| col_of(n.key).is_some_and(|c| {
                    let x = grid.left() + (c as f32 + 0.5) * col_w;
                    let y = y_of(v.beat_of(n.t_s)) + note_h * 0.5;
                    r.contains(Pos2::new(x, y))
                })).map(|n| (n.t_s, n.key)).collect();
            }
            _ => {}
        }
        if st.drag != Drag::None {
            st.stroke = st.stroke.wrapping_add(1);
        }
        st.drag = Drag::None;
    }
    if !secondary_down && ui.input(|i| i.pointer.secondary_released()) {
        st.stroke = st.stroke.wrapping_add(1);
    }

    // ---- Head: the drums ------------------------------------------------------------
    let p = ui.painter_at(rect);
    p.rect_filled(Rect::from_min_max(head.min, body.max), CornerRadius::same(4), t.panel);
    p.text(Pos2::new(rail.right() - 6.0, head.bottom() - 8.0), Align2::RIGHT_BOTTOM, "BAR", fonts::mono(10.0), t.dim);
    p.text(Pos2::new(strip.center().x, head.bottom() - 8.0), Align2::CENTER_BOTTOM, "HOW HARD", fonts::mono(10.0), t.dim);
    for (i, c) in cols.iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(grid.left() + i as f32 * col_w, head.top()), Vec2::new(col_w, HEAD_H));
        let active = st.column.is_some_and(|k| c.keys.contains(&k));
        let used = notes.iter().any(|n| c.keys.contains(&n.key));
        let hovered = head_resp.hovered() && pos.is_some_and(|q| r.contains(q));
        if pitched {
            // A key of the keyboard; the Cs are named (every key when there is room).
            let black = black_key(c.key);
            let k = Rect::from_min_max(Pos2::new(r.left() + 0.5, r.top() + if black { 4.0 } else { 12.0 }), Pos2::new(r.right() - 0.5, r.bottom() - 2.0));
            let face = if black { Color32::from_gray(26) } else { Color32::from_gray(if used { 232 } else { 206 }) };
            p.rect_filled(k, CornerRadius { nw: 0, ne: 0, sw: 3, se: 3 }, face);
            if active || hovered {
                p.rect_filled(k, CornerRadius { nw: 0, ne: 0, sw: 3, se: 3 }, v.color.gamma_multiply(if active { 0.55 } else { 0.3 }));
            }
            if c.key % 12 == 0 || (col_w >= 34.0 && !black) {
                p.text(Pos2::new(k.center().x, k.bottom() - 3.0), Align2::CENTER_BOTTOM, &c.name, fonts::mono(if col_w < 22.0 { 8.0 } else { 9.5 }), Color32::from_gray(40));
            }
            if head_resp.clicked() && hovered {
                st.column = Some(c.key);
                out.push(Action::Hit(c.key, st.last_vel.get(&c.key).copied().unwrap_or(100)));
            }
            continue;
        }
        if active || hovered {
            p.rect_filled(r.shrink(1.0), CornerRadius::same(6), v.color.gamma_multiply(if active { 0.22 } else { 0.10 }));
        }
        let g = p.layout(short(&c.name), fonts::semi(if col_w < 52.0 { 9.5 } else { 11.0 }), if used { t.bright } else { t.dim }, col_w - 6.0);
        p.galley(Pos2::new(r.center().x - g.size().x / 2.0, r.bottom() - 6.0 - g.size().y.min(HEAD_H - 8.0)), g, t.bright);
        if head_resp.clicked() && hovered {
            st.column = Some(c.key);
            out.push(Action::Hit(c.key, st.last_vel.get(&c.key).copied().unwrap_or(100)));
        }
    }

    // ---- Body -----------------------------------------------------------------------
    let p = ui.painter_at(body);
    // Sections behind the rail and, faintly, the grid.
    for (i, sec) in song.sections.iter().enumerate() {
        let (a, b) = (y_of((sec.start_bar - 1.0) * bpb), y_of((sec.end_bar - 1.0) * bpb));
        if b < body.top() || a > body.bottom() {
            continue;
        }
        let c = lanes::section_color(t, &sec.name, i);
        p.rect_filled(Rect::from_min_max(Pos2::new(rail.left() + 4.0, a + 1.0), Pos2::new(rail.left() + SECTIONS_W, b - 1.0)), CornerRadius::same(6), c.gamma_multiply(0.28));
        p.rect_filled(Rect::from_min_max(Pos2::new(grid.left(), a), Pos2::new(grid.right(), b)), CornerRadius::ZERO, c.gamma_multiply(0.035));
        let ty = a.max(body.top()) + 6.0;
        if b - ty > 16.0 {
            let g = p.layout(sec.name.clone(), fonts::semi(11.0), t.bright, SECTIONS_W - 14.0);
            p.galley(Pos2::new(rail.left() + 10.0, ty), g, t.bright);
        }
    }
    // A keyboard's black keys run down the grid a shade darker.
    if pitched {
        for (i, _) in cols.iter().enumerate().filter(|(_, c)| black_key(c.key)) {
            p.rect_filled(Rect::from_min_size(Pos2::new(grid.left() + i as f32 * col_w, body.top()), Vec2::new(col_w, body.height())), CornerRadius::ZERO, Color32::BLACK.gamma_multiply(0.16));
        }
    }
    // The active column.
    if let Some(i) = st.column.and_then(col_of) {
        p.rect_filled(Rect::from_min_size(Pos2::new(grid.left() + i as f32 * col_w, body.top()), Vec2::new(col_w, body.height())), CornerRadius::ZERO, v.color.gamma_multiply(0.05));
    }
    // Rows: steps, beats, bars.
    let fine = (step as f32) * zoom >= 6.0;
    let unit = if fine { step } else { 1.0 };
    let (k0, k1) = ((top / unit).floor() as i64, ((top + visible) / unit).ceil() as i64);
    for k in k0..=k1 {
        let b = k as f64 * unit;
        if b < first_beat - 1e-6 || b > last_beat {
            continue;
        }
        let y = y_of(b);
        let on_beat = (b - b.round()).abs() < 1e-6;
        let on_bar = on_beat && (b.round() as i64).rem_euclid(bpb as i64) == 0;
        let a = if on_bar { 0.34 } else if on_beat { 0.15 } else { 0.06 };
        p.line_segment([Pos2::new(grid.left(), y), Pos2::new(grid.right(), y)], Stroke::new(1.0, t.text.gamma_multiply(a)));
        if on_bar {
            p.text(Pos2::new(rail.right() - 6.0, y + 2.0), Align2::RIGHT_TOP, format!("{}", (b / bpb).round() as i64 + 1), fonts::mono_medium(12.0), t.text);
            p.line_segment([Pos2::new(rail.left() + SECTIONS_W + 4.0, y), Pos2::new(rail.right(), y)], Stroke::new(1.0, t.text.gamma_multiply(0.34)));
        } else if on_beat && zoom >= 40.0 {
            p.text(Pos2::new(rail.right() - 6.0, y + 2.0), Align2::RIGHT_TOP, format!(".{}", (b.round() as i64).rem_euclid(bpb as i64) + 1), fonts::mono(10.0), t.dim);
        }
    }
    for i in 0..=cols.len() {
        let x = grid.left() + i as f32 * col_w;
        // On a keyboard the line at each C is the strong one.
        let a = if !pitched { 0.7 } else if cols.get(i).is_none_or(|c| c.key % 12 == 0) { 0.9 } else { 0.3 };
        p.line_segment([Pos2::new(x, body.top()), Pos2::new(x, body.bottom())], Stroke::new(1.0, t.line.gamma_multiply(a)));
    }
    // The loop.
    if let Some((a, b)) = v.loop_bars {
        let (ya, yb) = (y_of((a - 1.0) * bpb), y_of((b - 1.0) * bpb));
        p.rect_filled(Rect::from_min_max(Pos2::new(rail.right() - 3.0, ya), Pos2::new(rail.right(), yb)), CornerRadius::ZERO, t.accent);
        p.rect_filled(Rect::from_min_max(Pos2::new(grid.left(), ya), Pos2::new(grid.right(), yb)), CornerRadius::ZERO, t.accent.gamma_multiply(0.04));
    }
    // Hits.
    let ghost = match st.drag {
        Drag::Move { beats, cols: dc, .. } if beats != 0.0 || dc != 0 => Some((beats, dc)),
        _ => None,
    };
    let pad = if col_w < 20.0 { 1.0 } else { 2.0 };
    let block_h = |c: usize, beat: f64, h: f32| Rect::from_min_size(Pos2::new(grid.left() + c as f32 * col_w + pad, y_of(beat)), Vec2::new(col_w - 2.0 * pad, h));
    let block = |c: usize, beat: f64| block_h(c, beat, if pitched { ((new_len as f32) * zoom - 1.0).max(5.0) } else { note_h });
    let stretch = match st.drag {
        Drag::Len { t_s, key, beats } => Some((t_s, key, ((beats as f32) * zoom - 1.0).max(5.0))),
        _ => None,
    };
    for n in notes {
        let beat = v.beat_of(n.t_s);
        if beat + (if pitched { held(n) } else { 0.0 }) < top - 2.0 || beat > top + visible + 1.0 {
            continue;
        }
        let Some(c) = col_of(n.key) else { continue };
        let sel = st.is_sel(n);
        // While its edge is dragged a note (and the picked ones with it) shows its new length.
        let h = match stretch {
            Some((t_s, key, h)) if (n.key == key && (n.t_s - t_s).abs() < 1e-3) || (sel && st.sel.len() > 1) => h,
            _ => h_of(n),
        };
        // While its upper edge is dragged a note shows its new start, ending where it did.
        let r = match st.drag {
            Drag::Start { t_s, key, beat: b } if n.key == key && (n.t_s - t_s).abs() < 1e-3 => block_h(c, b, (((beat + held(n) - b) as f32) * zoom - 1.0).max(5.0)),
            _ => block_h(c, beat, h),
        };
        let k = n.vel as f32 / 127.0;
        let fade = if sel && ghost.is_some() { 0.35 } else { 1.0 };
        p.rect_filled(r, CornerRadius::same(3), v.color.gamma_multiply(0.26 * fade));
        p.rect_filled(Rect::from_min_size(r.min, Vec2::new(r.width() * k, r.height())), CornerRadius::same(3), v.color.gamma_multiply((0.5 + 0.5 * k) * fade));
        if n.len_s > 0.0 && !pitched {
            // A hand stops it here: a stem down from the hit to a bar across.
            let y = y_of(beat + (n.nudge_ms as f64 / 1000.0 + n.len_s) / song.beat_s());
            let x = r.center().x;
            p.line_segment([Pos2::new(x, r.bottom()), Pos2::new(x, y)], Stroke::new(1.5, v.color.gamma_multiply(0.7 * fade)));
            p.line_segment([Pos2::new(r.left() + 2.0, y), Pos2::new(r.right() - 2.0, y)], Stroke::new(2.0, v.color.gamma_multiply(fade)));
        }
        if n.nudge_ms != 0.0 {
            // Where it sounds.
            let y = y_of(beat + n.nudge_ms as f64 / 1000.0 / song.beat_s());
            p.line_segment([Pos2::new(r.left(), y), Pos2::new(r.right(), y)], Stroke::new(1.5, t.orange));
        }
        if sel {
            p.rect_stroke(r, CornerRadius::same(3), Stroke::new(1.5, t.bright), StrokeKind::Outside);
        }
        if let (true, Some((db, dc))) = (sel, ghost) {
            let c2 = (c as i32 + dc).clamp(0, cols.len() as i32 - 1) as usize;
            let g = block_h(c2, beat + db, h);
            p.rect_filled(g, CornerRadius::same(3), v.color.gamma_multiply(0.8));
            p.rect_stroke(g, CornerRadius::same(3), Stroke::new(1.5, t.bright), StrokeKind::Outside);
        }
    }
    // The cell under the pointer.
    if let Some(q) = pos.filter(|q| over && grid.contains(*q) && st.drag == Drag::None && !cols.is_empty())
        && note_under(q).is_none()
    {
        let r = block(col_at(q.x), cell_of(beat_at(q.y)) as f64 * step);
        p.rect_stroke(r, CornerRadius::same(3), Stroke::new(1.0, v.color.gamma_multiply(0.6)), StrokeKind::Inside);
    }
    if let Drag::Box { a, b } = st.drag {
        let r = Rect::from_two_pos(a, b);
        p.rect_filled(r, CornerRadius::ZERO, t.accent.gamma_multiply(0.10));
        p.rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.0, t.accent), StrokeKind::Inside);
    }
    // How hard: a bar per shown hit.
    p.line_segment([Pos2::new(strip.left(), body.top()), Pos2::new(strip.left(), body.bottom())], Stroke::new(1.0, t.line));
    for n in &shown {
        let y = y_of(v.beat_of(n.t_s));
        if y < body.top() - note_h || y > body.bottom() {
            continue;
        }
        let w = strip.width() * n.vel as f32 / 127.0;
        p.rect_filled(Rect::from_min_size(Pos2::new(strip.left() + 1.0, y), Vec2::new(w, note_h.min(10.0))), CornerRadius::same(2), v.color.gamma_multiply(0.5 + 0.5 * n.vel as f32 / 127.0));
        if note_h >= 9.0 {
            p.text(Pos2::new(strip.right() - 3.0, y), Align2::RIGHT_TOP, n.vel.to_string(), fonts::mono(9.0), t.dim);
        }
    }
    if shown.is_empty() {
        let g = p.layout(if pitched { "Click a key or pick notes to set how hard they are played" } else { "Click a drum or pick hits to set how hard they are played" }.to_string(), fonts::ui(11.0), t.dim, strip.width() - 12.0);
        p.galley(Pos2::new(strip.left() + 8.0, body.top() + 10.0), g, t.dim);
    }
    // The playhead.
    let y = y_of(play_beat);
    if (body.top()..body.bottom()).contains(&y) {
        p.line_segment([Pos2::new(rail.left(), y), Pos2::new(grid.right(), y)], Stroke::new(1.5, t.bright));
        // Its handle in the bar rail: that is where it is dragged.
        let x = rail.right();
        p.add(egui::Shape::convex_polygon(vec![Pos2::new(x - 11.0, y - 6.0), Pos2::new(x - 11.0, y + 6.0), Pos2::new(x, y)], t.bright, Stroke::NONE));
    }
    if pos.is_some_and(|q| over && rail.contains(q)) || matches!(st.drag, Drag::Seek { .. }) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        if st.hover.is_empty() {
            st.hover = "Click or drag here to put the playhead · Alt+click a step does the same · Shift: off the grid".into();
        }
    }
    if v.playing {
        ui.ctx().request_repaint();
    }
    if notes.is_empty() {
        p.text(grid.center(), Align2::CENTER_CENTER, if pitched { "No notes yet: click a step under a key to write a note, drag its upper or lower edge for where it starts and ends" } else { "No notes yet: click a step to write a hit" }, fonts::ui(14.0), t.dim);
    }
    out
}

/// A `SetFeel` for this track with nothing set, for `set` to fill in.
fn feel_cmd(v: &View, set: impl FnOnce(&mut Command)) -> Command {
    let mut c = Command::SetFeel { track: v.name(), preset: None, amount: None, swing: None, swing_on: None, wander_ms: None, loose_ms: None, dynamics: None, kick_ms: None, snare_ms: None, hats_ms: None, toms_ms: None, cymbals_ms: None, seed: None };
    set(&mut c);
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_follow_the_kit_and_keep_the_notes_the_track_uses() {
        let kit = Kit { name: "K".into(), file: "/k.xml".into(), midimap: None, channels: vec![], map: vec![(35, "Kick".into()), (36, "Kick".into()), (38, "Snare".into()), (49, "Crash".into()), (42, "Hat".into())], spares: vec![] };
        let n = |key| Note { t_s: 0.0, key, vel: 100, len_s: 0.0, nudge_ms: 0.0 };
        let cols = columns(Some(&kit), &[n(36), n(36), n(60)], false);
        assert_eq!(cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Kick", "Snare", "Hat", "Note 60", "Crash"]);
        // The kick is written with the note the track already uses for it.
        assert_eq!((cols[0].key, cols[0].keys.clone()), (36, vec![35, 36]));
        let used = columns(Some(&kit), &[n(36), n(60)], true);
        assert_eq!(used.len(), 2);
        assert_eq!(Step::parse("1/16t"), Some(Step::SixteenthTriplet));
    }
}

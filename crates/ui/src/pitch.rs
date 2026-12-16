//! The pitch editor (BASELINE › Pitch editor): a tuned track's sung notes over the whole song
//! area. Time runs left to right and pitch bottom to top, one row a semitone. Each note is a
//! block where it plays now, with the pitch as it was sung, as it plays and as the followed
//! track sings it drawn through it. Drag a note up or down to put it on another pitch by
//! hand; right-click one set by hand to give it back to the tuning. The ruler on top moves the
//! playhead (drag it, or the arrow keys) and takes the editor's own repeat: drag along it and
//! that stretch goes round while the editor is open; the song's own loop comes back after.

use crate::fonts;
use crate::lanes;
use crate::theme::{self, Theme};
use crate::widgets;
use aquafire_studio_engine::{Command, Pos, TuneView, TuneViewNote};
use aquafire_studio_model::harmony::pitch_text;
use aquafire_studio_model::{Song, Track};
use eframe::egui::{self, Align2, Color32, CornerRadius, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

const BAR_H: f32 = 44.0;
const RAIL_W: f32 = 64.0;
const HEAD_H: f32 = 40.0;
pub const ZOOM_MIN: f32 = 20.0;
pub const ZOOM_MAX: f32 = 600.0;
pub const ROW_MIN: f32 = 10.0;
pub const ROW_MAX: f32 = 140.0;
/// Where the playhead sits while following, as a share of the width.
const PLAYHEAD_AT: f64 = 0.25;
const HOP_S: f64 = 0.01;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Drag {
    None,
    /// Sliding the view.
    Pan,
    /// A note being moved: the note as it was, and how far the pointer has gone (pixels up).
    Note { note: TuneViewNote, up: f32, free: bool },
    /// The playhead taken along: the beat it was last put on.
    Seek { last: f64 },
    /// The repeat being drawn in the ruler: the beat it is held at and the beat under the pointer.
    Range { from: f64, to: f64 },
}

pub struct State {
    /// The track whose notes show.
    pub open: Option<u32>,
    /// Pixels per beat.
    pub zoom: f32,
    /// Pixels per semitone.
    pub row: f32,
    /// The beat (from bar 1) at the left edge; NaN until first shown.
    pub left_beat: f64,
    /// The pitch (MIDI) at the bottom edge; NaN until first shown.
    pub low: f32,
    pub follow: bool,
    drag: Drag,
    /// What the track sings, from the engine, and what it was made from (the track's tuning
    /// and clips): asked for again when that changes.
    pub data: Option<(u64, TuneView)>,
    /// What the pointer is over, for the readout.
    pub hover: String,
    /// The editor's own repeat (bar numbers): goes round while the editor is open, and is
    /// kept for the track while the app runs.
    pub range: Option<(f64, f64)>,
    range_track: Option<u32>,
    /// The repeat as it was last handed to the engine, and the song's own loop from before
    /// the editor took over (put back when the repeat goes or the editor closes).
    pub applied: Option<(f64, f64)>,
    pub kept: Option<Option<(f64, f64)>>,
    /// The song that repeat and loop belong to.
    pub song: Option<std::path::PathBuf>,
    /// Beats across the view, as last drawn.
    pub visible: f64,
}

impl Default for State {
    fn default() -> State {
        State { open: None, zoom: 110.0, row: 26.0, left_beat: f64::NAN, low: f32::NAN, follow: true, drag: Drag::None, data: None, hover: String::new(), range: None, range_track: None, applied: None, kept: None, song: None, visible: 0.0 }
    }
}

impl State {
    pub fn show(&mut self, track: Option<u32>) {
        if self.open != track {
            self.open = track;
            self.left_beat = f64::NAN;
            self.low = f32::NAN;
            self.drag = Drag::None;
            self.data = None;
        }
        if let Some(id) = track
            && self.range_track != Some(id)
        {
            self.range_track = Some(id);
            self.range = None;
        }
    }

    /// The playhead has been put on `beat` (from bar 1): the view comes along if it left it.
    pub fn show_beat(&mut self, beat: f64) {
        if self.visible > 0.0 && self.left_beat.is_finite() && (beat < self.left_beat + self.visible * 0.04 || beat > self.left_beat + self.visible * 0.96) {
            self.left_beat = beat - self.visible * PLAYHEAD_AT;
        }
    }

    /// Puts bar number `bar` a little in from the left edge.
    pub fn go_to(&mut self, bar: f64, beats_per_bar: u32) {
        self.left_beat = (bar - 1.0) * beats_per_bar as f64 - 0.5;
    }
}

pub struct View<'a> {
    pub t: &'a Theme,
    pub song: &'a Song,
    pub track: &'a Track,
    pub color: Color32,
    pub play_s: f64,
    pub playing: bool,
    pub loop_bars: Option<(f64, f64)>,
}

pub enum Action {
    Run(Command),
    /// Move the playhead to this bar number.
    Locate(f64),
    Close,
}

/// The keys that would otherwise be the song view's, taken first: ← and → step the playhead a
/// beat (Shift: a bar, Alt: a sixteenth), and L ends the editor's repeat. Gives the beat (from
/// bar 1) the playhead goes to.
pub fn early_keys(ctx: &egui::Context, st: &mut State, play_beat: f64, beats_per_bar: u32) -> Option<f64> {
    if st.range.is_some() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::L)) {
        st.range = None;
    }
    let (back, on) = ctx.input_mut(|i| (i.consume_key(egui::Modifiers::NONE, Key::ArrowLeft), i.consume_key(egui::Modifiers::NONE, Key::ArrowRight)));
    if back == on {
        return None;
    }
    let step = ctx.input(|i| if i.modifiers.shift { beats_per_bar as f64 } else if i.modifiers.alt { 0.25 } else { 1.0 });
    let at = play_beat / step;
    let to = if on { (at + 1e-3).floor() + 1.0 } else { (at - 1e-3).ceil() - 1.0 } * step;
    st.show_beat(to);
    Some(to)
}

/// The view's keys.
pub fn keys(ctx: &egui::Context, st: &mut State) -> Vec<Action> {
    let mut out = Vec::new();
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        if st.drag == Drag::None || st.drag == Drag::Pan {
            out.push(Action::Close);
        }
        st.drag = Drag::None;
    }
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::F)) {
        st.follow = !st.follow;
    }
    out
}

/// Where a dragged note lands: on a semitone, or with `free` anywhere (to the cent).
fn landing(note: &TuneViewNote, up: f32, row: f32, free: bool) -> f32 {
    let to = note.plays + up / row;
    if free { (to * 100.0).round() / 100.0 } else { to.round() }
}

fn black_key(pitch: i32) -> bool {
    matches!(pitch.rem_euclid(12), 1 | 3 | 6 | 8 | 10)
}

pub fn draw(ui: &mut Ui, rect: Rect, v: &View, st: &mut State) -> Vec<Action> {
    let t = v.t;
    let mut out = Vec::new();
    let song = v.song;
    let bpb = song.beats_per_bar as f64;
    let bars = song.bar_count();
    let name = v.track.name.clone();
    let followed = v.track.tune.as_ref().and_then(|n| song.track(n.to)).map(|o| o.name.clone());

    let bar = Rect::from_min_max(rect.min, Pos2::new(rect.right() - 12.0, rect.top() + BAR_H));
    // ---- The bar: what this is, follow, zoom, the readout, close -------------------------
    ui.scope_builder(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.add_space(8.0);
        ui.label(egui::RichText::new(format!("{name} · pitch")).font(fonts::heading(18.0)).color(t.bright));
        ui.add_space(6.0);
        if widgets::pill_sized(ui, t, "Follow", st.follow, 28.0).on_hover_text("F · keep the playhead in view while the song plays").clicked() {
            st.follow = !st.follow;
        }
        if widgets::pill_sized(ui, t, "−", false, 28.0).on_hover_text("Zoom out in time (Ctrl+wheel)").clicked() {
            st.zoom = (st.zoom / 1.25).max(ZOOM_MIN);
        }
        if widgets::pill_sized(ui, t, "+", false, 28.0).on_hover_text("Zoom in in time (Ctrl+wheel)").clicked() {
            st.zoom = (st.zoom * 1.25).min(ZOOM_MAX);
        }
        let by_hand = v.track.tune.as_ref().map_or(0, |n| n.notes.len());
        if by_hand > 0 && widgets::pill_sized(ui, t, "All as tuned", false, 28.0).on_hover_text("Give every note set by hand back to the tuning").clicked() {
            out.push(Action::Run(Command::SetTuneNote { track: name.clone(), from: None, to: None, pitch: None }));
        }
        if let Some((a, b)) = st.range {
            let said = format!("Repeat {} → {}  ✕", aquafire_studio_model::fmt_position(a, song.beats_per_bar), aquafire_studio_model::fmt_position(b, song.beats_per_bar));
            if widgets::pill_sized(ui, t, &said, true, 28.0).on_hover_text("L · end the editor's repeat; the song's own loop comes back").clicked() {
                st.range = None;
            }
        }
        ui.add_space(6.0);
        let text = if st.hover.is_empty() { "Drag a note up or down · Shift: between notes · Ctrl+click: cut it in two · right-click: as tuned · ruler: drag a repeat, drag the playhead · ← →: step".to_string() } else { st.hover.clone() };
        ui.label(egui::RichText::new(text).font(fonts::mono(12.0)).color(t.dim));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::pill_sized(ui, t, "Close (Esc)", false, 28.0).clicked() {
                out.push(Action::Close);
            }
        });
    });

    let p = ui.painter_at(rect);
    let area = Rect::from_min_max(Pos2::new(rect.left(), bar.bottom() + 4.0), Pos2::new(rect.right() - 12.0, rect.bottom() - 8.0));
    let Some((_, data)) = &st.data else {
        let (a, b) = if v.track.tune.is_some() { ("Working out what is sung…", "The notes show as soon as the tuning has listened to the track.") } else { ("This track is not tuned", "Turn Tune on in the track's card: its notes show here to be moved by hand.") };
        p.text(Pos2::new(rect.center().x, rect.top() + rect.height() * 0.4), Align2::CENTER_CENTER, a, fonts::heading(22.0), t.bright);
        p.text(Pos2::new(rect.center().x, rect.top() + rect.height() * 0.4 + 30.0), Align2::CENTER_CENTER, b, fonts::ui(14.0), t.dim);
        out.extend(keys(ui.ctx(), st));
        return out;
    };
    let data = data.clone();

    let grid = Rect::from_min_max(Pos2::new(area.left() + RAIL_W, area.top() + HEAD_H), area.max);
    let head = Rect::from_min_max(Pos2::new(grid.left(), area.top()), Pos2::new(grid.right(), grid.top()));
    let visible = (grid.width() / st.zoom) as f64;
    st.visible = visible;
    if st.low.is_nan() {
        // The rows as tall as lets everything sung fit, but for the odd stray note.
        let mut all: Vec<f32> = data.notes.iter().filter(|n| n.to_s - n.from_s > 0.08).map(|n| n.plays).collect();
        all.sort_by(f32::total_cmp);
        let (lo, hi) = match all.len() {
            0 => (54.0, 66.0),
            n => (all[n / 20], all[n - 1 - n / 20]),
        };
        st.row = (grid.height() / (hi - lo + 9.0)).clamp(ROW_MIN, ROW_MAX);
        st.low = (lo + hi) / 2.0 - grid.height() / st.row / 2.0;
    }
    let rows = grid.height() / st.row;
    let beat_of = |s: f64| (s - song.bar1_offset_s) / song.beat_s();
    let play_beat = beat_of(v.play_s);
    let total = bars as f64 * bpb;
    if st.left_beat.is_nan() {
        // Where the playhead is if something is sung near it, else the first note.
        let near = data.notes.iter().any(|n| n.to_s > v.play_s - 2.0 && n.from_s < v.play_s + visible * song.beat_s());
        st.left_beat = match data.notes.first() {
            Some(first) if !near => beat_of(first.from_s) - 1.0,
            _ => play_beat - visible * PLAYHEAD_AT,
        };
    }

    let resp = ui.interact(grid, ui.scope_id().with("pitch-grid"), Sense::click_and_drag());
    let head_resp = ui.interact(head, ui.scope_id().with("pitch-head"), Sense::click_and_drag());
    if resp.hovered() || head_resp.hovered() {
        let (scroll, zoom, ctrl, alt) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.modifiers.command, i.modifiers.alt));
        if alt && scroll.y != 0.0 {
            // Alt+wheel: the rows taller or shorter, about the pitch under the pointer.
            let at = ui.input(|i| i.pointer.hover_pos()).map_or(grid.height() / 2.0, |h| grid.bottom() - h.y);
            let r = (st.row * (scroll.y / 240.0).exp()).clamp(ROW_MIN, ROW_MAX);
            st.low += at / st.row - at / r;
            st.row = r;
        } else if zoom != 1.0 {
            let at = ui.input(|i| i.pointer.hover_pos()).map_or(0.0, |h| ((h.x - grid.left()) / st.zoom) as f64);
            let z = (st.zoom * zoom).clamp(ZOOM_MIN, ZOOM_MAX);
            st.left_beat += at - at * (st.zoom / z) as f64;
            st.zoom = z;
        } else if scroll != Vec2::ZERO && !ctrl {
            // The wheel moves through time; Shift+wheel (sideways) moves up and down.
            st.left_beat -= (scroll.y / st.zoom) as f64;
            st.low += scroll.x / st.row;
        }
    }
    let (zoom, row) = (st.zoom, st.row);
    let x_of = |left: f64, s: f64| grid.left() + ((beat_of(s) - left) * zoom as f64) as f32;
    let y_of = |low: f32, pitch: f32| grid.bottom() - (pitch - low) * row;
    let note_at = |left: f64, low: f32, pos: Pos2| -> Option<TuneViewNote> {
        data.notes.iter().copied().find(|n| pos.x >= x_of(left, n.from_s) - 1.0 && pos.x <= x_of(left, n.to_s) + 1.0 && (pos.y - y_of(low, n.plays)).abs() <= row * 0.6)
    };
    let s_of = |left: f64, x: f32| song.bar1_offset_s + (left + ((x - grid.left()) / zoom) as f64) * song.beat_s();
    let (left0, low0) = (st.left_beat, st.low);
    let note_at0 = |pos: Pos2| note_at(left0, low0, pos);
    let s_at0 = |x: f32| s_of(left0, x);

    // ---- The pointer ----------------------------------------------------------------------
    let (shift, alt) = ui.input(|i| (i.modifiers.shift, i.modifiers.alt));
    // A place in time under the pointer: on the beat, or with Shift anywhere.
    let beat_at0 = |x: f32, free: bool| {
        let b = (left0 + ((x - grid.left()) / zoom) as f64).clamp(beat_of(0.0), total);
        let fine = if zoom >= 240.0 { 4.0 } else if zoom >= 90.0 { 2.0 } else { 1.0 };
        if free { b } else { ((b * fine).round() / fine).clamp(beat_of(0.0), total) }
    };
    let bar_of = |beat: f64| 1.0 + beat / bpb;
    let edge_x = |bar: f64| grid.left() + (((bar - 1.0) * bpb - left0) * zoom as f64) as f32;
    let play_x0 = grid.left() + ((play_beat - left0) * zoom as f64) as f32;
    if resp.drag_started_by(egui::PointerButton::Primary) {
        st.drag = match resp.interact_pointer_pos() {
            // Alt: the playhead taken along, as in the ruler.
            Some(pos) if alt => {
                let b = beat_at0(pos.x, shift);
                out.push(Action::Locate(bar_of(b)));
                Drag::Seek { last: b }
            }
            pos => match pos.and_then(note_at0) {
                Some(note) => Drag::Note { note, up: 0.0, free: shift },
                None => Drag::Pan,
            },
        };
    }
    if head_resp.drag_started_by(egui::PointerButton::Primary)
        && let Some(pos) = ui.input(|i| i.pointer.press_origin())
    {
        let near = |x: f32| (pos.x - x).abs() <= 7.0;
        st.drag = match st.range {
            // The playhead, an end of the repeat, or a new repeat from here.
            _ if near(play_x0) => Drag::Seek { last: play_beat },
            Some((a, b)) if near(edge_x(a)) => Drag::Range { from: (b - 1.0) * bpb, to: (a - 1.0) * bpb },
            Some((a, b)) if near(edge_x(b)) => Drag::Range { from: (a - 1.0) * bpb, to: (b - 1.0) * bpb },
            _ => {
                let b = beat_at0(pos.x, shift);
                Drag::Range { from: b, to: b }
            }
        };
    }
    if resp.dragged_by(egui::PointerButton::Primary) || head_resp.dragged_by(egui::PointerButton::Primary) {
        let d = if resp.dragged() { resp.drag_delta() } else { head_resp.drag_delta() };
        let at = ui.input(|i| i.pointer.interact_pos()).map(|q| q.x.clamp(grid.left(), grid.right()));
        match &mut st.drag {
            Drag::Note { up, free, .. } => {
                *up -= d.y;
                *free = shift;
            }
            Drag::Pan => {
                st.left_beat -= (d.x / zoom) as f64;
                st.low += d.y / row;
            }
            Drag::Seek { last } => {
                if let Some(b) = at.map(|x| beat_at0(x, shift)).filter(|b| (b - *last).abs() > 1e-6) {
                    *last = b;
                    out.push(Action::Locate(bar_of(b)));
                }
            }
            Drag::Range { to, .. } => {
                if let Some(x) = at {
                    *to = beat_at0(x, shift);
                }
            }
            Drag::None => {}
        }
    }
    if head_resp.drag_stopped() {
        if let Drag::Range { from, to } = st.drag
            && (to - from).abs() >= 0.2
        {
            st.range = Some((bar_of(from.min(to)), bar_of(from.max(to))));
        }
        st.drag = Drag::None;
    }
    if resp.drag_stopped() {
        if let Drag::Note { note, up, free } = st.drag {
            let to = landing(&note, up, row, free);
            if (to - note.plays).abs() > 0.004 {
                out.push(Action::Run(Command::SetTuneNote { track: name.clone(), from: Some(Pos::Bar(song.s_to_bar(note.from_s))), to: Some(Pos::Bar(song.s_to_bar(note.to_s))), pitch: Some(format!("{to:.2}")) }));
            }
        }
        st.drag = Drag::None;
    }
    if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.clicked()) {
        match note_at0(pos) {
            // Ctrl+click: the note cut in two here, each half where it plays now.
            Some(n) if ui.input(|i| i.modifiers.command) => {
                let at = s_at0(pos.x);
                if at - n.from_s > 0.05 && n.to_s - at > 0.05 {
                    let pitch = Some(format!("{:.2}", n.plays));
                    out.push(Action::Run(Command::SetTuneNote { track: name.clone(), from: Some(Pos::Bar(song.s_to_bar(n.from_s))), to: Some(Pos::Bar(song.s_to_bar(at))), pitch: pitch.clone() }));
                    out.push(Action::Run(Command::SetTuneNote { track: name.clone(), from: Some(Pos::Bar(song.s_to_bar(at))), to: Some(Pos::Bar(song.s_to_bar(n.to_s))), pitch }));
                }
            }
            _ => out.push(Action::Locate(song.s_to_bar(s_at0(pos.x).clamp(0.0, song.length_s)).max(1.0))),
        }
    }
    if let Some(pos) = head_resp.interact_pointer_pos().filter(|_| head_resp.clicked()) {
        out.push(Action::Locate(song.s_to_bar(s_at0(pos.x).clamp(0.0, song.length_s)).max(1.0)));
    }
    if let Some(n) = resp.interact_pointer_pos().filter(|_| resp.secondary_clicked()).and_then(note_at0)
        && n.by_hand
    {
        out.push(Action::Run(Command::SetTuneNote { track: name.clone(), from: Some(Pos::Bar(song.s_to_bar(n.from_s))), to: Some(Pos::Bar(song.s_to_bar(n.to_s))), pitch: None }));
    }
    let held = st.drag != Drag::None || resp.is_pointer_button_down_on() || head_resp.is_pointer_button_down_on();
    if st.follow && v.playing && !held {
        st.left_beat = play_beat - visible * PLAYHEAD_AT;
    }
    st.left_beat = st.left_beat.clamp(-2.0, (total - visible * 0.5).max(-2.0));
    st.low = st.low.clamp(24.0 - rows / 2.0, 108.0 - rows / 2.0);
    let (left, low) = (st.left_beat, st.low);
    let x = |s: f64| x_of(left, s);
    let y = |pitch: f32| y_of(low, pitch);
    let xb = |beat: f64| grid.left() + ((beat - left) * zoom as f64) as f32;
    let s_at = |x: f32| s_of(left, x);

    // ---- The rows: a semitone each, the black keys darker, the names on the left ----------
    p.rect_filled(area, CornerRadius::same(4), t.panel);
    let gp = p.with_clip_rect(grid);
    let rail = p.with_clip_rect(Rect::from_min_max(Pos2::new(area.left(), grid.top()), Pos2::new(grid.left(), grid.bottom())));
    for k in low.floor() as i32 - 1..=(low + rows).ceil() as i32 + 1 {
        let (top, bottom) = (y(k as f32 + 0.5), y(k as f32 - 0.5));
        if black_key(k) {
            gp.rect_filled(Rect::from_min_max(Pos2::new(grid.left(), top), Pos2::new(grid.right(), bottom)), CornerRadius::ZERO, theme::mix(t.panel, t.ink, 0.28));
        }
        let c = k.rem_euclid(12) == 0;
        gp.line_segment([Pos2::new(grid.left(), bottom), Pos2::new(grid.right(), bottom)], Stroke::new(1.0, theme::mix(t.panel, t.text, if c { 0.3 } else { 0.07 })));
        if row >= 15.0 || c {
            rail.text(Pos2::new(grid.left() - 10.0, y(k as f32)), Align2::RIGHT_CENTER, aquafire_studio_model::tab::pitch_name(k.clamp(0, 127) as u8), fonts::mono_medium(if c { 12.5 } else { 11.5 }), if c { t.bright } else { t.dim });
        }
    }

    // ---- Sections, the loop, bar numbers, bar and beat lines ------------------------------
    let hp = p.with_clip_rect(Rect::from_min_max(head.min, grid.max));
    for (i, s) in song.sections.iter().enumerate() {
        let (a, b) = (xb((s.start_bar - 1.0) * bpb), xb((s.end_bar - 1.0) * bpb));
        if b < grid.left() || a > grid.right() {
            continue;
        }
        let c = lanes::section_color(t, &s.name, i);
        hp.rect_filled(Rect::from_min_max(Pos2::new(a + 1.0, head.top() + 4.0), Pos2::new(b - 1.0, head.top() + 20.0)), CornerRadius::same(4), theme::mix(t.panel, c, 0.35));
        hp.text(Pos2::new(a.max(grid.left()) + 8.0, head.top() + 12.0), Align2::LEFT_CENTER, s.name.to_uppercase(), fonts::semi(11.0), t.bright);
    }
    // The repeat: the editor's own (or the one being drawn), else the song's loop as a thin band.
    let drawn = match st.drag {
        Drag::Range { from, to } if (to - from).abs() >= 0.2 => Some((bar_of(from.min(to)), bar_of(from.max(to)))),
        _ => st.range,
    };
    if let Some((a, b)) = drawn {
        let (xa, xz) = (xb((a - 1.0) * bpb), xb((b - 1.0) * bpb));
        gp.rect_filled(Rect::from_min_max(Pos2::new(xa, grid.top()), Pos2::new(xz, grid.bottom())), CornerRadius::ZERO, t.accent.gamma_multiply(0.07));
        hp.rect_filled(Rect::from_min_max(Pos2::new(xa, head.top() + 21.0), Pos2::new(xz, head.bottom())), CornerRadius::ZERO, t.accent.gamma_multiply(0.3));
        for x in [xa, xz] {
            hp.line_segment([Pos2::new(x, head.top() + 21.0), Pos2::new(x, grid.bottom())], Stroke::new(1.5, t.accent.gamma_multiply(0.8)));
        }
    } else if let Some((a, b)) = v.loop_bars {
        hp.rect_filled(Rect::from_min_max(Pos2::new(xb((a - 1.0) * bpb), head.top() + 22.0), Pos2::new(xb((b - 1.0) * bpb), head.top() + 25.0)), CornerRadius::ZERO, t.accent);
    }
    let (first_bar, last_bar) = (((left / bpb).floor() as i64).max(0) as u32, (((left + visible) / bpb).ceil() as i64).clamp(0, bars as i64) as u32);
    for b in first_bar..=last_bar {
        let bx = xb(b as f64 * bpb);
        if b < bars {
            hp.text(Pos2::new(bx + 4.0, head.top() + 32.0), Align2::LEFT_CENTER, (b + 1).to_string(), fonts::mono_medium(12.0), t.dim);
        }
        gp.line_segment([Pos2::new(bx, grid.top()), Pos2::new(bx, grid.bottom())], Stroke::new(1.5, theme::mix(t.panel, t.text, 0.32)));
        if zoom >= 36.0 && b < bars {
            for beat in 1..song.beats_per_bar {
                let x = xb(b as f64 * bpb + beat as f64);
                gp.line_segment([Pos2::new(x, grid.top()), Pos2::new(x, grid.bottom())], Stroke::new(1.0, theme::mix(t.panel, t.text, 0.1)));
            }
        }
    }

    // ---- The notes: a block where each plays, an outline where it was sung ----------------
    let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|pos| grid.contains(*pos) && resp.hovered());
    let over = match st.drag {
        Drag::Note { note, .. } => Some(note),
        _ => pointer.and_then(|pos| note_at(left, low, pos)),
    };
    let half = row * 0.42;
    for n in &data.notes {
        let (a, b) = (x(n.from_s), x(n.to_s));
        if b < grid.left() || a > grid.right() {
            continue;
        }
        let mine = over.is_some_and(|o| o.from_s == n.from_s);
        if (n.plays - n.sung).abs() > 0.12 {
            gp.rect_stroke(Rect::from_min_max(Pos2::new(a + 1.0, y(n.sung) - half), Pos2::new(b - 1.0, y(n.sung) + half)), CornerRadius::same(3), Stroke::new(1.0, theme::mix(t.panel, v.color, 0.45)), StrokeKind::Inside);
        }
        let block = Rect::from_min_max(Pos2::new(a + 1.0, y(n.plays) - half), Pos2::new((b - 1.0).max(a + 3.0), y(n.plays) + half));
        gp.rect_filled(block, CornerRadius::same(3), theme::mix(t.panel, v.color, if mine { 0.75 } else { 0.5 }));
        if n.by_hand {
            gp.rect_stroke(block, CornerRadius::same(3), Stroke::new(2.0, t.accent), StrokeKind::Inside);
        }
    }
    // ---- The pitch itself: the followed track, as it was sung, and as it plays -------------
    let curve = |from_s: f64, of: &[f32], stroke: Stroke| {
        let a = (((s_at(grid.left()) - from_s) / HOP_S).floor().max(0.0) as usize).min(of.len());
        let b = (((s_at(grid.right()) - from_s) / HOP_S).ceil().max(0.0) as usize + 1).min(of.len());
        let mut run: Vec<Pos2> = Vec::new();
        for i in a..b {
            if of[i].is_nan() {
                if run.len() > 1 {
                    gp.add(egui::Shape::line(std::mem::take(&mut run), stroke));
                }
                run.clear();
            } else {
                run.push(Pos2::new(x(from_s + i as f64 * HOP_S), y(of[i])));
            }
        }
        if run.len() > 1 {
            gp.add(egui::Shape::line(run, stroke));
        }
    };
    for line in &data.lines {
        curve(line.from_s, &line.guide, Stroke::new(3.0, theme::mix(t.panel, t.cyan, 0.4)));
        curve(line.from_s, &line.sung, Stroke::new(1.0, theme::mix(t.panel, t.text, 0.55)));
        curve(line.from_s, &line.plays, Stroke::new(1.6, t.bright));
    }
    // The note being moved: where it lands.
    if let Drag::Note { note, up, free } = st.drag {
        let to = landing(&note, up, row, free);
        let ghost = Rect::from_min_max(Pos2::new(x(note.from_s) + 1.0, y(to) - half), Pos2::new(x(note.to_s) - 1.0, y(to) + half));
        gp.rect_filled(ghost, CornerRadius::same(3), theme::mix(t.panel, t.accent, 0.55));
        gp.text(Pos2::new(ghost.left() + 5.0, ghost.center().y), Align2::LEFT_CENTER, pitch_text(to), fonts::mono_medium(12.0), t.ink);
    }
    // Names in the notes wide enough for one.
    for n in &data.notes {
        let (a, b) = (x(n.from_s), x(n.to_s));
        if b - a >= 46.0 && b > grid.left() && a < grid.right() && row >= 16.0 {
            gp.text(Pos2::new(a.max(grid.left()) + 5.0, y(n.plays) - half - 7.0), Align2::LEFT_CENTER, pitch_text(n.plays), fonts::mono(10.5), t.dim);
        }
    }

    // The readout, and the playhead.
    st.hover = match (st.drag, over) {
        (Drag::Note { note, up, free }, _) => format!("{} → {}", pitch_text(note.plays), pitch_text(landing(&note, up, row, free))),
        (_, Some(n)) => format!(
            "bar {:.2} · sung {} · plays {}{}{}",
            song.s_to_bar(n.from_s),
            pitch_text((n.sung * 100.0).round() / 100.0),
            pitch_text((n.plays * 100.0).round() / 100.0),
            n.guide.zip(followed.as_ref()).map(|(g, o)| format!(" · {o} sings {}", pitch_text(g.round()))).unwrap_or_default(),
            if n.by_hand { " · set by hand (right-click: as tuned)" } else { "" }
        ),
        _ => String::new(),
    };
    if over.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    if matches!(st.drag, Drag::Seek { .. } | Drag::Range { .. }) || head_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    let px = xb(play_beat);
    if px >= grid.left() && px <= grid.right() {
        hp.line_segment([Pos2::new(px, head.top() + 24.0), Pos2::new(px, grid.bottom())], Stroke::new(2.0, t.accent));
        hp.add(egui::Shape::convex_polygon(vec![Pos2::new(px - 6.0, head.top() + 22.0), Pos2::new(px + 6.0, head.top() + 22.0), Pos2::new(px, head.top() + 31.0)], t.accent, Stroke::NONE));
    }
    // What the lines are.
    let legend = format!("bright line: as it plays · thin: as sung · wide: {}", followed.as_deref().unwrap_or("the followed track"));
    p.text(Pos2::new(grid.right() - 8.0, grid.bottom() - 10.0), Align2::RIGHT_CENTER, legend, fonts::mono(10.5), t.dim);
    p.rect_stroke(area, CornerRadius::same(4), Stroke::new(1.0, t.line), StrokeKind::Inside);

    out.extend(keys(ui.ctx(), st));
    out
}

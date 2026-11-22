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
use starfire_model::{Clip, Role, Section, Snap, Song, Source, Track, clip_edit, fmt_position, same_line};
use std::collections::HashMap;
use std::sync::Arc;

pub const MAP_W: f32 = 260.0;
/// The section cards end here (from the map's left); the bar ruler fills the rest of the map.
const CARDS_R: f32 = 210.0;
pub const HEADER_H: f32 = 132.0;
const BODY_GAP: f32 = 14.0;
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
    /// The snap setting was changed in the header.
    SetSnap(Snap),
    /// Any other edit, from a right-click menu.
    Run(starfire_engine::Command),
    Mute(String, bool),
    Solo(String, bool),
    /// A track's level was changed in its header (dB).
    Gain(String, f32),
    /// A track's left/right position was changed in its header (−1…+1).
    Pan(String, f32),
    /// Click (a point: `a_s == b_s`) or drag (a range) in a lane; `None` clears it.
    Select(Option<Selection>),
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
pub const GROUP_H: f32 = 30.0;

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
fn header_slider(ui: &mut egui::Ui, p: &egui::Painter, t: &Theme, r: Rect, clip: Rect, (key, muted): (u32, bool), color: Color32, k: &Knob, tag: Option<(&str, Color32)>) -> Option<f32> {
    let id = ui.make_persistent_id((k.salt, key));
    let edit_id = id.with("typing");
    let changed = |v: f32| ((v - k.value).abs() >= k.quantum * 0.5).then_some(v);
    // Typing: Enter (or clicking away) sets it, Esc leaves it as it was.
    if let Some(mut text) = ui.data(|d| d.get_temp::<String>(edit_id)) {
        let field_id = id.with("field");
        let field = egui::TextEdit::singleline(&mut text).id(field_id).font(fonts::mono_medium(11.0)).align(Align2::CENTER_CENTER).desired_width(r.width()).margin(egui::Margin::symmetric(2, 1));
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
    let bar = Rect::from_center_size(Pos2::new(r.center().x, r.bottom() - 2.0), Vec2::new(r.width(), 3.0));
    p.rect_filled(bar, CornerRadius::same(2), if hot { t.line } else { t.raised });
    let at = |x: f32| bar.left() + bar.width() * x;
    let (x, x0) = (at((k.pos)(v)), at(k.from));
    let fill = if muted { t.dim } else { color.gamma_multiply(if hot { 1.0 } else { 0.7 }) };
    p.rect_filled(Rect::from_min_max(Pos2::new(x.min(x0), bar.top()), Pos2::new(x.max(x0).max(x.min(x0) + 1.0), bar.bottom())), CornerRadius::same(2), fill);
    let mark = at((k.pos)(0.0));
    p.line_segment([Pos2::new(mark, bar.top() - 2.0), Pos2::new(mark, bar.bottom() + 1.0)], Stroke::new(1.0, t.dim));
    if hot {
        p.circle_filled(Pos2::new(x, bar.center().y), 4.0, t.bright);
    }
    let (text, col) = match tag {
        Some((s, c)) if !hot => (s.to_string(), c),
        _ => ((k.label)(v), if hot { t.bright } else { t.dim }),
    };
    p.text(Pos2::new(r.center().x, r.top() + 5.0), Align2::CENTER_CENTER, text, fonts::mono_medium(10.0), col);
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
    label: |v| format!("◂ {} ▸", starfire_model::pan_label(v)),
    typed: starfire_model::pan_label,
    parse: starfire_model::parse_pan,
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
    match (track.role, track.source) {
        (_, Source::Recorded) => t.accent,
        (Role::Drums | Role::Percussion, _) => t.orange,
        (Role::Bass, _) => t.blue,
        (Role::Guitar, _) => t.mag,
        (Role::Keys | Role::Strings, _) => t.cyan,
        (Role::Synth, _) => t.ok,
        (Role::LeadVocal, _) => t.bright,
        (Role::BackingVocal | Role::Other, _) => t.dim,
    }
}

pub fn section_color(t: &Theme, name: &str, index: usize) -> Color32 {
    let n = name.to_lowercase();
    if n.contains("intro") {
        t.dim
    } else if n.contains("pre") {
        t.cyan
    } else if n.contains("chorus") {
        t.accent
    } else if n.contains("verse") || n.contains("vocal") {
        t.blue
    } else if n.contains("solo") {
        t.orange
    } else if n.contains("bridge") {
        t.mag
    } else if n.contains("outro") || n.contains("end") {
        t.ok
    } else if n.contains("break") || n.contains("instrumental") {
        t.cyan
    } else {
        [t.blue, t.accent, t.cyan, t.mag, t.orange, t.ok][index % 6]
    }
}

/// Max-abs peaks of all channels, `PEAKS_PER_SEC` per second.
pub fn peaks(audio: &starfire_project::Audio) -> Vec<f32> {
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
    painter.line_segment(
        [
            Pos2::new(rect.left(), header.bottom()),
            Pos2::new(rect.right(), header.bottom()),
        ],
        Stroke::new(1.0, t.line),
    );

    // ── Header: title cell + one column per track ──────────────────────────────────────────
    let title = Rect::from_min_size(header.min, Vec2::new(MAP_W, head_h));
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(title.shrink2(Vec2::new(18.0, 14.0))),
        |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(
                egui::RichText::new(format!("{} bars · {} BPM · {}/4", s.bar_count(), fmt_bpm(s.bpm), s.beats_per_bar))
                    .font(fonts::ui(12.0))
                    .color(t.dim),
            )
            .on_hover_text(
                "Click a section to loop it · drag a section border to move it\n\
                 Drag the playhead to scrub\n\
                 Right-click the playhead to split a section, a section to rename or delete it",
            );
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Snap").font(fonts::ui(12.0)).color(t.dim));
                let r = ui
                    .menu_button(
                        egui::RichText::new(format!("{} ▾", v.snap.label())).font(fonts::semi(12.0)).color(t.bright),
                        |ui| {
                            ui.set_min_width(190.0);
                            for sn in Snap::ALL {
                                let what = match sn {
                                    Snap::Bar => "Bar · borders on bar lines",
                                    Snap::Beat => "Beat · on any beat",
                                    Snap::Eighth => "1/8 · on eighth notes",
                                    Snap::Sixteenth => "1/16 · on sixteenths",
                                    Snap::Off => "Off · exactly where you let go",
                                };
                                if ui.selectable_label(v.snap == sn, what).clicked() {
                                    actions.push(Action::SetSnap(sn));
                                    ui.close();
                                }
                            }
                        },
                    )
                    .response;
                r.on_hover_text("Where dragged section borders and splits land. Hold Shift while dragging for no snap.");
            });
        },
    );
    let col_x = |c: usize| lanes_area.left() + c as f32 * col_w - off;
    // A track header being dragged onto another track or a group, and one let go this frame.
    let mut dragging: Option<usize> = None;
    let mut dropped: Option<usize> = None;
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
        if picked || Some(tr.id) == v.analysed || Some(tr.id) == armed {
            painter.rect_filled(col, CornerRadius::ZERO, t.raised);
        }
        // The colour bar and the name select the track (its details open in the inspector).
        let name_hit = Rect::from_min_max(col.min, Pos2::new(col.right(), col.top() + 58.0)).intersect(lanes_area);
        let nresp = ui.interact(name_hit, ui.make_persistent_id(("track_pick", tr.id)), Sense::click_and_drag()).on_hover_text("Click to show this track's details and actions on the right.\nDrag it onto another track to group them, onto a group to put it in, or onto the bar numbers to take it out of its group.");
        if nresp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            dragging = Some(i);
        } else if nresp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if nresp.drag_stopped() {
            dropped = Some(i);
        }
        if nresp.clicked() {
            actions.push(Action::SelectTrack(tr.id));
        }
        if picked {
            painter.rect_stroke(col.shrink(1.0), CornerRadius::same(6), Stroke::new(1.5, t.accent), egui::StrokeKind::Inside);
        }
        painter.rect_filled(
            Rect::from_center_size(
                Pos2::new(col.center().x, col.top() + 14.0),
                Vec2::new(34.0, 5.0),
            ),
            CornerRadius::same(3),
            color,
        );
        let name_rect = Rect::from_min_size(
            Pos2::new(col.left() + 5.0, col.top() + 24.0),
            Vec2::new(col_w - 10.0, 32.0),
        );
        let galley =
            ui.painter()
                .layout(tr.name.clone(), fonts::semi(12.0), t.bright, col_w - 10.0);
        painter.galley(
            Pos2::new(
                name_rect.center().x - galley.size().x / 2.0,
                name_rect.top(),
            ),
            galley,
            t.bright,
        );
        let btns = Rect::from_center_size(
            Pos2::new(col.center().x, col.top() + 70.0),
            Vec2::new(if v.rec.is_some() { 74.0 } else { 48.0 }, 20.0),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(btns), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(lanes_area));
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.horizontal(|ui| {
                if widgets::square(ui, t, "M", tr.mute, t.blue).clicked() {
                    actions.push(Action::Mute(tr.name.clone(), !tr.mute));
                }
                if widgets::square(ui, t, "S", tr.solo, t.accent).clicked() {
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
            Some(("analysed", t.ok))
        } else {
            None
        };
        let w = (col_w - 16.0).max(40.0);
        if let Some(db) = header_slider(ui, painter, t, Rect::from_center_size(Pos2::new(col.center().x, col.top() + 96.0), Vec2::new(w, 18.0)), lanes_area, (tr.id, tr.mute), color, &LEVEL(tr.gain_db), tag) {
            actions.push(Action::Gain(tr.name.clone(), db));
        }
        if let Some(pan) = header_slider(ui, painter, t, Rect::from_center_size(Pos2::new(col.center().x, col.top() + 119.0), Vec2::new(w, 18.0)), lanes_area, (tr.id, tr.mute), color, &PAN(tr.pan), None) {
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
        painter.rect_filled(span, CornerRadius::same(10), color.gamma_multiply(0.06));
        painter.rect_stroke(span, CornerRadius::same(10), Stroke::new(if picked { 1.5 } else { 1.0 }, if picked { t.accent } else { color.gamma_multiply(0.55) }), egui::StrokeKind::Inside);
        let band = Rect::from_min_max(span.min, Pos2::new(span.right(), header.top() + band_h));
        let clip = band.intersect(lanes_area);
        // Fold chevron.
        let chev = Rect::from_min_size(Pos2::new(band.left() + 4.0, band.top() + 3.0), Vec2::new(18.0, band.height() - 6.0));
        let cr = ui.interact(chev.intersect(clip), ui.make_persistent_id(("group_fold", g.id)), Sense::click()).on_hover_text(if g.folded { "Unfold: show each track" } else { "Fold: show the group as one column" });
        if cr.hovered() {
            painter.rect_filled(chev, CornerRadius::same(4), t.raised);
        }
        painter.text(chev.center(), Align2::CENTER_CENTER, if g.folded { "▸" } else { "▾" }, fonts::semi(12.0), t.bright);
        if cr.clicked() {
            actions.push(Action::Run(starfire_engine::Command::SetGroup { group: g.name.clone(), name: None, db: None, pan: None, mute: None, solo: None, folded: Some(!g.folded) }));
        }
        // Controls at the right when the strip is wide enough; a folded group has them in its column.
        let wide = !g.folded && band.width() >= 190.0;
        let ctl_w = if !wide { 0.0 } else if band.width() >= 330.0 { 190.0 } else { 120.0 };
        let name_r = Rect::from_min_max(Pos2::new(chev.right() + 4.0, band.top()), Pos2::new(band.right() - ctl_w - 4.0, band.bottom()));
        let nr = ui.interact(name_r.intersect(clip), ui.make_persistent_id(("group_pick", g.id)), Sense::click()).on_hover_text("Click to show this group's details and actions on the right");
        if nr.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if nr.clicked() {
            actions.push(Action::SelectGroup(g.id));
        }
        let galley = ui.painter().layout_no_wrap(g.name.to_uppercase(), fonts::semi(11.0), if g.mute { t.dim } else { t.bright });
        let gw = galley.size().x;
        painter.with_clip_rect(name_r.intersect(lanes_area)).galley(Pos2::new(name_r.left(), name_r.center().y - galley.size().y / 2.0), galley, t.bright);
        if name_r.width() - gw > 30.0 {
            painter.with_clip_rect(name_r.intersect(lanes_area)).text(Pos2::new(name_r.left() + gw + 6.0, name_r.center().y), Align2::LEFT_CENTER, members.len().to_string(), fonts::mono_medium(10.0), t.dim);
        }
        if wide {
            let mut x = band.right() - ctl_w;
            let bt = Rect::from_min_size(Pos2::new(x, band.center().y - 10.0), Vec2::new(44.0, 20.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(bt), |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(lanes_area));
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.horizontal(|ui| {
                    if widgets::square(ui, t, "M", g.mute, t.blue).on_hover_text("Mute the group").clicked() {
                        actions.push(Action::Run(starfire_engine::Command::SetGroup { group: g.name.clone(), name: None, db: None, pan: None, mute: Some(!g.mute), solo: None, folded: None }));
                    }
                    if widgets::square(ui, t, "S", g.solo, t.accent).on_hover_text("Solo the group: all its tracks play").clicked() {
                        actions.push(Action::Run(starfire_engine::Command::SetGroup { group: g.name.clone(), name: None, db: None, pan: None, mute: None, solo: Some(!g.solo), folded: None }));
                    }
                });
            });
            x += 50.0;
            let sw = if ctl_w >= 190.0 { 66.0 } else { ctl_w - 54.0 };
            if let Some(db) = header_slider(ui, painter, t, Rect::from_min_size(Pos2::new(x, band.center().y - 9.0), Vec2::new(sw, 18.0)), lanes_area, (g.id, g.mute), color, &GROUP_LEVEL(g.gain_db), None) {
                actions.push(Action::Run(starfire_engine::Command::SetGroup { group: g.name.clone(), name: None, db: Some(db), pan: None, mute: None, solo: None, folded: None }));
            }
            if ctl_w >= 190.0 {
                x += sw + 6.0;
                if let Some(pan) = header_slider(ui, painter, t, Rect::from_min_size(Pos2::new(x, band.center().y - 9.0), Vec2::new(band.right() - x - 6.0, 18.0)), lanes_area, (g.id, g.mute), color, &GROUP_PAN(g.pan), None) {
                    actions.push(Action::Run(starfire_engine::Command::SetGroup { group: g.name.clone(), name: None, db: None, pan: Some(pan), mute: None, solo: None, folded: None }));
                }
            }
        }
        if g.folded {
            // The folded column: the group's controls where a track has its own.
            let col = Rect::from_min_size(Pos2::new(col_x(col_ix[first]), heads_top), Vec2::new(col_w, HEADER_H));
            let mut x = col.center().x - 6.0 * (members.len() as f32 - 1.0);
            for &m in &members {
                painter.rect_filled(Rect::from_center_size(Pos2::new(x, col.top() + 14.0), Vec2::new(9.0, 5.0)), CornerRadius::same(3), track_color(t, &s.tracks[m]));
                x += 12.0;
            }
            let names = members.iter().map(|m| s.tracks[*m].name.as_str()).collect::<Vec<_>>().join(", ");
            let galley = ui.painter().layout(names, fonts::ui(11.0), t.text, col_w - 10.0);
            painter.with_clip_rect(Rect::from_min_size(Pos2::new(col.left(), col.top() + 22.0), Vec2::new(col_w, 34.0)).intersect(lanes_area)).galley(Pos2::new(col.center().x - galley.size().x / 2.0, col.top() + 24.0), galley, t.text);
            let btns = Rect::from_center_size(Pos2::new(col.center().x, col.top() + 70.0), Vec2::new(48.0, 20.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(btns), |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(lanes_area));
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.horizontal(|ui| {
                    if widgets::square(ui, t, "M", g.mute, t.blue).on_hover_text("Mute the group").clicked() {
                        actions.push(Action::Run(starfire_engine::Command::SetGroup { group: g.name.clone(), name: None, db: None, pan: None, mute: Some(!g.mute), solo: None, folded: None }));
                    }
                    if widgets::square(ui, t, "S", g.solo, t.accent).on_hover_text("Solo the group: all its tracks play").clicked() {
                        actions.push(Action::Run(starfire_engine::Command::SetGroup { group: g.name.clone(), name: None, db: None, pan: None, mute: None, solo: Some(!g.solo), folded: None }));
                    }
                });
            });
            let w = (col_w - 16.0).max(40.0);
            if let Some(db) = header_slider(ui, painter, t, Rect::from_center_size(Pos2::new(col.center().x, col.top() + 96.0), Vec2::new(w, 18.0)), lanes_area, (g.id, g.mute), color, &GROUP_LEVEL(g.gain_db), None) {
                actions.push(Action::Run(starfire_engine::Command::SetGroup { group: g.name.clone(), name: None, db: Some(db), pan: None, mute: None, solo: None, folded: None }));
            }
            if let Some(pan) = header_slider(ui, painter, t, Rect::from_center_size(Pos2::new(col.center().x, col.top() + 119.0), Vec2::new(w, 18.0)), lanes_area, (g.id, g.mute), color, &GROUP_PAN(g.pan), None) {
                actions.push(Action::Run(starfire_engine::Command::SetGroup { group: g.name.clone(), name: None, db: None, pan: Some(pan), mute: None, solo: None, folded: None }));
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
            lane_painter.rect_stroke(r, CornerRadius::same(10), Stroke::new(2.0, t.accent), egui::StrokeKind::Inside);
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
        let galley = ui.painter().layout_no_wrap(label, fonts::semi(12.0), t.bg);
        let r = Rect::from_min_size(p + Vec2::new(14.0, 10.0), galley.size() + Vec2::new(16.0, 8.0));
        let fg = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("track_drag_label")));
        fg.rect_filled(r, CornerRadius::same(6), if target.is_some() { t.accent } else { t.dim });
        fg.galley(r.min + Vec2::new(8.0, 4.0), galley, t.bg);
        if dropped.is_some() {
            use starfire_engine::Command;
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

    if v.rec.is_some() {
        let x = col_x(cols.len());
        let col = Rect::from_min_size(Pos2::new(x, heads_top), Vec2::new(col_w, HEADER_H));
        if col.right() >= lanes_area.left() && col.left() <= lanes_area.right() {
            let b = Rect::from_center_size(col.center(), Vec2::new((col_w - 16.0).max(40.0), 92.0));
            let r = ui.interact(b.intersect(lanes_area), ui.make_persistent_id("add_track"), Sense::click()).on_hover_text("Add a track to record on (guitar, bass or vocal)");
            let hot = r.hovered();
            if hot {
                lane_painter.rect_filled(b, CornerRadius::same(10), t.accent.gamma_multiply(0.08));
            }
            dashed_rect(&lane_painter, b, Stroke::new(1.5, t.accent.gamma_multiply(if hot { 1.0 } else { 0.7 })));
            lane_painter.text(b.center(), Align2::CENTER_CENTER, "+ Track", fonts::semi(13.0), t.accent);
            if r.clicked() {
                actions.push(Action::AddTrack);
            }
        }
    }

    // ── Body ───────────────────────────────────────────────────────────────────────────────
    let len = s.length_s.max(1.0);
    let y_of = |sec: f64| body.top() + (sec / len) as f32 * body.height();
    let lanes_left = rect.left() + MAP_W;
    for (i, tr) in s.tracks.iter().enumerate() {
        let x = lanes_left + col_ix[i] as f32 * col_w - off;
        let bg = if Some(tr.id) == v.analysed || Some(tr.id) == armed {
            t.raised
        } else {
            t.bg
        };
        lane_painter.rect_filled(
            Rect::from_min_size(Pos2::new(x, body.top()), Vec2::new(col_w, body.height())),
            CornerRadius::ZERO,
            bg,
        );
    }
    // Each group's edges run down the lanes, so its tracks read as one container.
    for g in &s.groups {
        let ms: Vec<usize> = (0..s.tracks.len()).filter(|k| s.tracks[*k].group_id == Some(g.id)).collect();
        if let (Some(a), Some(z)) = (ms.first(), ms.last()) {
            let c = track_color(t, &s.tracks[*a]).gamma_multiply(0.3);
            for x in [lanes_left + col_ix[*a] as f32 * col_w - off + 1.0, lanes_left + (col_ix[*z] + 1) as f32 * col_w - off - 1.0] {
                lane_painter.line_segment([Pos2::new(x, header.bottom()), Pos2::new(x, body.bottom())], Stroke::new(1.0, c));
            }
        }
    }
    // Bar lines across the lanes: faint every bar, stronger on each 4-bar phrase.
    let bars = s.bar_count();
    let bpb = s.beats_per_bar.max(1);
    let bar_px = body.height() * (s.bar_s() / len) as f32;
    for b in 1..=bars + 1 {
        let y = y_of(s.bar_to_s(b as f64));
        let phrase = (b - 1) % 4 == 0;
        if !phrase && bar_px < 6.0 {
            continue;
        }
        painter.line_segment(
            [Pos2::new(lanes_left, y), Pos2::new(rect.right(), y)],
            Stroke::new(1.0, t.text.gamma_multiply(if phrase { 0.07 } else { 0.03 })),
        );
    }
    // Loop band.
    if let Some((a, z)) = v.loop_bars {
        let (ya, yz) = (y_of(s.bar_to_s(a)), y_of(s.bar_to_s(z)));
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(lanes_left, ya), Pos2::new(rect.right(), yz)),
            CornerRadius::ZERO,
            t.accent.gamma_multiply(0.07),
        );
        for y in [ya, yz] {
            dashed(
                &painter,
                Pos2::new(lanes_left, y),
                Pos2::new(rect.right(), y),
                Stroke::new(1.5, t.accent),
            );
        }
    }
    // Section map.
    let looping = v.loop_bars;
    for (k, sec) in s.sections.iter().enumerate() {
        let (y0, y1) = (
            y_of(s.bar_to_s(sec.start_bar)) + 2.0,
            y_of(s.bar_to_s(sec.end_bar)) - 2.0,
        );
        if y1 - y0 < 4.0 {
            continue;
        }
        let col = section_color(t, &sec.name, k);
        let r = Rect::from_min_max(
            Pos2::new(rect.left() + 8.0, y0),
            Pos2::new(rect.left() + CARDS_R, y1),
        );
        let active = looping.is_some_and(|(a, z)| same_line(a, sec.start_bar) && same_line(z, sec.end_bar));
        painter.rect_filled(
            r,
            CornerRadius::same(10),
            col.gamma_multiply(if active { 0.3 } else { 0.1 }),
        );
        if active {
            painter.rect_stroke(
                r,
                CornerRadius::same(10),
                Stroke::new(2.0, col.gamma_multiply(0.9)),
                egui::StrokeKind::Inside,
            );
        }
        let ink = if active { t.bright } else { col };
        let ink2 = if active { t.bright } else { t.dim };
        if r.height() >= 22.0 {
            painter.text(
                Pos2::new(r.left() + 14.0, r.top() + 18.0),
                Align2::LEFT_CENTER,
                &sec.name,
                fonts::heading(16.0),
                ink,
            );
        }
        if r.height() >= 44.0 {
            painter.text(
                Pos2::new(r.left() + 14.0, r.top() + 37.0),
                Align2::LEFT_CENTER,
                sec.span(bpb),
                fonts::mono_medium(11.0),
                ink2,
            );
        }
        if r.height() >= 70.0 && !sec.note.is_empty() {
            painter.text(
                Pos2::new(r.left() + 14.0, r.top() + 55.0),
                Align2::LEFT_CENTER,
                &sec.note,
                fonts::ui(12.0),
                ink2,
            );
        }
    }
    // Bar ruler between the section cards and the lanes: a tick per bar (longer on each 4-bar
    // phrase, with its number), and beat ticks when there is room for them.
    let ruler = Rect::from_min_max(Pos2::new(rect.left() + CARDS_R + 4.0, body.top()), Pos2::new(lanes_left - 2.0, body.bottom()));
    painter.text(
        Pos2::new(ruler.right() - 4.0, header.bottom() - 12.0),
        Align2::RIGHT_CENTER,
        "BAR",
        fonts::mono_medium(9.0),
        t.dim.gamma_multiply(0.8),
    );
    let beat_px = bar_px / bpb as f32;
    let label_every = if bar_px >= 14.0 { 4 } else { 8 };
    for b in 1..=bars + 1 {
        let y = y_of(s.bar_to_s(b as f64));
        let phrase = (b - 1) % 4 == 0;
        let len_px = if phrase { 12.0 } else { 7.0 };
        painter.line_segment(
            [Pos2::new(ruler.right() - len_px, y), Pos2::new(ruler.right(), y)],
            Stroke::new(1.0, t.dim.gamma_multiply(if phrase { 0.9 } else { 0.5 })),
        );
        if beat_px >= 4.0 && b <= bars {
            for k in 1..bpb {
                let yb = y_of(s.bar_to_s(b as f64 + k as f64 / bpb as f64));
                painter.line_segment(
                    [Pos2::new(ruler.right() - 3.0, yb), Pos2::new(ruler.right(), yb)],
                    Stroke::new(1.0, t.dim.gamma_multiply(0.3)),
                );
            }
        }
        if (b - 1) % label_every == 0 && b <= bars {
            painter.text(
                Pos2::new(ruler.right() - 15.0, y),
                Align2::RIGHT_CENTER,
                b.to_string(),
                fonts::mono_medium(10.0),
                t.dim,
            );
        }
    }

    // Clips: a box per clip, its waveform as one horizontal quad per pixel row (from the peak
    // cache), shaped by its fades. Gaps where audio was cut out stay empty.
    let mut mesh = Mesh::default();
    let rows = body.height().max(1.0) as usize;
    let dt = len / rows as f64;
    for (i, tr) in s.tracks.iter().enumerate() {
        let color = track_color(t, tr);
        let x0 = lanes_left + col_ix[i] as f32 * col_w - off + 4.0;
        let w = col_w - 8.0;
        if x0 + w < lanes_area.left() || x0 > lanes_area.right() {
            continue;
        }
        let dimmed = !s.audible(tr);
        let mid = x0 + w / 2.0;
        let sel_clip = v
            .selection
            .filter(|sel| sel.track == tr.id && !sel.is_range())
            .and_then(|sel| clip_edit::at(tr.clips(), sel.a_s, 0.0));
        for (ci, c) in tr.clips().iter().enumerate() {
            let (ya, yb) = (y_of(c.start_s), y_of(c.end_s()));
            let r = Rect::from_min_max(
                Pos2::new(x0, ya + 1.0),
                Pos2::new(x0 + w, (yb - 1.0).max(ya + 2.0)),
            );
            let ink = if c.mute { t.dim } else { color };
            let radius = CornerRadius::ZERO;
            lane_painter.rect_filled(
                r,
                radius,
                ink.gamma_multiply(if c.mute { 0.06 } else { 0.12 }),
            );
            let selected = sel_clip == Some(ci);
            let stroke = if selected {
                Stroke::new(2.0, t.bright)
            } else {
                Stroke::new(1.0, ink.gamma_multiply(if c.mute { 0.35 } else { 0.5 }))
            };
            lane_painter.rect_stroke(r, radius, stroke, egui::StrokeKind::Inside);
            let p = match c.take {
                Some(k) => v.take_peaks.get(&(tr.id, k)),
                None => v.peaks.get(&tr.id),
            };
            let Some(p) = p else {
                continue;
            };
            let fill = ink.gamma_multiply(if c.mute {
                0.2
            } else if dimmed {
                0.25
            } else {
                0.8
            });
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
                let g = fade_gain(c, k + (t1 - t0) / 2.0) * starfire_engine::db_to_gain(c.gain_db);
                let half = ((pk * g).sqrt() * w * 0.43).max(0.4);
                let y = body.top() + row as f32;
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
                let mut ks: Vec<&starfire_model::Take> = tr.group(g).collect();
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
                        lane_painter.rect_filled(tg, CornerRadius::same(4), if picked { t.bg } else { col });
                        lane_painter.text(tg.center(), Align2::CENTER_CENTER, k.number.to_string(), fonts::mono(11.0), if picked { col } else { t.bg });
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
            [Pos2::new(rect.left() + 8.0, y), Pos2::new(rect.right(), y)],
            Stroke::new(2.0, t.accent),
        );
        tag(
            &painter,
            Pos2::new(rect.left() + 150.0, y + 4.0),
            Vec2::new(98.0, 22.0),
            &format!("bar 1 · {:.3}s", s.bar1_offset_s),
            t.accent,
            t.bg,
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
            Pos2::new(rect.left() + 8.0, py),
            Pos2::new(rect.right(), py),
        ],
        Stroke::new(2.0, t.rec),
    );
    let (bar, beat) = s.bar_beat(play_s);
    tag(
        &painter,
        Pos2::new(rect.left() + 172.0, py - 11.0),
        Vec2::new(76.0, 22.0),
        &format!("{}.{}", bar.max(0), beat),
        t.rec,
        t.bg,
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
        painter.rect_filled(track, CornerRadius::same(6), t.panel);
        let hot = r.hovered() || r.dragged();
        painter.rect_filled(
            thumb,
            CornerRadius::same(6),
            if hot { t.dim } else { t.line },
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
        if p.x < rect.left() + 8.0 || p.x >= lanes_area.left() {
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
    let on_playhead =
        |p: Pos2| (p.y - py).abs() <= PLAYHEAD_GRAB && p.x >= rect.left() + 8.0 && section_edge_at(p).is_none();
    if let Some(hp) = resp.hover_pos()
        && gesture.is_none()
    {
        if section_edge_at(hp).is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        } else if on_playhead(hp) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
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
        let g = if let Some((idx, start)) = section_edge_at(o) {
            Some(Gesture::SectionEdge { idx, start })
        } else if on_playhead(o) || o.x < lanes_area.left() {
            Some(Gesture::Scrub { offset_s: 0.0 })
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
                    let min_len = starfire_engine::section_min_len(sn, bpb);
                    let (lo, hi, _) = starfire_model::section_edge_range(&s.sections, idx, start, bars as f64 + 1.0, min_len);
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
                                    [Pos2::new(rect.left() + 8.0, gy), Pos2::new(ruler.right(), gy)],
                                    Stroke::new(1.0, t.accent.gamma_multiply(if on_bar { 0.45 } else { 0.2 })),
                                );
                                g += step;
                            }
                        }
                    }
                    let y = y_of(s.bar_to_s(bar));
                    painter.line_segment(
                        [Pos2::new(rect.left() + 8.0, y), Pos2::new(ruler.right(), y)],
                        Stroke::new(2.0, t.accent),
                    );
                    tag(
                        &painter,
                        Pos2::new(rect.left() + CARDS_R - 128.0, y - 11.0),
                        Vec2::new(124.0, 22.0),
                        &fmt_position(bar, bpb),
                        t.accent,
                        t.bg,
                    );
                    if resp.drag_stopped() {
                        let now = if start { sec.start_bar } else { sec.end_bar };
                        if !same_line(bar, now) {
                            actions.push(Action::Run(starfire_engine::Command::MoveSectionEdge {
                                name: sec.name.clone(),
                                edge: if start {
                                    starfire_engine::SectionEdge::Start
                                } else {
                                    starfire_engine::SectionEdge::End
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
                        t.bg,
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
        if pos.x < rect.left() + MAP_W {
            if let Some(sec) = s.section_at_bar(bar) {
                actions.push(Action::LoopSection(sec.name.clone()));
                actions.push(Action::Locate(sec.start_bar));
            }
        } else {
            // To the nearest beat (Shift: exactly where clicked).
            actions.push(Action::Locate(s.s_to_bar(snap(sec_s))));
            let sel = track_at(pos.x)
                .filter(|tr| clip_edit::at(tr.clips(), sec_s, 0.0).is_some())
                .map(|tr| Selection {
                    track: tr.id,
                    a_s: sec_s,
                    b_s: sec_s,
                });
            actions.push(Action::Select(sel));
        }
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
    use starfire_engine::{Command, SectionGap};
    let menu_id = ui.make_persistent_id("lanes_menu");
    let name_id = ui.make_persistent_id("lanes_menu_name");
    if resp.secondary_clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let target = if on_playhead(p) {
            Some(MenuFor::Playhead { bar: snap.apply(s.s_to_bar(play_s), s.beats_per_bar).max(1.0) })
        } else if p.x < rect.left() + MAP_W {
            s.section_at_bar(s.s_to_bar(to_s(p.y))).map(|x| MenuFor::Section { name: x.name.clone() })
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
                let split = ui.add_enabled(ok, egui::Button::new("Split")).clicked() || (ok && enter);
                ui.data_mut(|d| d.insert_temp(name_id, name.clone()));
                if split {
                    actions.push(Action::Run(Command::SplitSection { at_bar: bar.into(), name: name.trim().to_string(), snap: Snap::Off }));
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
                    rename = ui.add_enabled(ok, egui::Button::new("Rename")).clicked() || (ok && enter);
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
                let n = starfire_engine::fmt_bar(sec.bars());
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
fn fmt_bpm(bpm: f64) -> String {
    starfire_engine::fmt_bar((bpm * 10.0).round() / 10.0)
}

fn tag(p: &egui::Painter, min: Pos2, size: Vec2, text: &str, fill: Color32, fg: Color32) {
    let r = Rect::from_min_size(min, size);
    p.rect_filled(r, CornerRadius::same(6), fill);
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

fn dashed(p: &egui::Painter, a: Pos2, b: Pos2, stroke: Stroke) {
    let mut x = a.x;
    while x < b.x {
        let e = (x + 6.0).min(b.x);
        p.line_segment([Pos2::new(x, a.y), Pos2::new(e, a.y)], stroke);
        x += 11.0;
    }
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

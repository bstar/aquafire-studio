//! The Tab view (BASELINE › Tab view): a guitar track's tablature over the whole song area.
//! Unlike the lanes, time runs left to right, the way tab is read: one six-line staff per part
//! of the track, the chords above, and the playhead held a quarter of the way in while the
//! song plays so what is coming is always in view. Under the staves, every bar's chord by
//! section. The tab is written by the assistant (`set_tab`); nothing here edits or plays it.

use crate::fonts;
use crate::lanes;
use crate::theme::{self, Theme};
use crate::widgets;
use eframe::egui::{self, Align2, Color32, CornerRadius, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use aquafire_studio_model::{Song, Tab, Track};

const BAR_H: f32 = 44.0;
const RAIL_W: f32 = 96.0;
const HEAD_H: f32 = 62.0;
const LINE_GAP: f32 = 22.0;
const STAFF_GAP: f32 = 30.0;
const CELL_H: f32 = 28.0;
const BARS_PER_ROW: u32 = 16;
pub const ZOOM_MIN: f32 = 20.0;
pub const ZOOM_MAX: f32 = 200.0;
/// Where the playhead sits while following, as a share of the staff's width.
const PLAYHEAD_AT: f64 = 0.25;

pub struct State {
    /// The track whose tab shows.
    pub open: Option<u32>,
    /// Pixels per beat.
    pub zoom: f32,
    /// The beat (from bar 1) at the left edge; NaN until first shown.
    pub left_beat: f64,
    pub follow: bool,
}

impl Default for State {
    fn default() -> State {
        State { open: None, zoom: 64.0, left_beat: f64::NAN, follow: true }
    }
}

impl State {
    pub fn show(&mut self, track: Option<u32>) {
        if self.open != track {
            self.open = track;
            self.left_beat = f64::NAN;
        }
    }

    /// Puts bar number `bar` a little in from the left edge.
    pub fn go_to(&mut self, bar: f64, beats_per_bar: u32) {
        self.left_beat = (bar - 1.0) * beats_per_bar as f64 - 1.0;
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
    /// Move the playhead to this bar number.
    Locate(f64),
    Close,
}

/// The view's keys, when it is open but the pointer is elsewhere.
pub fn keys(ctx: &egui::Context, st: &mut State) -> Vec<Action> {
    let mut out = Vec::new();
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        out.push(Action::Close);
    }
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::F)) {
        st.follow = !st.follow;
    }
    out
}

pub fn draw(ui: &mut Ui, rect: Rect, v: &View, st: &mut State) -> Vec<Action> {
    let t = v.t;
    let mut out = Vec::new();
    let song = v.song;
    let bpb = song.beats_per_bar as f64;
    let bars = song.bar_count();
    let empty = Tab::default();
    let tab = v.track.tab.as_ref().unwrap_or(&empty);

    let bar = Rect::from_min_max(rect.min, Pos2::new(rect.right() - 12.0, rect.top() + BAR_H));
    // ---- The bar: what this is, key, tuning, follow, zoom, close -----------------------
    ui.scope_builder(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.add_space(8.0);
        ui.label(egui::RichText::new(format!("{} · tab", v.track.name)).font(fonts::heading(18.0)).color(t.bright));
        ui.add_space(6.0);
        if !tab.key.is_empty() {
            widgets::badge(ui, &tab.key.to_uppercase(), theme::mix(t.panel, t.accent, 0.25), t.bright);
        }
        let capo = if tab.capo > 0 { format!(" · capo {}", tab.capo) } else { String::new() };
        ui.label(egui::RichText::new(format!("Tuning {}{capo}", tab.tuning_label())).font(fonts::mono(12.0)).color(t.dim));
        ui.add_space(6.0);
        if widgets::pill_sized(ui, t, "Follow", st.follow, 28.0).on_hover_text("F · keep the playhead in view while the song plays").clicked() {
            st.follow = !st.follow;
        }
        if widgets::pill_sized(ui, t, "−", false, 28.0).on_hover_text("Zoom out (Ctrl+wheel)").clicked() {
            st.zoom = (st.zoom / 1.25).max(ZOOM_MIN);
        }
        if widgets::pill_sized(ui, t, "+", false, 28.0).on_hover_text("Zoom in (Ctrl+wheel)").clicked() {
            st.zoom = (st.zoom * 1.25).min(ZOOM_MAX);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::pill_sized(ui, t, "Close (Esc)", false, 28.0).clicked() {
                out.push(Action::Close);
            }
        });
    });

    let p = ui.painter_at(rect);
    let mut top = bar.bottom() + 4.0;
    if tab.is_empty() {
        p.text(Pos2::new(rect.center().x, rect.top() + rect.height() * 0.4), Align2::CENTER_CENTER, "No tab for this track yet", fonts::heading(22.0), t.bright);
        p.text(Pos2::new(rect.center().x, rect.top() + rect.height() * 0.4 + 30.0), Align2::CENTER_CENTER, "Ask the assistant to work out the chords and tab for it.", fonts::ui(14.0), t.dim);
        out.extend(keys(ui.ctx(), st));
        return out;
    }

    // ---- What the assistant found -------------------------------------------------------
    if !tab.summary.is_empty() {
        let galley = p.layout(tab.summary.clone(), fonts::ui(13.0), t.text, rect.width() - 40.0);
        let h = galley.size().y.min(74.0);
        p.with_clip_rect(Rect::from_min_size(Pos2::new(rect.left() + 12.0, top), Vec2::new(rect.width() - 28.0, h))).galley(Pos2::new(rect.left() + 12.0, top), galley, t.text);
        top += h + 10.0;
    }

    // ---- The staves -----------------------------------------------------------------------
    let strings = tab.strings().max(1);
    let staff_h = (strings - 1) as f32 * LINE_GAP;
    let parts = tab.parts.len().max(1);
    let staves_h = HEAD_H + parts as f32 * (staff_h + STAFF_GAP);
    let area = Rect::from_min_max(Pos2::new(rect.left(), top), Pos2::new(rect.right() - 12.0, (top + staves_h).min(rect.bottom() - 8.0)));
    let staff = Rect::from_min_max(Pos2::new(area.left() + RAIL_W, area.top()), area.max);
    let visible = (staff.width() / st.zoom) as f64;
    let play_beat = (v.play_s - song.bar1_offset_s) / song.beat_s();
    let total = bars as f64 * bpb;
    if st.left_beat.is_nan() {
        st.left_beat = play_beat - visible * PLAYHEAD_AT;
    }

    let resp = ui.interact(staff, ui.scope_id().with("tab-staff"), Sense::click_and_drag());
    if resp.hovered() {
        let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
        if zoom != 1.0 {
            let at = resp.hover_pos().map_or(0.0, |h| ((h.x - staff.left()) / st.zoom) as f64);
            let z = (st.zoom * zoom).clamp(ZOOM_MIN, ZOOM_MAX);
            st.left_beat += at - at * (st.zoom / z) as f64;
            st.zoom = z;
        } else if scroll != Vec2::ZERO {
            st.left_beat -= ((scroll.x + scroll.y) / st.zoom) as f64;
        }
    }
    if resp.dragged() {
        st.left_beat -= (resp.drag_delta().x / st.zoom) as f64;
    }
    let held = resp.dragged() || resp.is_pointer_button_down_on();
    if st.follow && v.playing && !held {
        st.left_beat = play_beat - visible * PLAYHEAD_AT;
    }
    st.left_beat = st.left_beat.clamp(-2.0, (total - visible * 0.5).max(-2.0));
    let x_of = |beat: f64| staff.left() + ((beat - st.left_beat) * st.zoom as f64) as f32;
    if resp.clicked()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let beat = st.left_beat + ((pos.x - staff.left()) / st.zoom) as f64;
        // To the nearest beat: a click is for "play from about here".
        out.push(Action::Locate((1.0 + beat.round().clamp(0.0, total - 1.0) / bpb).max(1.0)));
    }

    p.rect_filled(area, CornerRadius::same(4), t.panel);
    let sp = p.with_clip_rect(staff);
    let (first_bar, last_bar) = (((st.left_beat / bpb).floor() as i64).max(0) as u32, (((st.left_beat + visible) / bpb).ceil() as i64).clamp(0, bars as i64) as u32);
    let head_y = area.top();
    let chord_y = head_y + 42.0;

    // Sections, the loop, bar numbers and bar lines.
    for (i, s) in song.sections.iter().enumerate() {
        let (a, b) = (x_of((s.start_bar - 1.0) * bpb), x_of((s.end_bar - 1.0) * bpb));
        if b < staff.left() || a > staff.right() {
            continue;
        }
        let c = lanes::section_color(t, &s.name, i);
        sp.rect_filled(Rect::from_min_max(Pos2::new(a + 1.0, head_y + 4.0), Pos2::new(b - 1.0, head_y + 20.0)), CornerRadius::same(4), theme::mix(t.panel, c, 0.35));
        sp.text(Pos2::new(a.max(staff.left()) + 8.0, head_y + 12.0), Align2::LEFT_CENTER, s.name.to_uppercase(), fonts::semi(11.0), t.bright);
    }
    if let Some((a, b)) = v.loop_bars {
        sp.rect_filled(Rect::from_min_max(Pos2::new(x_of((a - 1.0) * bpb), head_y + 22.0), Pos2::new(x_of((b - 1.0) * bpb), head_y + 25.0)), CornerRadius::ZERO, t.accent);
    }
    let staff_top = |part: usize| area.top() + HEAD_H + part as f32 * (staff_h + STAFF_GAP);
    for b in first_bar..=last_bar {
        let x = x_of(b as f64 * bpb);
        if b < bars {
            sp.text(Pos2::new(x + 4.0, head_y + 33.0), Align2::LEFT_CENTER, (b + 1).to_string(), fonts::mono_medium(12.0), t.dim);
        }
        for part in 0..parts {
            let y = staff_top(part);
            sp.line_segment([Pos2::new(x, y), Pos2::new(x, y + staff_h)], Stroke::new(1.5, theme::mix(t.panel, t.text, 0.45)));
            if st.zoom >= 36.0 && b < bars {
                for beat in 1..song.beats_per_bar {
                    let bx = x_of(b as f64 * bpb + beat as f64);
                    sp.line_segment([Pos2::new(bx, y), Pos2::new(bx, y + staff_h)], Stroke::new(1.0, theme::mix(t.panel, t.text, 0.1)));
                }
            }
        }
    }

    // Chords: the one sounding at the left edge stays pinned there, dimmed.
    let left_bar = 1.0 + st.left_beat.max(0.0) / bpb;
    let mut pinned_until = staff.left();
    if let Some(c) = tab.chord_at(left_bar).filter(|c| x_of((c.bar - 1.0) * bpb) < staff.left()) {
        let g = sp.layout_no_wrap(c.name.clone(), fonts::heading(17.0), theme::mix(t.panel, t.bright, 0.5));
        pinned_until = staff.left() + 6.0 + g.size().x + 10.0;
        sp.galley(Pos2::new(staff.left() + 6.0, chord_y - g.size().y / 2.0), g, t.dim);
    }
    let now_bar = 1.0 + play_beat / bpb;
    let sounding = tab.chord_at(now_bar).map(|c| c.bar);
    for c in &tab.chords {
        let x = x_of((c.bar - 1.0) * bpb);
        if x < pinned_until - 4.0 || x > staff.right() {
            continue;
        }
        let on = sounding == Some(c.bar);
        sp.text(Pos2::new(x + 4.0, chord_y), Align2::LEFT_CENTER, &c.name, fonts::heading(17.0), if on { t.accent } else { t.bright });
    }

    // Each part: its name, the strings, the notes.
    let fret_font = fonts::mono_medium(if st.zoom >= 40.0 { 14.0 } else { 12.0 });
    for part in 0..parts {
        let y0 = staff_top(part);
        let name = tab.parts.get(part).map_or("", |x| x.name.as_str());
        p.text(Pos2::new(area.left() + 12.0, y0 - 14.0), Align2::LEFT_CENTER, name.to_uppercase(), fonts::semi(11.0), v.color);
        for s in 0..strings {
            let y = y0 + s as f32 * LINE_GAP;
            p.text(Pos2::new(staff.left() - 12.0, y), Align2::RIGHT_CENTER, tab.string_name(s as u8 + 1), fonts::mono_medium(13.0), t.dim);
            sp.line_segment([Pos2::new(staff.left(), y), Pos2::new(staff.right(), y)], Stroke::new(1.0, theme::mix(t.panel, t.text, 0.28)));
        }
        let Some(pt) = tab.parts.get(part) else { continue };
        let (from, to) = (1.0 + (st.left_beat - 1.0) / bpb, 1.0 + (st.left_beat + visible + 1.0) / bpb);
        let a = pt.notes.partition_point(|n| n.bar < from);
        for n in pt.notes[a..].iter().take_while(|n| n.bar <= to) {
            if n.string < 1 || n.string as usize > strings {
                continue;
            }
            let beat = (n.bar - 1.0) * bpb;
            let (x, y) = (x_of(beat) + 2.0, y0 + (n.string - 1) as f32 * LINE_GAP);
            let played = beat <= play_beat + 1e-3;
            let ringing = played && play_beat < beat + (n.beats as f64).max(0.25);
            let dead = n.how == "x";
            let text = if dead { "x".to_string() } else { n.fret.to_string() };
            let g = sp.layout_no_wrap(text, fret_font.clone(), Color32::PLACEHOLDER);
            let pad = Rect::from_min_size(Pos2::new(x - 2.0, y - g.size().y / 2.0), Vec2::new(g.size().x + 4.0, g.size().y));
            // How long it rings: a bar along the string.
            if n.beats > 0.3 {
                let end = x_of(beat + n.beats as f64) - 3.0;
                if end > pad.right() + 2.0 {
                    sp.line_segment([Pos2::new(pad.right(), y), Pos2::new(end, y)], Stroke::new(3.0, theme::mix(t.panel, v.color, if ringing { 0.9 } else { 0.4 })));
                }
            }
            sp.rect_filled(pad, CornerRadius::same(3), if ringing { v.color } else { t.panel });
            let fg = if ringing { t.ink } else if played && v.playing { theme::mix(t.panel, t.bright, 0.55) } else { t.bright };
            sp.galley(Pos2::new(x, pad.top()), g, fg);
            if !dead && !n.how.is_empty() {
                sp.text(Pos2::new(pad.right() + 1.0, y - 9.0), Align2::LEFT_CENTER, &n.how, fonts::mono(10.0), t.cyan);
            }
        }
    }
    // The playhead.
    let px = x_of(play_beat);
    if px >= staff.left() && px <= staff.right() {
        sp.line_segment([Pos2::new(px, area.top() + 24.0), Pos2::new(px, area.bottom() - 6.0)], Stroke::new(2.0, t.accent));
    }
    p.rect_stroke(area, CornerRadius::same(4), Stroke::new(1.0, t.line), StrokeKind::Inside);

    // ---- Every bar's chord, by section -----------------------------------------------------
    let chart = Rect::from_min_max(Pos2::new(rect.left(), area.bottom() + 14.0), Pos2::new(rect.right() - 12.0, rect.bottom() - 8.0));
    if chart.height() > CELL_H + 22.0 && !tab.chords.is_empty() {
        p.text(Pos2::new(chart.left() + 12.0, chart.top() + 8.0), Align2::LEFT_CENTER, "CHORDS BY SECTION", fonts::semi(11.0), t.dim);
        let cp = p.with_clip_rect(chart);
        let cell_w = ((chart.width() - RAIL_W) / BARS_PER_ROW as f32).min(84.0);
        let mut y = chart.top() + 22.0;
        let whole = [aquafire_studio_model::Section { name: "Song".into(), start_bar: 1.0, end_bar: bars as f64 + 1.0, note: String::new() }];
        let sections: &[aquafire_studio_model::Section] = if song.sections.is_empty() { &whole } else { &song.sections };
        let play_bar = now_bar.floor() as i64;
        for (i, s) in sections.iter().enumerate() {
            let c = lanes::section_color(t, &s.name, i);
            let (a, b) = (s.start_bar.round() as u32, (s.end_bar.round() as u32).min(bars + 1));
            let mut first = true;
            let mut row = a;
            while row < b && y + CELL_H <= chart.bottom() {
                if first {
                    cp.text(Pos2::new(chart.left() + 12.0, y + CELL_H / 2.0), Align2::LEFT_CENTER, &s.name, fonts::semi(12.0), theme::mix(c, t.bright, 0.4));
                    first = false;
                }
                for bar_n in row..(row + BARS_PER_ROW).min(b) {
                    let cell = Rect::from_min_size(Pos2::new(chart.left() + RAIL_W + (bar_n - row) as f32 * cell_w, y), Vec2::new(cell_w - 3.0, CELL_H - 4.0));
                    let here = bar_n as i64 == play_bar;
                    let changes = tab.chords.iter().any(|c| c.bar >= bar_n as f64 - 1e-6 && c.bar < bar_n as f64 + 1.0 - 1e-6);
                    cp.rect_filled(cell, CornerRadius::same(4), if here { theme::mix(t.panel, t.accent, 0.45) } else { theme::mix(t.panel, c, 0.12) });
                    let text = tab.chord_line(bar_n, bar_n + 1);
                    let font = if text.len() > 7 { fonts::ui(10.5) } else { fonts::semi(12.5) };
                    cp.text(cell.center(), Align2::CENTER_CENTER, text, font, if here || changes { t.bright } else { t.dim });
                    cp.text(Pos2::new(cell.left() + 3.0, cell.top() + 5.0), Align2::LEFT_CENTER, bar_n.to_string(), fonts::mono(8.0), theme::mix(t.panel, t.dim, 0.8));
                    let r = ui.interact(cell, ui.scope_id().with(("tab-cell", bar_n)), Sense::click());
                    if r.clicked() {
                        out.push(Action::Locate(bar_n as f64));
                        st.go_to(bar_n as f64, song.beats_per_bar);
                    }
                }
                row += BARS_PER_ROW;
                y += CELL_H;
            }
            y += 4.0;
        }
    }

    out.extend(keys(ui.ctx(), st));
    out
}

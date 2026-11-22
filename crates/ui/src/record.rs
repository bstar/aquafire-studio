//! Record mode's cards (BASELINE.md › Screens › Record): what is being recorded now, the armed
//! track's takes, and the tone they go through.

use crate::fonts;
use crate::theme::Theme;
use crate::tone::{BLOCKS, Block};
use crate::widgets::{self, badge, card, card_title};
use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke, Ui, Vec2};
use starfire_engine::Command;
use starfire_model::tone::{Rig, Tone};
use starfire_model::{Song, Take, Track};

/// "9–17" (bars, rounded to a hundredth).
fn fmt_bar_span(a: f64, b: f64) -> String {
    let r = |x: f64| starfire_engine::fmt_bar((x * 100.0).round() / 100.0);
    format!("{}–{}", r(a), r(b))
}

/// A take's colour on its strip and in the list, by its number.
pub fn take_color(t: &Theme, number: u32) -> Color32 {
    [t.blue, t.cyan, t.rec, t.orange, t.mag, t.ok][(number.max(1) as usize - 1) % 6]
}

pub struct View<'a> {
    pub t: &'a Theme,
    pub song: &'a Song,
    pub armed: Option<u32>,
    pub recording: Option<u32>,
    pub live_take: Option<u32>,
    pub play_s: f64,
    pub loop_bars: Option<(f64, f64)>,
    /// Count-in beats left, while counting in.
    pub counting_in: Option<u32>,
    pub in_db: f32,
    pub round_trip_ms: f64,
    pub tone: &'a Tone,
    pub rig: &'a Rig,
    pub auditioning: Option<(u32, u32)>,
}

pub enum Action {
    Run(Command),
    /// Record pressed (the app switches the count-in on for Record first).
    Record,
    Stop,
    ToTone,
}

/// The armed (or recording) track's takes in the order the list and the 1–9 keys use.
pub fn listed_takes(track: &Track) -> Vec<&Take> {
    let mut v: Vec<&Take> = track.takes.iter().collect();
    v.sort_by_key(|k| k.number);
    v
}

pub fn cards(ui: &mut Ui, v: &View) -> Vec<Action> {
    let mut out = Vec::new();
    now_card(ui, v, &mut out);
    ui.add_space(14.0);
    takes_card(ui, v, &mut out);
    ui.add_space(14.0);
    tone_card(ui, v, &mut out);
    out
}

fn note(ui: &mut Ui, t: &Theme, text: &str) {
    ui.label(RichText::new(text).font(fonts::ui(12.0)).color(t.dim));
}

fn now_card(ui: &mut Ui, v: &View, out: &mut Vec<Action>) {
    let t = v.t;
    let s = v.song;
    let bpb = s.beats_per_bar.max(1);
    let track_id = v.recording.or(v.armed);
    let track = track_id.and_then(|id| s.track(id));
    let play_bar = s.s_to_bar(v.play_s);
    card(ui, t, |ui| {
        ui.horizontal(|ui| {
            card_title(ui, t, "Now");
            if let Some(n) = v.counting_in {
                badge(ui, &format!("COUNT-IN {n}"), t.accent, t.bg);
            } else if v.recording.is_some() {
                badge(ui, "RECORDING", t.rec, t.bg);
            } else if v.auditioning.is_some() {
                badge(ui, "LISTENING", t.blue, t.bg);
            } else if track.is_some() {
                badge(ui, "ARMED", t.raised, t.rec);
            }
        });
        // Where, and onto what.
        let here = s.section_at_bar(play_bar).map(|x| format!("{} · {}", x.name, x.span(bpb))).unwrap_or_else(|| format!("bar {}", play_bar.floor().max(0.0)));
        let what = match track {
            Some(tr) => {
                let next = tr.takes.iter().map(|k| k.number).max().unwrap_or(0) + 1;
                format!("{} · take {}", tr.name, v.live_take.unwrap_or(next))
            }
            None => "No track armed: add one with + Track, or press R on a track's header".into(),
        };
        ui.label(RichText::new(here).font(fonts::semi(14.0)).color(t.bright));
        ui.label(RichText::new(what).font(fonts::ui(13.0)).color(if track.is_some() { t.text } else { t.dim }));
        ui.add_space(4.0);
        // The big counter, the time, the count-in dots and the input meter.
        ui.horizontal(|ui| {
            let (bar, beat) = s.bar_beat(v.play_s);
            let ink = if v.recording.is_some() { t.rec } else { t.bright };
            ui.label(RichText::new(format!("{}.{}", bar.max(0), beat)).font(fonts::mono(88.0)).color(ink));
            ui.add_space(10.0);
            ui.vertical(|ui| {
                ui.add_space(18.0);
                let p = v.play_s.max(0.0);
                ui.label(RichText::new(format!("{}:{:04.1}", (p / 60.0) as u32, p % 60.0)).font(fonts::mono_medium(16.0)).color(t.dim));
                // Count-in dots: one per beat of the bar, lit as it counts down.
                let (r, _) = ui.allocate_exact_size(Vec2::new(bpb as f32 * 18.0, 16.0), egui::Sense::hover());
                let lit = v.counting_in.map(|n| bpb.saturating_sub(n) + 1).unwrap_or(0);
                for k in 0..bpb {
                    let c = egui::pos2(r.left() + 7.0 + k as f32 * 18.0, r.center().y);
                    if k < lit {
                        ui.painter().circle_filled(c, 5.0, t.accent);
                    } else {
                        ui.painter().circle_stroke(c, 5.0, Stroke::new(1.5, t.line));
                    }
                }
                ui.add_space(4.0);
                // IN meter (the guitar before the tone), -60…0 dBFS.
                ui.horizontal(|ui| {
                    ui.label(RichText::new("IN").font(fonts::mono_medium(10.0)).color(t.dim));
                    let (m, _) = ui.allocate_exact_size(Vec2::new(120.0, 8.0), egui::Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(m, CornerRadius::same(4), t.raised);
                    let f = ((v.in_db + 60.0) / 60.0).clamp(0.0, 1.0);
                    let col = if v.in_db > -3.0 { t.rec } else if v.in_db > -12.0 { t.accent } else { t.ok };
                    p.rect_filled(egui::Rect::from_min_size(m.min, Vec2::new(m.width() * f, m.height())), CornerRadius::same(4), col);
                    let db = if v.in_db <= -100.0 { "–".to_string() } else { format!("{:.0} dB", v.in_db) };
                    ui.label(RichText::new(db).font(fonts::mono_medium(10.0)).color(t.dim));
                });
            });
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if widgets::icon_button(ui, t, Vec2::new(112.0, 44.0), t.raised, t.text, widgets::Glyph::Stop, "Stop (Space)\nThe take ends where you stop").clicked() {
                out.push(Action::Stop);
            }
            let (fill, fg) = if v.recording.is_some() { (t.rec, t.bg) } else if track.is_some() { (t.raised, t.rec) } else { (t.raised, t.dim) };
            let tip = if v.recording.is_some() { "Stop recording (R)" } else { "Record (R)" };
            if widgets::icon_button(ui, t, Vec2::new(112.0, 44.0), fill, fg, widgets::Glyph::Record, tip).clicked() {
                out.push(Action::Record);
            }
        });
        ui.horizontal_wrapped(|ui| {
            let bars = s.practice.count_in_bars;
            let label = if bars > 0 { format!("Count-in {bars} bar{}", if bars == 1 { "" } else { "s" }) } else { "Count-in off".into() };
            let b = if bars > 0 { widgets::pill_accent(ui, t, &label) } else { widgets::pill(ui, t, &label) };
            if b.on_hover_text("Bars of click before recording starts").clicked() {
                out.push(Action::Run(Command::SetCountIn { bars: if bars > 0 { 0 } else { 1 }, each_pass: None }));
            }
            match v.loop_bars {
                Some((a, z)) => {
                    let named = s.sections.iter().find(|x| starfire_model::same_line(x.start_bar, a) && starfire_model::same_line(x.end_bar, z));
                    let label = match named {
                        Some(x) => format!("Loop: {}", x.name),
                        None => format!("Loop: bars {}", fmt_bar_span(a, z)),
                    };
                    if widgets::pill_accent(ui, t, &label).on_hover_text("Every pass is kept as a take. Click to turn the loop off (L)").clicked() {
                        out.push(Action::Run(Command::ClearLoop));
                    }
                }
                None => {
                    let here = s.section_at_bar(play_bar);
                    let label = match here {
                        Some(x) => format!("Loop {}", x.name),
                        None => "Loop off".into(),
                    };
                    let b = widgets::pill(ui, t, &label).on_hover_text("Loop the section under the playhead: every pass becomes a take");
                    if b.clicked()
                        && let Some(x) = here
                    {
                        out.push(Action::Run(Command::LoopSection { name: x.name.clone() }));
                    }
                }
            }
        });
        note(
            ui,
            t,
            &format!(
                "Record (R) starts after the count-in. With a loop on, every pass is kept as a new take; without one it records from the playhead until you stop (Space). Takes are lined up using the measured {:.2} ms round trip.",
                v.round_trip_ms
            ),
        );
    });
}

fn takes_card(ui: &mut Ui, v: &View, out: &mut Vec<Action>) {
    let t = v.t;
    let s = v.song;
    let track = v.recording.or(v.armed).and_then(|id| s.track(id));
    card(ui, t, |ui| {
        ui.horizontal(|ui| {
            card_title(ui, t, "Takes");
            if let Some(tr) = track {
                ui.label(RichText::new(&tr.name).font(fonts::semi(13.0)).color(t.dim));
            }
        });
        let Some(tr) = track else {
            note(ui, t, "Arm a track to see its takes.");
            return;
        };
        let list = listed_takes(tr);
        if list.is_empty() {
            note(ui, t, "No takes yet. Press R to record the first.");
            return;
        }
        for (i, k) in list.iter().enumerate() {
            let picked = tr.picked(k.id);
            let col = take_color(t, k.number);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                // Radio: plays or not.
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::click());
                let p = ui.painter();
                p.circle_stroke(r.center(), 7.0, Stroke::new(1.5, if picked { t.accent } else { t.line }));
                if picked {
                    p.circle_filled(r.center(), 4.0, t.accent);
                }
                let key = if i < 9 { format!(" ({})", i + 1) } else { String::new() };
                if resp.on_hover_text(format!("Play this take{key}")).clicked() {
                    out.push(Action::Run(Command::PickTake { track: tr.name.clone(), take: k.number }));
                }
                let (tg, _) = ui.allocate_exact_size(Vec2::new(22.0, 18.0), egui::Sense::hover());
                ui.painter().rect_filled(tg, CornerRadius::same(4), col);
                ui.painter().text(tg.center(), egui::Align2::CENTER_CENTER, k.number.to_string(), fonts::mono(11.0), t.bg);
                ui.label(RichText::new(format!("Take {}", k.number)).font(fonts::semi(13.0)).color(if picked { t.bright } else { t.text }));
                let info = format!(
                    "bars {} · {:.1} s{}",
                    fmt_bar_span(s.s_to_bar(k.start_s), s.s_to_bar(k.end_s())),
                    k.len_s,
                    if picked { " · plays" } else { "" }
                );
                ui.label(RichText::new(info).font(fonts::mono_medium(11.0)).color(t.dim));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::pill_small(ui, t, "Delete").on_hover_text("Take it off the track (the files stay in the song's audio folder; undo brings it back)").clicked() {
                        out.push(Action::Run(Command::DeleteTake { track: tr.name.clone(), take: k.number }));
                    }
                    let listening = v.auditioning == Some((tr.id, k.id));
                    let b = if listening { widgets::pill_sized(ui, t, "Listening", true, 28.0) } else { widgets::pill_small(ui, t, "Listen") };
                    if b.on_hover_text("Play this take once, on its own").clicked() {
                        out.push(Action::Run(if listening { Command::Stop } else { Command::ListenTake { track: tr.name.clone(), take: k.number } }));
                    }
                });
            });
        }
        note(ui, t, "Click a take (or press 1–9) to play it there. Listen solos it once. Comping (parts of several takes) comes next.");
    });
}

fn block_label(b: Block) -> &'static str {
    match b {
        Block::Io => "In",
        Block::Gate => "Gate",
        Block::Comp => "Comp",
        Block::Boost => "Boost",
        Block::Phaser => "Phaser",
        Block::Pedal => "Pedal",
        Block::Amp => "Amp",
        Block::Eq => "EQ",
        Block::Cab => "Cab",
        Block::Echo => "Echo",
        Block::Room => "Room",
    }
}

fn tone_card(ui: &mut Ui, v: &View, out: &mut Vec<Action>) {
    let t = v.t;
    card(ui, t, |ui| {
        ui.horizontal(|ui| {
            card_title(ui, t, "Tone");
            let name = v.rig.tone.clone().unwrap_or_else(|| "unsaved tone".into());
            ui.label(RichText::new(name).font(fonts::semi(14.0)).color(t.accent));
        });
        ui.horizontal_wrapped(|ui| {
            let m = v.rig.monitor;
            let b = if m { widgets::pill_accent(ui, t, "Monitoring on") } else { widgets::pill(ui, t, "Monitoring off") };
            if b.on_hover_text("Hear the guitar through the tone (M)").clicked() {
                out.push(Action::Run(Command::SetMonitor { on: Some(!m), db: None }));
            }
            if widgets::pill(ui, t, "Edit in Tone").on_hover_text("Open the Tone mode").clicked() {
                out.push(Action::ToTone);
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            for b in BLOCKS.iter().copied().filter(|b| b.is_on(v.tone)) {
                badge(ui, block_label(b), t.raised, t.text);
            }
        });
        note(ui, t, "Each take saves what you hear and the clean guitar (DI). Re-amping a take through another tone comes later.");
    });
}

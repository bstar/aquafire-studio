//! Record mode's cards (BASELINE.md › Screens › Record): what is being recorded now, the armed
//! track's takes, and the tone they go through.

use crate::fonts;
use crate::theme::Theme;
use crate::tone::{Block, SIGNAL_ORDER};
use crate::widgets::{self, badge, card};
use eframe::egui::{self, Color32, CornerRadius, RichText, Ui, Vec2};
use aquafire_studio_engine::Command;
use aquafire_studio_model::tone::{Rig, Tone};
use aquafire_studio_model::{Song, Take, Track};

/// "9–17" (bars, rounded to a hundredth).
pub(crate) fn fmt_bar_span(a: f64, b: f64) -> String {
    let r = |x: f64| aquafire_studio_engine::fmt_bar((x * 100.0).round() / 100.0);
    // Before bar 1 (the lead-in) there are no bar numbers worth reading.
    if a < 1.0 - 1e-6 { format!("start–{}", r(b)) } else { format!("{}–{}", r(a), r(b)) }
}

/// A take's colour on its strip and in the list, by its number.
pub fn take_color(t: &Theme, number: u32) -> Color32 {
    [t.blue, t.cyan, t.rec, t.orange, t.mag, t.ok][(number.max(1) as usize - 1) % 6]
}

pub struct View<'a> {
    pub t: &'a Theme,
    pub song: &'a Song,
    pub armed: Option<u32>,
    /// The track picked in the lanes (its Track card is open).
    pub selected: Option<u32>,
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

/// The track whose takes the Takes card lists and the 1–9 keys pick from: the one being
/// recorded, else the picked track if it has takes, else the armed one.
pub fn takes_track(song: &Song, recording: Option<u32>, selected: Option<u32>, armed: Option<u32>) -> Option<&Track> {
    recording
        .and_then(|id| song.track(id))
        .or_else(|| selected.and_then(|id| song.track(id)).filter(|t| !t.takes.is_empty()))
        .or_else(|| armed.and_then(|id| song.track(id)))
}

/// A track's takes in the order the list and the 1–9 keys use.
pub fn listed_takes(track: &Track) -> Vec<&Take> {
    let mut v: Vec<&Take> = track.takes.iter().collect();
    v.sort_by_key(|k| k.number);
    v
}

pub fn cards(ui: &mut Ui, v: &View) -> Vec<Action> {
    let mut out = Vec::new();
    now_card(ui, v, &mut out);
    ui.add_space(8.0);
    takes_card(ui, v, &mut out);
    // The guitar tone has nothing to say about a drum track.
    let drum = v.recording.or(v.selected).or(v.armed).and_then(|id| v.song.track(id)).is_some_and(|t| t.is_midi());
    if !drum {
        ui.add_space(8.0);
        tone_card(ui, v, &mut out);
    }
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
        // Where, and onto what.
        let here = s.section_at_bar(play_bar).map(|x| format!("{} · {}", x.name, x.span(bpb))).unwrap_or_else(|| format!("bar {}", play_bar.floor().max(0.0)));
        ui.horizontal(|ui| {
            crate::widgets::card_fold(ui, t, "Now", true);
            ui.label(RichText::new(here).font(fonts::ui(12.0)).color(t.dim));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(n) = v.counting_in {
                    badge(ui, &format!("COUNT-IN {n}"), t.accent, t.ink);
                } else if v.recording.is_some() {
                    badge(ui, "RECORDING", t.rec, t.ink);
                } else if v.auditioning.is_some() {
                    badge(ui, "LISTENING", t.blue, t.ink);
                } else if track.is_some() {
                    badge(ui, "ARMED", t.raised, t.rec);
                }
            });
        });
        if crate::widgets::folded(ui) {
            return;
        }
        let what = match track {
            Some(tr) => {
                let next = tr.takes.iter().map(|k| k.number).max().unwrap_or(0) + 1;
                format!("{} · take {}", tr.name, v.live_take.unwrap_or(next))
            }
            None => "No track armed: add one with + Track, or press R on a track's header".into(),
        };
        ui.label(RichText::new(what).font(fonts::ui(13.0)).color(if track.is_some() { t.text } else { t.dim }));
        ui.add_space(4.0);
        // The big counter, and beside it the time, the count-in beats and the input meter.
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(14.0, 6.0);
            let (bar, beat) = s.bar_beat(v.play_s);
            let ink = if v.recording.is_some() { t.rec } else { t.lt };
            let (r, _) = widgets::lcd(ui, t, Vec2::new(200.0, 104.0), true);
            let p = ui.painter().clone();
            // The caption over the number, both from the same left edge, centred as a pair.
            p.galley(r.min + Vec2::new(14.0, 9.0), crate::fl::caps(&p, "Bar.Beat", 10.0, t.dim), t.dim);
            p.text(egui::pos2(r.left() + 14.0, r.center().y + 7.0), egui::Align2::LEFT_CENTER, format!("{}.{}", bar.max(0), beat), fonts::mono(76.0), ink);
            ui.vertical(|ui| {
                let at = v.play_s.max(0.0);
                let time = ui.painter().layout_no_wrap(format!("{}:{:04.1}", (at / 60.0) as u32, at % 60.0), fonts::mono(18.0), t.lt);
                let (r, _) = widgets::lcd(ui, t, Vec2::new(time.size().x + 20.0, 30.0), true);
                ui.painter().galley(egui::pos2(r.left() + 10.0, r.center().y - time.size().y / 2.0), time, t.lt);
                // Count-in: a step per beat of the bar, lit as it counts down.
                let lit = v.counting_in.map(|n| bpb.saturating_sub(n) + 1).unwrap_or(0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    for k in 0..bpb {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(26.0, 30.0), egui::Sense::hover());
                        let face = if k < lit { crate::fl::Face::Lit } else { crate::fl::Face::Up };
                        crate::fl::button(ui.painter(), t, r, 3.0, face, false);
                        ui.painter().text(egui::pos2(r.center().x, r.bottom() - 9.0), egui::Align2::CENTER_CENTER, (k + 1).to_string(), fonts::semi(10.0), crate::fl::ink(t, face));
                    }
                });
                // IN meter (the guitar before the tone), -60…0 dBFS.
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let cap = crate::fl::caps(ui.painter(), "In", 10.0, t.dim);
                    let (c, _) = ui.allocate_exact_size(Vec2::new(cap.size().x, 14.0), egui::Sense::hover());
                    ui.painter().galley(egui::pos2(c.left(), c.center().y - cap.size().y / 2.0), cap, t.dim);
                    let w = (ui.available_width() - 50.0).clamp(60.0, 191.0);
                    let (m, _) = ui.allocate_exact_size(Vec2::new(w, 8.0), egui::Sense::hover());
                    crate::fl::meter(ui.painter(), t, m, 24, ((v.in_db + 60.0) / 60.0).clamp(0.0, 1.0), 3);
                    let db = if v.in_db <= -100.0 { "–".to_string() } else { format!("{:.0} dB", v.in_db) };
                    ui.label(RichText::new(db).font(fonts::mono(12.0)).color(t.dim));
                });
            });
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            widgets::group(ui, t, Vec2::new(6.0, 5.0), 4.0, |ui| {
                if widgets::icon_button(ui, t, Vec2::new(60.0, 46.0), t.raised, t.text, widgets::Glyph::Stop, "Stop (Space)\nThe take ends where you stop").clicked() {
                    out.push(Action::Stop);
                }
                let (fill, fg) = if v.recording.is_some() { (t.rec, t.rec) } else if track.is_some() { (t.raised, t.rec) } else { (t.raised, crate::theme::rgb(0xc4776f)) };
                let tip = if v.recording.is_some() { "Stop recording (R)" } else { "Record (R)" };
                if widgets::icon_button(ui, t, Vec2::new(88.0, 46.0), fill, fg, widgets::Glyph::Record, tip).clicked() {
                    out.push(Action::Record);
                }
            });
            // Count-in: how many bars.
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                let bars = s.practice.count_in_bars.min(4);
                let cap = crate::fl::caps(ui.painter(), "Count-in bars", 10.0, t.dim);
                let (c, _) = ui.allocate_exact_size(cap.size(), egui::Sense::hover());
                ui.painter().galley(c.min, cap, t.dim);
                if let Some(i) = widgets::segmented(ui, t, &["Off", "1", "2", "3", "4"], bars as usize, 22.0, false) {
                    out.push(Action::Run(Command::SetCountIn { bars: i as u32, each_pass: None }));
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 2.0);
            // Whether every pass of a loop gets a count-in.
            let bars = s.practice.count_in_bars.min(4);
            if bars > 0 {
                let each = s.practice.count_in_each_pass;
                if widgets::toggle(ui, t, "Every loop pass", each, t.ok).on_hover_text("Count in before every pass of the loop (lit), or only before the first.\nClick to change").clicked() {
                    out.push(Action::Run(Command::SetCountIn { bars, each_pass: Some(!each) }));
                }
            }
            // A moment to get ready between loop passes: none, 1, 2 or 4 beats.
            let gap = s.practice.loop_gap_beats;
            let label = if gap == 0.0 { "No gap between passes".to_string() } else if gap == 1.0 { "1 beat between passes".to_string() } else { format!("{gap} beats between passes") };
            if widgets::toggle(ui, t, &label, gap > 0.0, t.ok).on_hover_text("Beats of click after each pass of the loop, to get ready. They are recorded as the start of the next take,\nso a slide into the first note is kept. Click to change: none, 1, 2, 4 beats").clicked() {
                let next = if gap <= 0.0 { 1.0 } else if gap < 2.0 { 2.0 } else if gap < 4.0 { 4.0 } else { 0.0 };
                out.push(Action::Run(Command::SetLoopGap { beats: next }));
            }
            match v.loop_bars {
                Some((a, z)) => {
                    let named = s.sections.iter().find(|x| aquafire_studio_model::same_line(x.start_bar, a) && aquafire_studio_model::same_line(x.end_bar, z));
                    let label = match named {
                        Some(x) => format!("Loop: {}", x.name),
                        None => format!("Loop: bars {}", fmt_bar_span(a, z)),
                    };
                    if widgets::toggle(ui, t, &label, true, t.accent).on_hover_text("Every pass is kept as a take. Click to turn the loop off (L)").clicked() {
                        out.push(Action::Run(Command::ClearLoop));
                    }
                }
                None => {
                    let here = s.section_at_bar(play_bar);
                    let label = match here {
                        Some(x) => format!("Loop {}", x.name),
                        None => "Loop off".into(),
                    };
                    let b = widgets::toggle(ui, t, &label, false, t.accent).on_hover_text("Loop the section under the playhead: every pass becomes a take");
                    if b.clicked()
                        && let Some(x) = here
                    {
                        out.push(Action::Run(Command::LoopSection { name: x.name.clone(), to: None }));
                    }
                }
            }
        });
        // Coming in early needs room before where the pass starts: at the top of the song
        // there is none until a bar is put in.
        let from_s = v.loop_bars.map_or(v.play_s, |(a, _)| s.bar_to_s(a)).max(0.0);
        if v.recording.is_none() && from_s < s.bar_s() * 0.25 {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("This pass starts at the song's first sample: nothing played before it can be kept.").font(fonts::ui(12.0)).color(t.orange));
                if widgets::pill_small(ui, t, "Add a bar before the song").on_hover_text("An empty bar at the very top, on every track: everything moves a bar later and the bar numbers stay with the music.\nA slide or a pickup into the first note then has somewhere to go. One undo step").clicked() {
                    out.push(Action::Run(Command::InsertBars { at_bar: aquafire_studio_engine::Pos::At("0s".into()), bars: 1.0, copy_from: None }));
                }
            });
        }
        note(
            ui,
            t,
            &format!(
                "Record (R) starts after the count-in. What you play in its last bar is kept, so you can come in early: a slide or a pickup into the first note. With a loop on, every pass is kept as a new take; without one it records from the playhead until you stop (Space). Takes are lined up using the measured {:.2} ms round trip.",
                v.round_trip_ms
            ),
        );
    });
}

fn takes_card(ui: &mut Ui, v: &View, out: &mut Vec<Action>) {
    let t = v.t;
    let s = v.song;
    let track = takes_track(s, v.recording, v.selected, v.armed);
    card(ui, t, |ui| {
        ui.horizontal(|ui| {
            crate::widgets::card_fold(ui, t, "Takes", true);
            if let Some(tr) = track {
                ui.label(RichText::new(&tr.name).font(fonts::ui(12.0)).color(t.dim));
            }
        });
        if crate::widgets::folded(ui) {
            return;
        }
        let Some(tr) = track else {
            note(ui, t, "Pick or arm a track to see its takes.");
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
            // A 28 px row; the take that plays sits on a darker strip.
            let bg = ui.painter().add(egui::Shape::Noop);
            let row = egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 3)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.x = 8.0;
                    // The LED: plays or not.
                    let (r, resp) = ui.allocate_exact_size(Vec2::new(14.0, 22.0), egui::Sense::click());
                    crate::fl::led(ui.painter(), t, r.center(), col, picked);
                    let key = if i < 9 { format!(" ({})", i + 1) } else { String::new() };
                    if resp.on_hover_text(format!("Play this take{key}")).clicked() {
                        out.push(Action::Run(Command::PickTake { track: tr.name.clone(), take: k.number }));
                    }
                    ui.label(RichText::new(format!("Take {}", k.number)).font(fonts::bold(13.0)).color(if picked { t.bright } else { t.text }));
                    let info = format!("bars {} · {:.1} s", fmt_bar_span(s.s_to_bar(k.start_s), s.s_to_bar(k.end_s())), k.len_s);
                    ui.label(RichText::new(info).font(fonts::mono(12.0)).color(t.dim));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if widgets::fl_button(ui, t, "Delete", None, crate::fl::Face::Up, 20.0).on_hover_text("Take it off the track (the files stay in the song's audio folder; undo brings it back)").clicked() {
                            out.push(Action::Run(Command::DeleteTake { track: tr.name.clone(), take: k.number }));
                        }
                        let listening = v.auditioning == Some((tr.id, k.id));
                        let b = widgets::fl_button(ui, t, if listening { "Listening" } else { "Listen" }, None, if listening { crate::fl::Face::On } else { crate::fl::Face::Up }, 20.0);
                        if b.on_hover_text("Play this take once, on its own").clicked() {
                            out.push(Action::Run(if listening { Command::Stop } else { Command::ListenTake { track: tr.name.clone(), take: k.number } }));
                        }
                        let b = widgets::fl_button(ui, t, if picked { "In use" } else { "Use" }, None, if picked { crate::fl::Face::On } else { crate::fl::Face::Up }, 20.0);
                        if b.on_hover_text(format!("Play this take{key}")).clicked() && !picked {
                            out.push(Action::Run(Command::PickTake { track: tr.name.clone(), take: k.number }));
                        }
                    });
                });
            });
            if picked {
                ui.painter().set(bg, egui::Shape::rect_filled(row.response.rect, CornerRadius::same(3), t.col));
            }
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
        Block::Spread => "Spread",
    }
}

fn tone_card(ui: &mut Ui, v: &View, out: &mut Vec<Action>) {
    let t = v.t;
    card(ui, t, |ui| {
        ui.horizontal(|ui| {
            crate::widgets::card_fold(ui, t, "Tone", true);
            let name = v.rig.tone.clone().unwrap_or_else(|| "unsaved tone".into());
            ui.label(RichText::new(name).font(fonts::ui(12.0)).color(t.dim));
        });
        if crate::widgets::folded(ui) {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            let m = v.rig.monitor;
            if widgets::toggle(ui, t, "Monitoring", m, t.ok).on_hover_text("Hear the guitar through the tone (M)").clicked() {
                out.push(Action::Run(Command::SetMonitor { on: Some(!m), db: None }));
            }
            if widgets::fl_button(ui, t, "Edit the tone", None, crate::fl::Face::Up, 26.0).on_hover_text("Open the Sound tab").clicked() {
                out.push(Action::ToTone);
            }
        });
        // The chain: a step per block, lit while it is on.
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
            // The steps share the card's width.
            let n = SIGNAL_ORDER.len() as f32;
            let step_w = ((ui.available_width() - 3.0 * (n - 1.0)) / n).floor().clamp(34.0, 120.0);
            for b in SIGNAL_ORDER.iter().copied() {
                let on = b.is_on(v.tone);
                let face = if on { crate::fl::Face::Lit } else { crate::fl::Face::Step };
                let (r, _) = ui.allocate_exact_size(Vec2::new(step_w, 36.0), egui::Sense::hover());
                let p = ui.painter();
                crate::fl::button(p, t, r, 3.0, face, false);
                crate::fl::led(p, t, egui::pos2(r.center().x, r.top() + 10.0), t.ok, on);
                p.text(egui::pos2(r.center().x, r.bottom() - 10.0), egui::Align2::CENTER_CENTER, block_label(b), if on { fonts::bold(11.0) } else { fonts::ui(11.0) }, crate::fl::ink(t, face));
            }
        });
        note(ui, t, "Each take keeps the clean guitar (DI). It plays through its track's tone, so changing that tone later changes every take on the track.");
    });
}

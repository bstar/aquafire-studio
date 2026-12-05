//! A keyboard track's cards in the inspector (BASELINE › Keyboard tracks), under its Track
//! card: Keys (which synth and sound, its controls drawn our own way: the organ's drawbars
//! and switches, the synth's knobs by panel section, and a keyboard to play it) and Notes.

use crate::fonts;
use crate::theme::{self, Theme};
use crate::tone::{dim, knob};
use crate::widgets::{self, badge, card};
use aquafire_studio_engine::Command;
use aquafire_studio_engine::instrument::Status;
use aquafire_studio_model::{KeysSynth, Track};
use aquafire_studio_plugins::keys;
use eframe::egui::{self, Align2, Color32, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

pub struct View<'a> {
    pub t: &'a Theme,
    pub track: &'a Track,
    pub color: Color32,
    pub synth: KeysSynth,
    /// The sound's id ([`keys::Sound::id`]).
    pub sound: &'a str,
    /// The controls the song sets on top of the sound.
    pub set: &'a BTreeMap<String, f32>,
    pub status: Option<Status>,
    pub error: String,
    /// How lit each key is, 1 just played … 0 dark.
    pub lit: &'a dyn Fn(u8) -> f32,
    pub window_open: bool,
    pub midi_files: &'a [PathBuf],
    pub midi_ports: &'a [String],
    pub armed: bool,
    pub recording: bool,
    /// Notes played so far in the take being recorded.
    pub captured: usize,
    /// The note editor is open on this track.
    pub notes_open: bool,
    /// The album folder, where keyboard presets are saved.
    pub album: &'a std::path::Path,
}

#[derive(Default)]
pub struct State {
    pub track: Option<u32>,
    pub search: String,
    /// The sounds' folder shown ("" = all).
    pub group: String,
    /// The synth's panel section shown.
    pub section: usize,
    /// The lowest C of the keyboard on screen (MIDI note).
    pub low: u8,
    /// The key the mouse holds down.
    pub held: Option<u8>,
    pub browse: bool,
    pub show_files: bool,
    pub confirm_clear: Option<Instant>,
    /// The album's saved keyboard presets, read again every few seconds and after a save.
    presets: Vec<aquafire_studio_model::KeysPreset>,
    scanned: Option<Instant>,
    pub profiles: crate::profiles::State,
    /// The controls' values, worked out once per sound and setting.
    values: Option<(KeysSynth, String, BTreeMap<String, f32>, Vec<f32>)>,
}

pub enum Action {
    Run(Command),
    /// A key down (velocity 1–127) or up (0).
    Key(u8, u8),
    /// Open the note editor on this track, or close it.
    Edit(Option<u32>),
    OpenWindow,
    CloseWindow,
}

/// A drawbar's cap colour, as on the organ: brown for the sub and fifth, white for the
/// octaves, black for the rest.
fn bar_color(i: usize) -> Color32 {
    match i {
        0 | 1 => Color32::from_rgb(0x8a, 0x4b, 0x2a),
        2 | 3 | 5 | 8 => Color32::from_rgb(0xec, 0xe6, 0xd6),
        _ => Color32::from_rgb(0x1c, 0x1c, 0x20),
    }
}

/// One drawbar: pulled out (down) 0–8. Returns the new value while it is dragged.
fn drawbar(ui: &mut Ui, t: &Theme, i: usize, label: &str, v: f32) -> Option<f32> {
    const W: f32 = 44.0;
    const TRAVEL: f32 = 128.0;
    const CAP: f32 = 34.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(W, TRAVEL + CAP + 26.0), Sense::click_and_drag());
    let resp = resp.on_hover_cursor(egui::CursorIcon::ResizeVertical).on_hover_text(format!("{label} · drag down to pull it out (8 is all the way), up to push it in"));
    let top = rect.top() + 4.0;
    let mut out = None;
    if (resp.dragged() || resp.clicked())
        && let Some(p) = resp.interact_pointer_pos()
    {
        let nv = (((p.y - top - CAP / 2.0) / TRAVEL) * 8.0).round().clamp(0.0, 8.0);
        if nv != v {
            out = Some(nv);
        }
    }
    let shown = out.unwrap_or(v);
    let p = ui.painter();
    let x = rect.center().x;
    // The slot it slides in, then the bar with its numbers, then the cap.
    crate::fl::well_at(p, t, Rect::from_min_max(Pos2::new(x - 5.0, top), Pos2::new(x + 5.0, top + TRAVEL + CAP)));
    let y = top + shown / 8.0 * TRAVEL;
    let stem = Rect::from_min_max(Pos2::new(x - 9.0, top), Pos2::new(x + 9.0, y + 4.0));
    p.rect_filled(stem, CornerRadius::same(2), theme::mix(t.raised, t.bright, 0.35));
    for n in 1..=shown as usize {
        let ny = y - (shown - n as f32 + 0.5) / 8.0 * TRAVEL;
        if ny > top + 5.0 {
            p.text(Pos2::new(x, ny), Align2::CENTER_CENTER, n.to_string(), fonts::mono(9.0), t.bg);
        }
    }
    let cap = Rect::from_min_size(Pos2::new(x - W / 2.0 + 5.0, y), Vec2::new(W - 10.0, CAP));
    let c = bar_color(i);
    p.rect_filled(cap, CornerRadius::same(5), c);
    p.rect_stroke(cap, CornerRadius::same(5), Stroke::new(1.0, if resp.hovered() || resp.dragged() { t.accent } else { t.line }), egui::StrokeKind::Inside);
    p.text(cap.center(), Align2::CENTER_CENTER, format!("{shown:.0}"), fonts::mono_medium(14.0), if matches!(i, 2 | 3 | 5 | 8) { Color32::from_rgb(0x1c, 0x1c, 0x20) } else { Color32::from_rgb(0xec, 0xe6, 0xd6) });
    p.text(Pos2::new(x, rect.bottom() - 9.0), Align2::CENTER_CENTER, label, fonts::ui(12.0), t.dim);
    out
}

/// A keyboard of `octaves` from `low` (a C). Returns the key pressed or let go.
fn keyboard(ui: &mut Ui, t: &Theme, low: u8, octaves: usize, held: &mut Option<u8>, lit: &dyn Fn(u8) -> f32, color: Color32) -> Option<(u8, u8)> {
    const H: f32 = 124.0;
    let whites = octaves * 7 + 1;
    let w = (ui.available_width() / whites as f32).floor().clamp(14.0, 44.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w * whites as f32, H), Sense::click_and_drag());
    const STEPS: [u8; 7] = [0, 2, 4, 5, 7, 9, 11];
    let white_rect = |i: usize| Rect::from_min_size(Pos2::new(rect.left() + i as f32 * w, rect.top()), Vec2::new(w - 1.0, H));
    let white_key = |i: usize| low as usize + (i / 7) * 12 + STEPS[i % 7] as usize;
    // Black keys sit over the gap after white keys C D F G A.
    let blacks: Vec<(Rect, usize)> = (0..whites - 1).filter(|i| matches!(i % 7, 0 | 1 | 3 | 4 | 5)).map(|i| (Rect::from_min_size(Pos2::new(rect.left() + (i + 1) as f32 * w - w * 0.3, rect.top()), Vec2::new(w * 0.6, H * 0.62)), white_key(i) + 1)).collect();
    let at = |p: Pos2| -> Option<(u8, u8)> {
        if !rect.contains(p) {
            return None;
        }
        // Lower on a key plays it harder.
        let (r, key) = blacks.iter().find(|(r, _)| r.contains(p)).copied().unwrap_or_else(|| {
            let i = (((p.x - rect.left()) / w) as usize).min(whites - 1);
            (white_rect(i), white_key(i))
        });
        (key <= 127).then(|| (key as u8, (40.0 + 87.0 * ((p.y - r.top()) / r.height()).clamp(0.0, 1.0)) as u8))
    };
    let mut out = None;
    let down = resp.is_pointer_button_down_on().then(|| resp.interact_pointer_pos()).flatten().and_then(at);
    match (down, *held) {
        (Some((k, vel)), None) => {
            *held = Some(k);
            out = Some((k, vel));
        }
        // Sliding to another key lets go of the one before; that key sounds on the next frame.
        (Some((k, _)), Some(h)) if k != h => {
            *held = None;
            out = Some((h, 0));
            ui.ctx().request_repaint();
        }
        (None, Some(h)) => {
            *held = None;
            out = Some((h, 0));
        }
        _ => {}
    }
    let p = ui.painter();
    for i in 0..whites {
        let key = white_key(i);
        let r = white_rect(i);
        let glow = if key <= 127 { lit(key as u8).max(if *held == Some(key as u8) { 1.0 } else { 0.0 }) } else { 0.0 };
        p.rect_filled(r, CornerRadius { nw: 0, ne: 0, sw: 3, se: 3 }, theme::mix(t.cream, color, glow * 0.8));
        if i % 7 == 0 {
            p.text(Pos2::new(r.center().x, r.bottom() - 10.0), Align2::CENTER_CENTER, format!("C{}", key as i32 / 12 - 1), fonts::mono(9.0), t.bg);
        }
    }
    for (r, key) in &blacks {
        let glow = if *key <= 127 { lit(*key as u8).max(if *held == Some(*key as u8) { 1.0 } else { 0.0 }) } else { 0.0 };
        p.rect_filled(*r, CornerRadius { nw: 0, ne: 0, sw: 2, se: 2 }, theme::mix(t.bg, color, glow * 0.85));
        p.rect_stroke(*r, CornerRadius { nw: 0, ne: 0, sw: 2, se: 2 }, Stroke::new(1.0, t.line), egui::StrokeKind::Inside);
    }
    out
}

fn name_of(tr: &Track) -> String {
    tr.name.clone()
}

fn file_label(p: &std::path::Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `sound`: the Sound tab's card (Keys); otherwise the Arrange tab's (Notes).
pub fn card_ui(ui: &mut Ui, v: &View, st: &mut State, in_sound: bool) -> Vec<Action> {
    let t = v.t;
    let tr = v.track;
    if st.track != Some(tr.id) {
        *st = State { track: Some(tr.id), low: 36, ..State::default() };
    }
    let mut out = Vec::new();
    let name = tr.name.clone();
    let k = v.synth;
    let all = keys::sounds(k);
    let knobs = keys::knobs(k);
    let sound = all.iter().find(|s| s.id == v.sound);
    let set = |id: &str, val: f32| Action::Run(Command::SetKeys { track: name.clone(), synth: None, sound: None, set: Some(BTreeMap::from([(id.to_string(), val)])), reset: false });
    if st.values.as_ref().is_none_or(|(a, b, c, _)| *a != k || b != v.sound || c != v.set) {
        st.values = Some((k, v.sound.to_string(), v.set.clone(), keys::values(k, v.sound, v.set).unwrap_or_else(|_| knobs.iter().map(|x| x.default).collect())));
    }
    let values: Vec<f32> = st.values.as_ref().map(|x| x.3.clone()).unwrap_or_default();
    let val = |i: usize| values.get(i).copied().unwrap_or(0.0);

    if in_sound {
        card(ui, t, |ui| {
            ui.horizontal(|ui| {
                widgets::card_fold(ui, t, "Keys", true);
                ui.label(RichText::new(sound.map_or(v.sound, |s| s.name.as_str())).font(fonts::ui(12.0)).color(t.dim));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    match v.status {
                        Some(Status::Loading) => badge(ui, "LOADING", t.raised, t.orange),
                        Some(Status::Failed) => badge(ui, "FAILED", t.raised, t.rec),
                        Some(Status::Ready) => {}
                        None => badge(ui, "NOT LOADED", t.raised, t.dim),
                    }
                    badge(ui, &k.label().to_uppercase(), t.raised, t.dim);
                });
            });
            if widgets::folded(ui) {
                return;
            }
            if v.status == Some(Status::Failed) {
                ui.label(RichText::new(&v.error).font(fonts::ui(12.0)).color(t.rec));
            }
            // Which keyboard.
            ui.horizontal_wrapped(|ui| {
                for s in KeysSynth::ALL {
                    let on = s == k;
                    let tip = match s {
                        KeysSynth::Organ => "A tonewheel organ through a rotary speaker",
                        KeysSynth::Obxf => "An analogue polysynth: brass, pads, strings",
                        KeysSynth::Surge => "A big hybrid synth with thousands of sounds; its Moog-style ones are in the \"Moog style\" folder",
                        KeysSynth::Odin => "A 24-voice synth with ladder filters: fat basses and leads",
                        KeysSynth::Vitrum => "Singing glass: a rubbed-rim tone that swells on its own, with tube, tape and width",
                    };
                    if widgets::fl_button(ui, t, s.label(), Some(on), if on { crate::fl::Face::On } else { crate::fl::Face::Up }, 26.0).on_hover_text(tip).clicked() && !on {
                        out.push(Action::Run(Command::SetKeys { track: name.clone(), synth: Some(s.id().into()), sound: None, set: None, reset: false }));
                    }
                }
                if !v.set.is_empty() && widgets::fl_button(ui, t, "Back to the sound's own", None, crate::fl::Face::Up, 26.0).on_hover_text(format!("{} control{} moved since the sound was picked", v.set.len(), if v.set.len() == 1 { "" } else { "s" })).clicked() {
                    out.push(Action::Run(Command::SetKeys { track: name.clone(), synth: None, sound: None, set: None, reset: true }));
                }
            });
            ui.add_space(6.0);

            // Saved presets: this track's synth, sound and controls under a name, for any song.
            if !knobs.is_empty() {
                if st.scanned.is_none_or(|at| at.elapsed().as_secs() >= 5) {
                    st.presets = aquafire_studio_model::KeysPreset::list(v.album);
                    st.scanned = Some(Instant::now());
                }
                let names: Vec<String> = st.presets.iter().map(|p| p.name.clone()).collect();
                let current = tr.midi.as_ref().and_then(|m| m.profile.as_deref());
                let saved = current.and_then(|c| st.presets.iter().find(|p| p.name.eq_ignore_ascii_case(c)));
                let changed = current.is_some() && saved.is_none_or(|p| p.synth != k || p.sound != v.sound || &p.set != v.set);
                let mut asked = None;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    ui.label(RichText::new("PRESET").font(fonts::ui(11.0)).color(t.dim)).on_hover_text("This keyboard as it is set now, saved under a name. Every song of the album can open it.");
                    let bar = crate::profiles::Bar { t, what: "keyboard preset", current, list: &names, changed, autosaved: false, can_new: false, overwrites: true, width: 240.0 };
                    ui.vertical(|ui| asked = crate::profiles::bar(ui, &mut st.profiles, "keys", &bar));
                });
                if let Some(a) = asked {
                    st.scanned = None;
                    let now = current.unwrap_or_default().to_string();
                    match a {
                        crate::profiles::Act::Pick(name) => out.push(Action::Run(Command::OpenKeysPreset { track: name_of(tr), name })),
                        crate::profiles::Act::Save => out.push(Action::Run(Command::SaveKeysPreset { track: name_of(tr), name: now })),
                        crate::profiles::Act::SaveAs(name) | crate::profiles::Act::New(name) => out.push(Action::Run(Command::SaveKeysPreset { track: name_of(tr), name })),
                        crate::profiles::Act::Rename(to) => {
                            out.push(Action::Run(Command::SaveKeysPreset { track: name_of(tr), name: to.clone() }));
                            if !now.is_empty() && !now.eq_ignore_ascii_case(&to) {
                                out.push(Action::Run(Command::DeleteKeysPreset { name: now }));
                            }
                        }
                    }
                }
                ui.add_space(6.0);
            }

            // The sound, and the list to pick another from.
            ui.horizontal(|ui| {
                let i = all.iter().position(|s| s.id == v.sound);
                let step = |d: i64| i.map(|i| (i as i64 + d).rem_euclid(all.len().max(1) as i64) as usize).or(Some(0)).and_then(|j| all.get(j));
                if widgets::fl_button(ui, t, "◀", None, crate::fl::Face::Up, 26.0).on_hover_text("The sound before").clicked()
                    && let Some(s) = step(-1)
                {
                    out.push(Action::Run(Command::SetKeys { track: name.clone(), synth: None, sound: Some(s.id.clone()), set: None, reset: false }));
                }
                if widgets::fl_button(ui, t, "▶", None, crate::fl::Face::Up, 26.0).on_hover_text("The next sound").clicked()
                    && let Some(s) = step(1)
                {
                    out.push(Action::Run(Command::SetKeys { track: name.clone(), synth: None, sound: Some(s.id.clone()), set: None, reset: false }));
                }
                if widgets::fl_button(ui, t, &format!("Sounds ({})", all.len()), None, if st.browse { crate::fl::Face::On } else { crate::fl::Face::Up }, 26.0).clicked() {
                    st.browse = !st.browse;
                }
                ui.label(RichText::new(sound.map_or(String::new(), |s| if s.group.is_empty() { s.name.clone() } else { format!("{} · {}", s.group, s.name) })).font(fonts::ui(13.0)).color(t.bright));
            });
            if st.browse {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut st.search).hint_text("Find a sound").desired_width(220.0));
                    let mut groups: Vec<&str> = all.iter().map(|s| s.group.as_str()).filter(|g| !g.is_empty()).collect();
                    groups.dedup();
                    groups.sort_unstable();
                    groups.dedup();
                    if !groups.is_empty() {
                        egui::ComboBox::from_id_salt("keys_group").selected_text(if st.group.is_empty() { "Every folder" } else { st.group.as_str() }).width(260.0).show_ui(ui, |ui| {
                            ui.selectable_value(&mut st.group, String::new(), "Every folder");
                            for g in groups {
                                ui.selectable_value(&mut st.group, g.to_string(), g);
                            }
                        });
                    }
                });
                let q = st.search.trim().to_lowercase();
                let rows: Vec<&keys::Sound> = all.iter().filter(|s| (st.group.is_empty() || s.group == st.group) && (q.is_empty() || s.id.to_lowercase().contains(&q))).collect();
                if rows.is_empty() {
                    dim(ui, t, "No sound like that.");
                }
                egui::ScrollArea::vertical().id_salt("keys_sounds").max_height(264.0).auto_shrink([false, true]).show_rows(ui, 22.0, rows.len(), |ui, range| {
                    for s in &rows[range] {
                        let on = s.id == v.sound;
                        let label = if s.group.is_empty() || !st.group.is_empty() { s.name.clone() } else { format!("{}  ·  {}", s.name, s.group) };
                        if widgets::menu_item(ui, t, on, label).clicked() && !on {
                            out.push(Action::Run(Command::SetKeys { track: name.clone(), synth: None, sound: Some(s.id.clone()), set: None, reset: false }));
                        }
                    }
                });
            }
            ui.add_space(8.0);

            // The controls, drawn our own way.
            match k {
                KeysSynth::Organ => {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for (i, kn) in knobs.iter().enumerate().filter(|(_, kn)| kn.is_drawbar()) {
                            if let Some(nv) = drawbar(ui, t, i, &kn.name, val(i)) {
                                out.push(set(&kn.id, nv));
                            }
                        }
                    });
                    ui.add_space(6.0);
                    let mut group = "";
                    for (i, kn) in knobs.iter().enumerate().filter(|(_, kn)| !kn.positions.is_empty()) {
                        if kn.group != group {
                            group = &kn.group;
                        }
                        ui.horizontal(|ui| {
                            ui.add_sized([150.0, 26.0], egui::Label::new(RichText::new(if kn.name == kn.group { kn.name.clone() } else { format!("{} · {}", kn.group, kn.name) }).font(fonts::ui(12.0)).color(t.dim)).halign(egui::Align::LEFT));
                            let items: Vec<&str> = kn.positions.iter().map(String::as_str).collect();
                            if let Some(p) = widgets::segmented(ui, t, &items, val(i).round() as usize, 26.0, false)
                                && p as f32 != val(i)
                            {
                                out.push(set(&kn.id, p as f32));
                            }
                        });
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        for (i, kn) in knobs.iter().enumerate().filter(|(_, kn)| kn.positions.is_empty() && !kn.is_drawbar()) {
                            if let Some(nv) = knob(ui, t, &kn.name, val(i), 0.0, kn.max, kn.default, &format!("{:.0}%", val(i) / kn.max * 100.0), v.color) {
                                out.push(set(&kn.id, nv));
                            }
                        }
                    });
                }
                _ if knobs.is_empty() => {
                    dim(ui, t, &format!("{}'s controls are in its own window; the sound you leave it on is the one in the list above.", k.label()));
                }
                _ => {
                    let mut sections: Vec<&str> = Vec::new();
                    for kn in knobs {
                        if !sections.contains(&kn.group.as_str()) {
                            sections.push(&kn.group);
                        }
                    }
                    st.section = st.section.min(sections.len() - 1);
                    ui.horizontal_wrapped(|ui| {
                        for (i, s) in sections.iter().enumerate() {
                            let on = i == st.section;
                            let moved = knobs.iter().any(|kn| kn.group == *s && v.set.contains_key(&kn.id));
                            if widgets::fl_button(ui, t, s, moved.then_some(true), if on { crate::fl::Face::On } else { crate::fl::Face::Up }, 26.0).clicked() {
                                st.section = i;
                            }
                        }
                    });
                    let section = sections[st.section];
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        for (i, kn) in knobs.iter().enumerate().filter(|(_, kn)| kn.group == section) {
                            let label: String = kn.name.chars().take(14).collect();
                            if let Some(nv) = knob(ui, t, &label, val(i), 0.0, kn.max, kn.default, &format!("{:.0}%", val(i) / kn.max * 100.0), if v.set.contains_key(&kn.id) { t.orange } else { v.color }) {
                                out.push(set(&kn.id, nv));
                            }
                        }
                    });
                }
            }
            if k != KeysSynth::Organ && k != KeysSynth::Vitrum {
                ui.horizontal_wrapped(|ui| {
                    if v.window_open {
                        if widgets::fl_button(ui, t, &format!("Close {}'s window", k.label()), None, crate::fl::Face::On, 26.0).clicked() {
                            out.push(Action::CloseWindow);
                        }
                    } else if widgets::fl_button(ui, t, &format!("{}'s window", k.label()), None, if v.status == Some(Status::Ready) { crate::fl::Face::Up } else { crate::fl::Face::Off }, 26.0).on_hover_text("The synth's own panel. What is changed there is heard, but only the sound and the controls set here are kept with the song.").clicked() && v.status == Some(Status::Ready) {
                        out.push(Action::OpenWindow);
                    }
                });
            }
            ui.add_space(8.0);

            // A keyboard to play it.
            ui.horizontal(|ui| {
                if widgets::fl_button(ui, t, "Octave −", None, if st.low >= 12 { crate::fl::Face::Up } else { crate::fl::Face::Off }, 24.0).clicked() && st.low >= 12 {
                    st.low -= 12;
                }
                if widgets::fl_button(ui, t, "Octave +", None, if st.low <= 72 { crate::fl::Face::Up } else { crate::fl::Face::Off }, 24.0).clicked() && st.low <= 72 {
                    st.low += 12;
                }
                dim(ui, t, "Click a key to hear it: lower on the key is harder.");
            });
            if let Some((key, vel)) = keyboard(ui, t, st.low, 4, &mut st.held, v.lit, v.color) {
                out.push(Action::Key(key, vel));
            }
            ui.add_space(4.0);
            let credit = keys::sound_credit(k, v.sound);
            dim(ui, t, &if credit.is_empty() { keys::credit(k).to_string() } else { format!("{} {credit}", keys::credit(k)) });
        });
        ui.add_space(crate::CARD_GAP);
    }

    // Notes: the part it plays.
    let n = tr.notes().len();
    if !in_sound {
        card(ui, t, |ui| {
            ui.horizontal(|ui| {
                widgets::card_fold(ui, t, "Notes", true);
                ui.label(RichText::new(format!("{n} note{}", if n == 1 { "" } else { "s" })).font(fonts::ui(12.0)).color(t.dim));
                if v.recording {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        badge(ui, "RECORDING", t.rec, t.ink);
                        ui.label(RichText::new(format!("{} note{} played in", v.captured, if v.captured == 1 { "" } else { "s" })).font(fonts::ui(12.0)).color(t.rec));
                    });
                }
            });
            if widgets::folded(ui) {
                return;
            }
            ui.horizontal_wrapped(|ui| {
                if v.notes_open {
                    if widgets::fl_button(ui, t, "Close the editor", None, crate::fl::Face::On, 26.0).clicked() {
                        out.push(Action::Edit(None));
                    }
                } else if widgets::fl_button(ui, t, "Edit the notes", None, crate::fl::Face::Up, 26.0).on_hover_text("E · every note on a grid over the whole song area, a column per key: add, move, remove, set how long and how hard, quantize").clicked() {
                    out.push(Action::Edit(Some(tr.id)));
                }
                if widgets::fl_button(ui, t, &format!("Read in a MIDI file ({})", v.midi_files.len()), None, if st.show_files { crate::fl::Face::On } else { crate::fl::Face::Up }, 26.0).clicked() {
                    st.show_files = !st.show_files;
                }
                if n > 0 {
                    ui.menu_button(RichText::new("Quantize ▾").font(fonts::semi(13.0)).color(t.bright), |ui| {
                        ui.set_min_width(260.0);
                        ui.label(RichText::new("Every note of the track onto the grid. Undo puts them back.").font(fonts::ui(12.0)).color(t.dim));
                        for grid in ["1/4", "1/8", "1/16", "1/32", "1/8T", "1/16T"] {
                            ui.horizontal(|ui| {
                                if widgets::pill_small(ui, t, &format!("To {grid}")).on_hover_text("Each note moves onto the nearest step and is held a whole number of steps: exactly in time").clicked() {
                                    out.push(Action::Run(Command::Quantize { track: name.clone(), grid: Some(grid.into()), strength: None, lengths: Some(true), from_bar: None, to_bar: None }));
                                    ui.close();
                                }
                                if widgets::pill_small(ui, t, "half way").on_hover_text("Each note goes half the way to its step: tighter, still played by hand").clicked() {
                                    out.push(Action::Run(Command::Quantize { track: name.clone(), grid: Some(grid.into()), strength: Some(0.5), lengths: None, from_bar: None, to_bar: None }));
                                    ui.close();
                                }
                            });
                        }
                        ui.label(RichText::new("One passage only: Edit the notes, select its bars, Grid ▾.").font(fonts::ui(12.0)).color(t.dim));
                    });
                    let armed = st.confirm_clear.is_some_and(|at| at.elapsed().as_secs_f32() < 4.0);
                    if widgets::fl_button(ui, t, if armed { "Click again to clear all notes" } else { "Clear notes" }, None, if armed { crate::fl::Face::Tint(t.rec) } else { crate::fl::Face::Up }, 26.0).clicked() {
                        if armed {
                            st.confirm_clear = None;
                            out.push(Action::Run(Command::ClearNotes { track: name.clone(), from_bar: None, to_bar: None }));
                        } else {
                            st.confirm_clear = Some(Instant::now());
                        }
                    }
                    if armed {
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
                    }
                }
            });
            if st.show_files {
                if v.midi_files.is_empty() {
                    dim(ui, t, "No .mid files in the song folder, the album's midi folder or Downloads.");
                }
                for f in v.midi_files {
                    ui.horizontal(|ui| {
                        if widgets::pill_small(ui, t, "Read in").on_hover_text("Its notes from bar 1 on the song's beat grid, each held as long as the file holds it, replacing the notes there").clicked() {
                            out.push(Action::Run(Command::ImportMidi { track: name.clone(), path: f.to_string_lossy().into_owned(), at_bar: None, replace: None }));
                            st.show_files = false;
                        }
                        ui.add(egui::Label::new(RichText::new(file_label(f)).font(fonts::mono(11.0)).color(t.text)).truncate()).on_hover_text(f.display().to_string());
                    });
                }
            }
            let playing_in = if v.midi_ports.is_empty() {
                "No MIDI keyboard connected (it plays in as soon as one is).".to_string()
            } else {
                format!("Playing in: {}.", v.midi_ports.iter().map(|p| p.rsplit(':').next().unwrap_or(p).trim().to_string()).collect::<Vec<_>>().join(", "))
            };
            dim(ui, t, &if v.armed { playing_in } else { format!("{playing_in} Arm the track and press Record to record what you play.") });
        });
    }
    out
}

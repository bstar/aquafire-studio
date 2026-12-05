//! The inspector's Track card (BASELINE › Inspector › Track card): what is known about the
//! track picked in the lane headers, and what can be done to it.

use crate::fonts;
use crate::theme::Theme;
use crate::tone::{caps, dim, toggle_chip};
use crate::widgets::{self, badge, card};
use eframe::egui::{self, RichText, Ui, Vec2};
use aquafire_studio_engine::Command;
use aquafire_studio_model::{Group, Role, Song, Source, Track};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Instant;

/// What the card remembers while one track is shown.
#[derive(Default)]
pub struct State {
    pub track: Option<u32>,
    pub rename: String,
    pub merge_with: BTreeSet<u32>,
    pub merge_name: String,
    pub keep_originals: bool,
    pub confirm_delete: Option<Instant>,
    /// The Group and Merge rows are showing under the buttons.
    pub show_group: bool,
    pub show_merge: bool,
}

impl State {
    /// Starts fresh when another track is picked.
    pub fn follow(&mut self, tr: &Track) {
        if self.track != Some(tr.id) {
            *self = State { track: Some(tr.id), rename: tr.name.clone(), merge_name: format!("{} mix", tr.name), ..State::default() };
        }
    }
}

/// The track's audio file, if the engine could say.
pub struct FileInfo {
    pub seconds: f64,
    pub channels: usize,
    pub sample_rate: u32,
}

pub struct View<'a> {
    pub t: &'a Theme,
    pub song: &'a Song,
    pub track: &'a Track,
    pub color: egui::Color32,
    pub file: Option<FileInfo>,
    /// Waveform peaks of the file (0–1), for its peak level.
    pub peaks: Option<&'a [f32]>,
    pub armed: bool,
    pub song_dir: Option<&'a std::path::Path>,
    /// Where the Mix-mode bounce settings send a bounce, and in what format.
    pub bounce_to: Option<String>,
    pub bouncing: bool,
    /// The Tab view is showing this track.
    pub tab_open: bool,
}

pub enum Action {
    Run(Command),
    /// Slow commands (merging renders audio).
    RunSlow(Command, &'static str),
    Close,
    Bounce(u32),
    Open(PathBuf),
    /// Show this group's card (or, from the Group card, this track's).
    ShowGroup(u32),
    ShowTrack(u32),
    /// Open (Some) or close the Tab view on this track.
    Tab(Option<u32>),
}

/// What a [`Command::SetGroup`] changes.
#[derive(Default)]
struct GroupChange {
    name: Option<String>,
    db: Option<f32>,
    pan: Option<f32>,
    mute: Option<bool>,
    solo: Option<bool>,
    folded: Option<bool>,
}

fn set_group(g: &Group, c: GroupChange) -> Command {
    Command::SetGroup { group: g.name.clone(), name: c.name, db: c.db, pan: c.pan, mute: c.mute, solo: c.solo, folded: c.folded }
}

fn role_name(r: Role) -> &'static str {
    match r {
        Role::Drums => "drums",
        Role::Bass => "bass",
        Role::Guitar => "guitar",
        Role::Keys => "keys",
        Role::Synth => "synth",
        Role::LeadVocal => "lead vocal",
        Role::BackingVocal => "backing vocal",
        Role::Percussion => "percussion",
        Role::Strings => "strings",
        Role::Other => "other",
    }
}

fn mmss(s: f64) -> String {
    let s = s.max(0.0);
    format!("{}:{:04.1}", (s / 60.0) as u32, s % 60.0)
}

pub fn card_ui(ui: &mut Ui, v: &View, st: &mut State) -> Vec<Action> {
    use crate::fl::Face;
    let t = v.t;
    let tr = v.track;
    st.follow(tr);
    let mut out = Vec::new();
    let name = tr.name.clone();
    let btn = |ui: &mut Ui, text: &str, on: bool| widgets::fl_button(ui, t, text, None, if on { Face::On } else { Face::Up }, 24.0);
    card(ui, t, |ui| {
        // Title: colour, name, what it is, close.
        ui.horizontal(|ui| {
            // Folded (as it starts) it is one line: what is picked and its switches. Open, the rarer jobs.
            crate::widgets::card_fold(ui, t, "Track", false);
            let (r, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), egui::Sense::hover());
            ui.painter().rect_filled(r, egui::CornerRadius::same(2), v.color);
            ui.label(RichText::new(&tr.name).font(fonts::bold(13.0)).color(t.bright));
            ui.label(RichText::new(format!("{} · {}", role_name(tr.role), if tr.is_midi() { "notes" } else if tr.source == Source::Stem { "stem" } else { "recorded" })).font(fonts::ui(12.0)).color(t.dim));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::pill_small(ui, t, "✕").on_hover_text("Close (Esc)").clicked() {
                    out.push(Action::Close);
                }
                ui.spacing_mut().item_spacing.x = 3.0;
                if widgets::fl_button(ui, t, "Arm", None, if v.armed { Face::Tint(t.rec) } else { Face::Up }, 16.0).on_hover_text("Record onto this track").clicked() {
                    out.push(Action::Run(Command::Arm { track: if v.armed { None } else { Some(name.clone()) } }));
                }
                if widgets::fl_button(ui, t, "Solo", None, if tr.solo { Face::Tint(t.ok) } else { Face::Up }, 16.0).clicked() {
                    out.push(Action::Run(Command::SetSolo { track: name.clone(), on: !tr.solo }));
                }
                if widgets::fl_button(ui, t, "Mute", None, if tr.mute { Face::Tint(t.orange) } else { Face::Up }, 16.0).clicked() {
                    out.push(Action::Run(Command::SetMute { track: name.clone(), on: !tr.mute }));
                }
            });
        });
        if crate::widgets::folded(ui) {
            return;
        }

        // One row: the name (level and pan are in the Mix tab).
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let r = ui.add(egui::TextEdit::singleline(&mut st.rename).desired_width(200.0)).on_hover_text("The track's name: type and press Enter");
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let changed = st.rename.trim() != tr.name && !st.rename.trim().is_empty();
            if (enter || (changed && btn(ui, "Rename", false).clicked())) && changed {
                out.push(Action::Run(Command::RenameTrack { track: name.clone(), name: st.rename.trim().to_string() }));
            }
            ui.add_space(8.0);
            if tr.role == aquafire_studio_model::Role::Guitar && !tr.is_midi() && btn(ui, if tr.tab.is_some() { "Tab" } else { "Tab (none yet)" }, v.tab_open).clicked() {
                out.push(Action::Tab(if v.tab_open { None } else { Some(tr.id) }));
            }
        });

        // One line: what is on it.
        let mut bits: Vec<String> = Vec::new();
        if let Some(f) = &v.file {
            let ch = match f.channels {
                1 => "mono".to_string(),
                2 => "stereo".to_string(),
                n => format!("{n} ch"),
            };
            bits.push(format!("{} · {} kHz {ch}", mmss(f.seconds), format!("{:.1}", f.sample_rate as f64 / 1000.0).trim_end_matches(".0")));
            if let Some(p) = v.peaks.map(|p| p.iter().fold(0.0f32, |m, x| m.max(x.abs()))).filter(|p| *p > 1e-6) {
                bits.push(format!("peak {:.1} dBFS", 20.0 * p.log10()).replace('-', "−"));
            }
        }
        if tr.is_midi() {
            let n = tr.notes().len();
            bits.push(format!("{n} {}{}", if tr.is_keys() { "note" } else { "hit" }, if n == 1 { "" } else { "s" }));
        } else {
            let clips = tr.clips();
            let muted = clips.iter().filter(|c| c.mute).count();
            let heard: f64 = clips.iter().filter(|c| !c.mute).map(|c| c.len_s).sum();
            let mut line = format!("{} clip{}", clips.len(), if clips.len() == 1 { "" } else { "s" });
            if muted > 0 {
                line += &format!(" ({muted} muted)");
            }
            bits.push(line + &format!(", {} playing", mmss(heard)));
        }
        if !tr.takes.is_empty() {
            bits.push(format!("{} take{}", tr.takes.len(), if tr.takes.len() == 1 { "" } else { "s" }));
        }
        if !tr.file.as_os_str().is_empty() {
            bits.push(tr.file.display().to_string());
        }
        ui.add(egui::Label::new(RichText::new(bits.join("  ·  ")).font(fonts::mono(11.0)).color(t.dim)).truncate());

        // One row: the rarer jobs. Group and Merge open a row of their own under it.
        let group = v.song.group_of(tr);
        let others: Vec<&Track> = v.song.tracks.iter().filter(|o| o.id != tr.id).collect();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let label = group.map(|g| format!("Group: {}", g.name)).unwrap_or_else(|| "Group…".to_string());
            if btn(ui, &label, st.show_group).on_hover_text("Put it in a group or take it out. Or drag its name onto another track or a group.").clicked() {
                st.show_group = !st.show_group;
                st.show_merge = false;
            }
            if !others.is_empty() && btn(ui, "Merge…", st.show_merge).on_hover_text("Bounce this and other tracks into one new track").clicked() {
                st.show_merge = !st.show_merge;
                st.show_group = false;
            }
            let b = widgets::fl_button(ui, t, if v.bouncing { "Bouncing…" } else { "Bounce" }, None, if v.bouncing { Face::Off } else { Face::Up }, 24.0);
            if b.on_hover_text(format!("This track alone, {}", v.bounce_to.as_deref().unwrap_or("asks for a folder first (Mix mode keeps it)"))).clicked() && !v.bouncing {
                out.push(Action::Bounce(tr.id));
            }
            if !tr.file.as_os_str().is_empty()
                && let Some(dir) = v.song_dir
                && btn(ui, "Show file", false).on_hover_text("Open the folder holding the file").clicked()
            {
                out.push(Action::Open(dir.join(&tr.file).parent().map(|p| p.to_path_buf()).unwrap_or_else(|| dir.to_path_buf())));
            }
            // Delete, with a second click to confirm.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let armed_delete = st.confirm_delete.is_some_and(|at| at.elapsed().as_secs_f32() < 4.0);
                let label = if armed_delete { format!("Click again to delete {}", tr.name) } else { "Delete".to_string() };
                let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.painter().layout_no_wrap(label.clone(), fonts::bold(11.0), t.rec).size().x + 16.0, 24.0), egui::Sense::click());
                crate::fl::button(ui.painter(), t, r, 3.0, if armed_delete { Face::Tint(t.rec) } else { Face::Up }, resp.hovered());
                ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, &label, fonts::bold(11.0), if armed_delete { t.ink } else { t.rec });
                if resp.on_hover_text("Delete the track (undo brings it back)").clicked() {
                    if armed_delete {
                        st.confirm_delete = None;
                        out.push(Action::Run(Command::DeleteTrack { track: name.clone() }));
                    } else {
                        st.confirm_delete = Some(Instant::now());
                    }
                }
                if armed_delete {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
                }
            });
        });
        if st.show_group {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if let Some(g) = group {
                    if btn(ui, "Open group", false).clicked() {
                        out.push(Action::ShowGroup(g.id));
                    }
                    if btn(ui, "Take out", false).on_hover_text("Out of the group (its level and pan stop applying)").clicked() {
                        out.push(Action::Run(Command::UngroupTracks { tracks: vec![name.clone()] }));
                        st.show_group = false;
                    }
                } else {
                    for g in &v.song.groups {
                        if btn(ui, &format!("+ {}", g.name), false).clicked() {
                            out.push(Action::Run(Command::GroupTracks { tracks: vec![name.clone()], group: g.name.clone() }));
                            st.show_group = false;
                        }
                    }
                    if btn(ui, "+ New group", false).clicked() {
                        out.push(Action::Run(Command::GroupTracks { tracks: vec![name.clone()], group: v.song.new_group_name(&[tr]) }));
                        st.show_group = false;
                    }
                }
            });
        }
        if st.show_merge {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new("With").font(fonts::ui(12.0)).color(t.dim));
                for o in &others {
                    let on = st.merge_with.contains(&o.id);
                    if widgets::fl_button(ui, t, &o.name, Some(on), if on { Face::On } else { Face::Up }, 24.0).clicked() {
                        if on {
                            st.merge_with.remove(&o.id);
                        } else {
                            st.merge_with.insert(o.id);
                        }
                    }
                }
            });
            if !st.merge_with.is_empty() {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(RichText::new("Into").font(fonts::ui(12.0)).color(t.dim));
                    ui.add(egui::TextEdit::singleline(&mut st.merge_name).desired_width(200.0));
                    if widgets::fl_button(ui, t, "Keep the originals (muted)", Some(st.keep_originals), if st.keep_originals { Face::On } else { Face::Up }, 24.0).clicked() {
                        st.keep_originals = !st.keep_originals;
                    }
                    let n = st.merge_with.len() + 1;
                    if widgets::fl_button(ui, t, &format!("Merge {n}"), None, Face::Tint(t.accent), 24.0).on_hover_text("Bounces these tracks (clips, levels, pan) into one new track. Undo puts them back.").clicked() {
                        let mut tracks = vec![name.clone()];
                        tracks.extend(others.iter().filter(|o| st.merge_with.contains(&o.id)).map(|o| o.name.clone()));
                        out.push(Action::RunSlow(Command::MergeTracks { tracks, name: st.merge_name.trim().to_string(), keep_originals: st.keep_originals }, "Merging tracks…"));
                    }
                });
            }
        }
    });
    out
}

/// What the Group card remembers while one group is shown.
#[derive(Default)]
pub struct GroupState {
    pub group: Option<u32>,
    pub rename: String,
    pub merge_name: String,
    pub confirm_ungroup: Option<Instant>,
}

pub struct GroupView<'a> {
    pub t: &'a Theme,
    pub song: &'a Song,
    pub group: &'a Group,
    pub color: egui::Color32,
}

/// The inspector's Group card: a group's controls, its tracks, and what can be done to it.
/// The Sound tab's line for a track in a group: whose sound this is, and the switch that makes
/// it the group's (BASELINE › Changes › 2026-12-05: a group shares one sound).
pub fn sound_owner(ui: &mut Ui, t: &Theme, song: &Song, tr: &Track) -> Vec<Action> {
    let mut out = Vec::new();
    let Some(g) = song.group_of(tr) else { return out };
    let others: Vec<&str> = song.members(g.id).filter(|m| m.midi.is_none() && m.id != tr.id).map(|m| m.name.as_str()).collect();
    if tr.midi.is_some() || others.is_empty() {
        return out;
    }
    widgets::card(ui, t, |ui| {
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if g.shared {
                badge(ui, &format!("{} · ONE SOUND", g.name.to_uppercase()), t.accent, t.bg);
                ui.label(RichText::new(format!("Tone, tape, EQ and compressor here are the group's: a change is heard on {} too. Level and pan are each track's, in Mix.", others.join(", "))).font(fonts::ui(12.0)).color(t.text));
                if widgets::pill_small(ui, t, "Own sound").on_hover_text("Each track keeps a copy and can differ again").clicked() {
                    out.push(Action::Run(Command::ShareSound { group: g.name.clone(), on: false, from: None }));
                }
            } else {
                ui.label(RichText::new(format!("In group {}. Each track has its own sound.", g.name)).font(fonts::ui(12.0)).color(t.dim));
                if widgets::pill_small(ui, t, &format!("One sound for {}", g.name)).on_hover_text(format!("{} take this track's tone, tape, EQ and compressor, and from then on a change to one is a change to all. Level and pan stay each track's.", others.join(", "))).clicked() {
                    out.push(Action::Run(Command::ShareSound { group: g.name.clone(), on: true, from: Some(tr.name.clone()) }));
                }
            }
        });
    });
    out
}

pub fn group_card_ui(ui: &mut Ui, v: &GroupView, st: &mut GroupState) -> Vec<Action> {
    let t = v.t;
    let g = v.group;
    if st.group != Some(g.id) {
        *st = GroupState { group: Some(g.id), rename: g.name.clone(), merge_name: g.name.clone(), confirm_ungroup: None };
    }
    let mut out = Vec::new();
    let members: Vec<&Track> = v.song.members(g.id).collect();
    card(ui, t, |ui| {
        ui.horizontal(|ui| {
            crate::widgets::card_fold(ui, t, "Group", true);
            let (r, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), egui::Sense::hover());
            ui.painter().rect_stroke(r, egui::CornerRadius::same(2), egui::Stroke::new(2.0, v.color), egui::StrokeKind::Inside);
            ui.label(RichText::new(&g.name).font(fonts::bold(13.0)).color(t.bright));
            badge(ui, "GROUP", t.raised, t.dim);
            if g.mute {
                badge(ui, "MUTED", t.raised, t.orange);
            }
            if g.solo {
                badge(ui, "SOLO", t.ok, t.ink);
            }
            if g.folded {
                badge(ui, "FOLDED", t.raised, t.dim);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::pill_small(ui, t, "✕").on_hover_text("Close (Esc)").clicked() {
                    out.push(Action::Close);
                }
            });
        });
        if crate::widgets::folded(ui) {
            return;
        }
        ui.add_space(4.0);
        ui.label(RichText::new(format!("{} track{} · level {:+.1} dB · pan {}", members.len(), if members.len() == 1 { "" } else { "s" }, g.gain_db, aquafire_studio_model::pan_label(g.pan)).replace('-', "−")).font(fonts::mono(12.0)).color(t.text));
        dim(ui, t, "Its mute, solo, level and pan act on all its tracks, on top of their own.");
        if g.shared {
            dim(ui, t, "One sound: its audio tracks keep the same tone, tape, EQ and compressor. Edit it on any of them, in Sound.");
        }
        ui.add_space(8.0);

        ui.horizontal_wrapped(|ui| {
            if toggle_chip(ui, t, "Mute", g.mute) {
                out.push(Action::Run(set_group(g, GroupChange { mute: Some(!g.mute), ..Default::default() })));
            }
            if toggle_chip(ui, t, "Solo", g.solo) {
                out.push(Action::Run(set_group(g, GroupChange { solo: Some(!g.solo), ..Default::default() })));
            }
            if toggle_chip(ui, t, "Folded", g.folded) {
                out.push(Action::Run(set_group(g, GroupChange { folded: Some(!g.folded), ..Default::default() })));
            }
            if members.iter().filter(|m| m.midi.is_none()).count() > 1 && toggle_chip(ui, t, "One sound", g.shared) {
                out.push(Action::Run(Command::ShareSound { group: g.name.clone(), on: !g.shared, from: None }));
            }
            if g.gain_db != 0.0 && toggle_chip(ui, t, "Level 0 dB", false) {
                out.push(Action::Run(set_group(g, GroupChange { db: Some(0.0), ..Default::default() })));
            }
            if g.pan != 0.0 && toggle_chip(ui, t, "Centre", false) {
                out.push(Action::Run(set_group(g, GroupChange { pan: Some(0.0), ..Default::default() })));
            }
        });
        ui.add_space(10.0);

        caps(ui, "TRACKS", t.dim);
        for m in &members {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), egui::Sense::hover());
                ui.painter().rect_filled(r, egui::CornerRadius::same(3), crate::lanes::track_color(t, m));
                let l = ui.add(egui::Label::new(RichText::new(&m.name).font(fonts::semi(12.0)).color(if m.mute { t.dim } else { t.bright })).sense(egui::Sense::click()));
                if l.on_hover_text("Show this track").clicked() {
                    out.push(Action::ShowTrack(m.id));
                }
                dim(ui, t, &format!("{:+.1} dB · {}", m.gain_db, aquafire_studio_model::pan_label(m.pan)).replace('-', "−"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::pill_small(ui, t, "Take out").clicked() {
                        out.push(Action::Run(Command::UngroupTracks { tracks: vec![m.name.clone()] }));
                    }
                });
            });
        }
        let others: Vec<&Track> = v.song.tracks.iter().filter(|o| o.group_id != Some(g.id)).collect();
        if !others.is_empty() {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Add").font(fonts::ui(12.0)).color(t.dim));
                for o in others {
                    if toggle_chip(ui, t, &o.name, false) {
                        out.push(Action::Run(Command::GroupTracks { tracks: vec![o.name.clone()], group: g.name.clone() }));
                    }
                }
            });
        }
        ui.add_space(10.0);

        caps(ui, "NAME", t.dim);
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut st.rename).desired_width((ui.available_width() - 90.0).max(120.0)));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let changed = st.rename.trim() != g.name && !st.rename.trim().is_empty();
            if (enter || (changed && widgets::pill_small(ui, t, "Rename").clicked())) && changed {
                out.push(Action::Run(set_group(g, GroupChange { name: Some(st.rename.trim().to_string()), ..Default::default() })));
            }
        });
        ui.add_space(10.0);

        if members.len() >= 2 {
            caps(ui, "MERGE", t.dim);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Into").font(fonts::ui(12.0)).color(t.dim));
                ui.add(egui::TextEdit::singleline(&mut st.merge_name).desired_width((ui.available_width() - 130.0).max(100.0)));
                if widgets::pill_accent(ui, t, "Merge tracks").on_hover_text("Bounces the group's tracks (clips, levels, pan) into one new track in the group. Undo puts them back.").clicked() {
                    out.push(Action::RunSlow(Command::MergeTracks { tracks: members.iter().map(|m| m.name.clone()).collect(), name: st.merge_name.trim().to_string(), keep_originals: false }, "Merging tracks…"));
                }
            });
            ui.add_space(10.0);
        }

        let armed = st.confirm_ungroup.is_some_and(|at| at.elapsed().as_secs_f32() < 4.0);
        let label = if armed { "Click again to ungroup".to_string() } else { "Ungroup".to_string() };
        let r = widgets::danger_button(ui, t, &label, armed)
            .on_hover_text("Removes the group; its tracks stay, with their own settings");
        if r.clicked() {
            if armed {
                st.confirm_ungroup = None;
                out.push(Action::Run(Command::DeleteGroup { group: g.name.clone() }));
            } else {
                st.confirm_ungroup = Some(Instant::now());
            }
        }
        if armed {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        }
    });
    out
}

//! The inspector's Track card (BASELINE › Inspector › Track card): what is known about the
//! track picked in the lane headers, and what can be done to it.

use crate::fonts;
use crate::theme::Theme;
use crate::tone::{caps, dim, toggle_chip};
use crate::widgets::{self, badge, card};
use eframe::egui::{self, RichText, Ui, Vec2};
use starfire_engine::Command;
use starfire_model::{Role, Song, Source, Track};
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
}

pub enum Action {
    Run(Command),
    /// Slow commands (merging renders audio).
    RunSlow(Command, &'static str),
    Close,
    Bounce(u32),
    Open(PathBuf),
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
    let t = v.t;
    let tr = v.track;
    st.follow(tr);
    let mut out = Vec::new();
    let name = tr.name.clone();
    card(ui, t, |ui| {
        // Title: colour, name, what it is, close.
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::new(14.0, 14.0), egui::Sense::hover());
            ui.painter().rect_filled(r, egui::CornerRadius::same(4), v.color);
            ui.label(RichText::new(&tr.name).font(fonts::semi(18.0)).color(t.bright));
            badge(ui, if tr.source == Source::Stem { "STEM" } else { "RECORDED" }, t.raised, t.dim);
            if tr.mute {
                badge(ui, "MUTED", t.raised, t.orange);
            }
            if tr.solo {
                badge(ui, "SOLO", t.accent, t.bg);
            }
            if v.armed {
                badge(ui, "ARMED", t.raised, t.rec);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::pill_small(ui, t, "✕").on_hover_text("Close (Esc)").clicked() {
                    out.push(Action::Close);
                }
            });
        });
        ui.add_space(4.0);

        // What it is.
        let info = |ui: &mut Ui, text: String| {
            ui.label(RichText::new(text).font(fonts::mono(12.0)).color(t.text));
        };
        info(ui, format!("{} · level {:+.1} dB · pan {}", role_name(tr.role), tr.gain_db, starfire_model::pan_label(tr.pan)).replace('-', "−"));
        if let Some(f) = &v.file {
            let ch = match f.channels {
                1 => "mono".to_string(),
                2 => "stereo".to_string(),
                n => format!("{n} ch"),
            };
            let peak = v.peaks.map(|p| p.iter().fold(0.0f32, |m, x| m.max(x.abs()))).filter(|p| *p > 1e-6).map(|p| format!(" · file peak {:.1} dBFS", 20.0 * p.log10())).unwrap_or_default();
            info(ui, format!("{} · {} kHz {ch}{peak}", mmss(f.seconds), format!("{:.1}", f.sample_rate as f64 / 1000.0).trim_end_matches(".0")).replace('-', "−"));
        }
        let clips = tr.clips();
        let muted = clips.iter().filter(|c| c.mute).count();
        let heard: f64 = clips.iter().filter(|c| !c.mute).map(|c| c.len_s).sum();
        let mut line = format!("{} clip{}", clips.len(), if clips.len() == 1 { "" } else { "s" });
        if muted > 0 {
            line += &format!(" ({muted} muted)");
        }
        line += &format!(" · {} playing", mmss(heard));
        if !tr.takes.is_empty() {
            line += &format!(" · {} take{}", tr.takes.len(), if tr.takes.len() == 1 { "" } else { "s" });
        }
        info(ui, line);
        if !tr.file.as_os_str().is_empty() {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(tr.file.display().to_string()).font(fonts::mono(11.0)).color(t.dim)).truncate());
                if let Some(dir) = v.song_dir
                    && widgets::pill_small(ui, t, "Show").on_hover_text("Open the folder holding the file").clicked()
                {
                    out.push(Action::Open(dir.join(&tr.file).parent().map(|p| p.to_path_buf()).unwrap_or_else(|| dir.to_path_buf())));
                }
            });
        }
        ui.add_space(8.0);

        // Quick actions.
        ui.horizontal_wrapped(|ui| {
            if toggle_chip(ui, t, "Mute", tr.mute) {
                out.push(Action::Run(Command::SetMute { track: name.clone(), on: !tr.mute }));
            }
            if toggle_chip(ui, t, "Solo", tr.solo) {
                out.push(Action::Run(Command::SetSolo { track: name.clone(), on: !tr.solo }));
            }
            if toggle_chip(ui, t, "Arm", v.armed) {
                out.push(Action::Run(Command::Arm { track: if v.armed { None } else { Some(name.clone()) } }));
            }
            if tr.gain_db != 0.0 && toggle_chip(ui, t, "Level 0 dB", false) {
                out.push(Action::Run(Command::SetGain { track: name.clone(), db: 0.0 }));
            }
            if tr.pan != 0.0 && toggle_chip(ui, t, "Centre", false) {
                out.push(Action::Run(Command::SetPan { track: name.clone(), pan: 0.0 }));
            }
        });
        ui.add_space(10.0);

        // Rename.
        caps(ui, "NAME", t.dim);
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut st.rename).desired_width((ui.available_width() - 90.0).max(120.0)));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let changed = st.rename.trim() != tr.name && !st.rename.trim().is_empty();
            if (enter || (changed && widgets::pill_small(ui, t, "Rename").clicked())) && changed {
                out.push(Action::Run(Command::RenameTrack { track: name.clone(), name: st.rename.trim().to_string() }));
            }
        });
        ui.add_space(10.0);

        // Bounce it alone.
        caps(ui, "BOUNCE", t.dim);
        ui.horizontal(|ui| {
            let label = if v.bouncing { "Bouncing…" } else { "Bounce this track" };
            let b = if v.bouncing { widgets::pill_later(ui, t, label) } else { widgets::pill_small(ui, t, label) };
            if b.clicked() && !v.bouncing {
                out.push(Action::Bounce(tr.id));
            }
            dim(ui, t, v.bounce_to.as_deref().unwrap_or("asks for a folder first (Mix mode keeps it)"));
        });
        ui.add_space(10.0);

        // Merge with others.
        caps(ui, "MERGE WITH", t.dim);
        let others: Vec<&Track> = v.song.tracks.iter().filter(|o| o.id != tr.id).collect();
        if others.is_empty() {
            dim(ui, t, "No other tracks.");
        } else {
            ui.horizontal_wrapped(|ui| {
                for o in &others {
                    let on = st.merge_with.contains(&o.id);
                    if toggle_chip(ui, t, &o.name, on) {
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
                    ui.label(RichText::new("Into").font(fonts::ui(12.0)).color(t.dim));
                    ui.add(egui::TextEdit::singleline(&mut st.merge_name).desired_width((ui.available_width() - 130.0).max(100.0)));
                    let n = st.merge_with.len() + 1;
                    if widgets::pill_accent(ui, t, &format!("Merge {n}")).on_hover_text("Bounces these tracks (clips, levels, pan) into one new track. Undo puts them back.").clicked() {
                        let mut tracks = vec![name.clone()];
                        tracks.extend(others.iter().filter(|o| st.merge_with.contains(&o.id)).map(|o| o.name.clone()));
                        out.push(Action::RunSlow(Command::MergeTracks { tracks, name: st.merge_name.trim().to_string(), keep_originals: st.keep_originals }, "Merging tracks…"));
                    }
                });
                if toggle_chip(ui, t, if st.keep_originals { "✓ Keep the originals (muted)" } else { "Keep the originals (muted)" }, st.keep_originals) {
                    st.keep_originals = !st.keep_originals;
                }
            }
        }
        ui.add_space(10.0);

        // Delete, with a second click to confirm.
        let armed_delete = st.confirm_delete.is_some_and(|at| at.elapsed().as_secs_f32() < 4.0);
        let label = if armed_delete { format!("Click again to delete {}", tr.name) } else { "Delete track".to_string() };
        let r = ui.add(egui::Button::new(RichText::new(label).font(fonts::semi(12.0)).color(if armed_delete { t.bg } else { t.rec })).fill(if armed_delete { t.rec } else { t.bg }).stroke(egui::Stroke::new(1.0, t.rec)).corner_radius(egui::CornerRadius::same(8)).min_size(Vec2::new(0.0, 28.0)));
        if r.clicked() {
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
    out
}

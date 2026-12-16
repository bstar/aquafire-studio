//! Whose stack this is (BASELINE › Changes › 2026-12-05: stacks have one owner). The Sound
//! tab's header over the tape, EQ and compressor cards of a track with its own stack, or of
//! a group with one: it can be copied, saved, loaded or moved up to the group from here. A
//! track whose stack is its group's shows none of it, only where it is.

use crate::fonts;
use crate::theme::Theme;
use crate::widgets::{self, badge, card};
use aquafire_studio_engine::Command;
use aquafire_studio_model::{Group, Song, Stack, StackPreset, Track};
use eframe::egui::{self, RichText, Ui};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;

#[derive(Default)]
pub struct State {
    /// The name being typed for a stack to save.
    pub name: String,
    /// Tracks whose own cards show under their group's stack though they are still empty.
    pub own_open: BTreeSet<u32>,
    presets: Vec<String>,
    scanned: Option<Instant>,
}

/// What the header is over.
#[derive(Clone, Copy)]
pub enum Of<'a> {
    Track(&'a Track),
    Group(&'a Group),
}

impl Of<'_> {
    fn name(&self) -> String {
        match self {
            Of::Track(t) => t.name.clone(),
            Of::Group(g) => g.name.clone(),
        }
    }
}

/// A track that carries `g`'s stack under the group's name, so the tape, EQ and compressor
/// cards edit the group's stack as they edit a track's (their commands name the group).
pub fn stand_in(g: &Group, like: &Track) -> Track {
    let mut t = like.clone();
    let s = g.stack.clone().unwrap_or_default();
    t.id = u32::MAX - g.id;
    t.name = g.name.clone();
    t.tape = s.tape;
    t.eq = s.eq;
    t.strip.comp = s.comp;
    t
}

fn names(v: &[&str]) -> String {
    match v {
        [] => String::new(),
        [a] => a.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The header card for the stack of `of`.
pub fn header(ui: &mut Ui, t: &Theme, song: &Song, of: Of, album: &Path, st: &mut State) -> Vec<Command> {
    let mut out = Vec::new();
    if st.scanned.is_none_or(|at| at.elapsed().as_secs() >= 5) {
        st.presets = StackPreset::list(album).into_iter().map(|p| p.name).collect();
        st.scanned = Some(Instant::now());
    }
    let me = of.name();
    let text = |ui: &mut Ui, s: String, ink| {
        ui.label(RichText::new(s).font(fonts::ui(12.0)).color(ink));
    };
    card(ui, t, |ui| {
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| match of {
            Of::Group(g) => {
                badge(ui, &format!("STACK · ON GROUP {}", g.name.to_uppercase()), t.accent, t.bg);
                let members: Vec<&str> = song.members(g.id).filter(|m| m.midi.is_none()).map(|m| m.name.as_str()).collect();
                let what = g.stack.as_ref().map(|s| s.summary()).unwrap_or_default();
                text(ui, format!("{what}. {} play through it, each on its own. A change here is heard on all of them. Level, pan and reverb send are each track's, in Mix.", names(&members)), t.text);
            }
            Of::Track(tr) => {
                badge(ui, "STACK · ON THIS TRACK", t.dim, t.bg);
                let what = if tr.line_in.is_some() { "Tape, EQ and compressor" } else { "Tone, tape, EQ and compressor" };
                text(ui, format!("{}. {what} here are {}'s own.", Stack { tone: song.tone_of(tr).cloned(), ..Stack::of(tr) }.summary(), tr.name), t.dim);
            }
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let ink = t.bright;
            ui.menu_button(RichText::new("Copy to ▾").font(fonts::semi(13.0)).color(ink), |ui| {
                ui.set_min_width(220.0);
                text(ui, "The copy is its own from then on.".into(), t.dim);
                for g in song.groups.iter().filter(|g| g.name != me) {
                    if ui.button(format!("Group {}", g.name)).clicked() {
                        out.push(Command::CopyStack { from: me.clone(), to: g.name.clone() });
                        ui.close();
                    }
                }
                for o in song.tracks.iter().filter(|o| o.midi.is_none() && o.name != me) {
                    if ui.button(&o.name).clicked() {
                        out.push(Command::CopyStack { from: me.clone(), to: o.name.clone() });
                        ui.close();
                    }
                }
            });
            widgets::typing_menu_button(ui, RichText::new("Saved stacks ▾").font(fonts::semi(13.0)).color(ink), |ui| {
                ui.set_min_width(300.0);
                text(ui, "Save this stack in the album, for any song".into(), t.dim);
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut st.name).hint_text("Name").desired_width(180.0));
                    if widgets::hw_button(ui, t, "Save", None, false, 30.0, !st.name.trim().is_empty()).clicked() {
                        out.push(Command::SaveStack { from: me.clone(), name: st.name.trim().to_string() });
                        st.name.clear();
                        st.scanned = None;
                        ui.close();
                    }
                });
                ui.separator();
                if st.presets.is_empty() {
                    text(ui, "No stacks saved in this album yet.".into(), t.dim);
                }
                for p in &st.presets {
                    if ui.button(format!("Put “{p}” here")).clicked() {
                        out.push(Command::LoadStack { name: p.clone(), to: me.clone() });
                        ui.close();
                    }
                }
            });
            match of {
                Of::Group(g) => {
                    if widgets::pill_small(ui, t, "Take off group").on_hover_text("The group has no stack after this: each track gets a copy as its own").clicked() {
                        out.push(Command::GroupStack { group: g.name.clone(), on: false, from: None, keep_own: false });
                    }
                }
                Of::Track(tr) => {
                    if let Some(g) = song.group_of(tr).filter(|g| g.stack.is_none() && tr.midi.is_none()) {
                        let others: Vec<&str> = song.members(g.id).filter(|m| m.midi.is_none() && m.id != tr.id).map(|m| m.name.as_str()).collect();
                        if !others.is_empty() && widgets::pill_small(ui, t, &format!("Move up to group {}", g.name)).on_hover_text(format!("This stack becomes the group's: {} play through it too, and no track keeps one of its own. Level and pan stay each track's.", names(&others))).clicked() {
                            out.push(Command::GroupStack { group: g.name.clone(), on: true, from: Some(tr.name.clone()), keep_own: false });
                        }
                    }
                }
            }
        });
    });
    out
}

/// A track whose stack is its group's: it shows no tone, tape, EQ or compressor of the
/// group's here, only that it plays through them and where they are. It can be given its
/// own tone in place of the group's, and its own tape, EQ and compressor after the group's.
/// Returns the commands,
/// whether the track's own tape, EQ and compressor cards should show, and whether the
/// group's stack was asked for.
pub fn under_group(ui: &mut Ui, t: &Theme, song: &Song, g: &Group, tr: &Track, st: &mut State) -> (Vec<Command>, bool, bool) {
    let mut out = Vec::new();
    let has = tr.has_own_effects();
    let mut show = has || st.own_open.contains(&tr.id);
    let mut open_group = false;
    // A tone of its own, in place of the group's.
    let own_tone = song.group_tone(tr).and(tr.tone.as_ref());
    card(ui, t, |ui| {
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            let what = g.stack.as_ref().map(|s| s.summary()).unwrap_or_default();
            if let Some(tone) = own_tone {
                badge(ui, "OWN TONE · ON THIS TRACK", t.orange, t.bg);
                let rest = g.stack.as_ref().map(|s| Stack { tone: None, ..s.clone() }).filter(|s| s.effects_active()).map(|s| format!(", then through the group's {}", s.summary())).unwrap_or_default();
                let after = if has { format!(", then through its own {}", Stack { tone: None, ..Stack::of(tr) }.summary()) } else { String::new() };
                ui.label(RichText::new(format!("{} plays through its own tone ({}) in place of group {}'s{rest}{after}. Its amp, spread, echo, reverb and the rest are below.", tr.name, tone.name, g.name)).font(fonts::ui(12.0)).color(t.text));
            } else if has {
                badge(ui, "STACK · ON THIS TRACK TOO", t.orange, t.bg);
                ui.label(RichText::new(format!("{} plays through group {}'s stack ({what}), then through its own ({}).", tr.name, g.name, Stack { tone: None, ..Stack::of(tr) }.summary())).font(fonts::ui(12.0)).color(t.text));
            } else {
                badge(ui, "NO STACK ON THIS TRACK", t.dim, t.bg);
                ui.label(RichText::new(format!("{} plays through group {}'s stack ({what}). Only its level, pan and reverb send are its own, in Mix.", tr.name, g.name)).font(fonts::ui(12.0)).color(t.dim));
            }
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if widgets::pill_small(ui, t, &format!("Open group {}'s stack", g.name)).on_hover_text("The group's tone, tape, EQ and compressor: a change there is heard on every track of the group").clicked() {
                open_group = true;
            }
            if own_tone.is_some() {
                if widgets::pill_small(ui, t, "Back to the group's tone").on_hover_text(format!("Drops this track's own tone settings: it plays group {}'s tone again", g.name)).clicked() {
                    out.push(Command::ClearTrackTone { track: tr.name.clone() });
                }
            } else if song.group_tone(tr).is_some() && widgets::pill_small(ui, t, "Give it its own tone").on_hover_text(format!("A copy of group {}'s tone for this track alone: its amp, spread, echo, reverb and the rest can then be changed here without changing the group's", g.name)).clicked() {
                out.push(Command::OwnTone { track: tr.name.clone() });
            }
            if has {
                if widgets::pill_small(ui, t, "Remove its own").on_hover_text("Drops the track's own tape, EQ and compressor").clicked() {
                    out.push(Command::ClearStack { track: tr.name.clone() });
                    st.own_open.remove(&tr.id);
                }
            } else if !show && widgets::pill_small(ui, t, "Add its own").on_hover_text("Tape, EQ and a compressor for this track alone, after the group's").clicked() {
                st.own_open.insert(tr.id);
                show = true;
            } else if show && widgets::pill_small(ui, t, "Hide").clicked() {
                st.own_open.remove(&tr.id);
                show = false;
            }
        });
        for (_, w) in song.stack_warnings().into_iter().filter(|(id, _)| *id == tr.id) {
            ui.label(RichText::new(format!("{w}.")).font(fonts::ui(12.0)).color(t.orange));
        }
    });
    (out, show, open_group)
}

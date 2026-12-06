//! The Producer tab's grading card (BASELINE › Changes › 2026-12-06: the producer grades
//! takes): the recorded track being judged, the stem it is measured against, each take's
//! score, and the places to listen to again, each of which can be dismissed with a reason.
//!
//! The producer always works on one song, and within it either on the whole song or on one
//! recorded track (BASELINE › Changes › 2026-12-06: the producer's scope). The scope heads the
//! card, the conversation is told it, and grades, marks and dismissals belong to the track.

use crate::fonts;
use crate::theme::Theme;
use crate::widgets::{self, badge, card, card_title};
use aquafire_studio_engine::Command;
use aquafire_studio_model::{Mark, MarkKind, Song, Source, Track};
use eframe::egui::{self, Color32, RichText, Sense, Ui};

#[derive(Default)]
pub struct State {
    /// The mark a reason is being typed for: track, where it starts (ms) and its kind.
    dismissing: Option<(u32, i64, MarkKind)>,
    reason: String,
    /// The track the producer is on; none is the whole song.
    pub scope: Option<u32>,
    for_song: Option<std::path::PathBuf>,
    seen_selected: Option<u32>,
}

impl State {
    /// Keeps the scope true: a new song starts on the whole song, a track picked in the lanes
    /// that has takes becomes the scope, and a track that is gone leaves it.
    pub fn sync(&mut self, song_dir: Option<&std::path::Path>, song: &Song, selected: Option<u32>) {
        if self.for_song.as_deref() != song_dir {
            self.for_song = song_dir.map(|p| p.to_path_buf());
            self.scope = None;
            self.dismissing = None;
            self.seen_selected = selected;
        }
        if selected != self.seen_selected {
            self.seen_selected = selected;
            if let Some(id) = selected.filter(|id| song.track(*id).is_some_and(gradable)) {
                self.scope = Some(id);
            }
        }
        if self.scope.is_some_and(|id| !song.track(id).is_some_and(gradable)) {
            self.scope = None;
        }
    }
    /// The track the producer is on.
    pub fn track<'a>(&self, song: &'a Song) -> Option<&'a Track> {
        self.scope.and_then(|id| song.track(id)).filter(|t| gradable(t))
    }
    /// What the producer is on, in words: "Rhythm L in Song" or "the whole of Song".
    pub fn about(&self, song: &Song) -> String {
        match self.track(song) {
            Some(t) => format!("{} in {}", t.name, song.name),
            None => format!("the whole of {}", song.name),
        }
    }
}

pub enum Action {
    Run(Command),
    /// Grading takes seconds: run it off the screen's thread.
    Grade(Command),
    /// Put the playhead at this bar.
    Locate(f64),
    Ask(String),
    /// Work on this track (none: the whole song).
    Pick(Option<u32>),
    /// Grade several tracks, one after the other.
    GradeAll(Vec<Command>),
}

/// The colour of a mark of this kind, on the lane and in the list.
pub fn mark_color(t: &Theme, k: MarkKind) -> Color32 {
    match k.family() {
        0 => t.orange,
        1 => t.mag,
        2 => t.blue,
        3 => t.rec,
        _ => t.dim,
    }
}

pub fn score_color(t: &Theme, score: u8) -> Color32 {
    match score {
        85.. => t.ok,
        65.. => t.amber,
        _ => t.rec,
    }
}

pub fn gradable(tr: &Track) -> bool {
    tr.source == Source::Recorded && tr.midi.is_none() && !tr.takes.is_empty()
}

/// What dismissing or restoring this mark is, as a command.
pub fn dismiss(song: &Song, tr: &Track, m: &Mark, reason: &str, restore: bool) -> Command {
    Command::DismissMark {
        track: tr.name.clone(),
        bar: song.s_to_bar((m.t_s + m.end_s) / 2.0),
        kind: Some(m.kind.label().to_string()),
        reason: (!reason.trim().is_empty()).then(|| reason.trim().to_string()),
        restore,
    }
}

/// The best graded take of each recording run of `tr` that has more than one.
fn best_takes(tr: &Track) -> Vec<u32> {
    let mut groups: Vec<u32> = tr.takes.iter().map(|k| k.group).collect();
    groups.sort_unstable();
    groups.dedup();
    groups
        .into_iter()
        .filter_map(|g| {
            let gs: Vec<_> = tr.group(g).filter_map(|k| tr.grade(k.id).cloned()).collect();
            (gs.len() > 1).then(|| aquafire_studio_model::grade::best(&gs).map(|b| b.take)).flatten()
        })
        .collect()
}

/// Where the producer is: the song, then the whole song or one of its recorded tracks.
fn scope_bar(ui: &mut Ui, t: &Theme, song: &Song, st: &State, out: &mut Vec<Action>) {
    ui.horizontal_wrapped(|ui| {
        badge(ui, "SONG", t.accent, t.bg);
        ui.label(RichText::new(&song.name).font(fonts::semi(14.0)).color(t.bright));
    });
    ui.horizontal_wrapped(|ui| {
        badge(ui, "WORKING ON", t.dim, t.bg);
        let on = st.track(song).map(|x| x.id);
        if widgets::hw_button(ui, t, "Whole song", Some(on.is_none()), false, 26.0, true).on_hover_text("Every recorded track of this song, side by side").clicked() {
            out.push(Action::Pick(None));
        }
        for o in song.tracks.iter().filter(|o| gradable(o)) {
            if widgets::hw_button(ui, t, &o.name, Some(on == Some(o.id)), false, 26.0, true).on_hover_text("This track's takes, grades and critiques").clicked() {
                out.push(Action::Pick(Some(o.id)));
            }
        }
    });
    ui.add_space(4.0);
    let (line, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(line, 0.0, t.line);
    ui.add_space(6.0);
}

/// The whole song: every recorded track with where it stands.
fn song_body(ui: &mut Ui, t: &Theme, song: &Song, grading: bool, out: &mut Vec<Action>) {
    let text = |ui: &mut Ui, s: String, ink| ui.label(RichText::new(s).font(fonts::ui(12.0)).color(ink));
    let tracks: Vec<&Track> = song.tracks.iter().filter(|o| gradable(o)).collect();
    ui.horizontal_wrapped(|ui| {
        if grading {
            ui.add(egui::Spinner::new().size(16.0).color(t.accent));
            ui.label(RichText::new("Grading…").font(fonts::semi(13.0)).color(t.accent));
        } else {
            if widgets::pill_small(ui, t, "Grade every track").on_hover_text("Measures every take of every recorded track against its stem. About a second a take").clicked() {
                out.push(Action::GradeAll(tracks.iter().map(|o| Command::GradeTrack { track: o.name.clone(), take: None }).collect()));
            }
            if tracks.iter().any(|o| !o.grades.is_empty()) && widgets::pill_small(ui, t, "Ask the producer").on_hover_text("Where the song stands").clicked() {
                out.push(Action::Ask("Look over the grades of every recorded track in this song and tell me where it stands and what to work on first.".into()));
            }
        }
    });
    ui.add_space(4.0);
    for o in tracks {
        ui.horizontal_wrapped(|ui| {
            let name = ui.add(egui::Label::new(RichText::new(&o.name).font(fonts::semi(13.0)).color(t.bright)).sense(Sense::click())).on_hover_text("Work on this track");
            if name.clicked() {
                out.push(Action::Pick(Some(o.id)));
            }
            match o.reference.and_then(|r| song.track(r)) {
                Some(r) => text(ui, format!("against {}", r.name), t.dim),
                None => text(ui, "no reference linked".into(), t.dim),
            };
            if o.grades.is_empty() {
                text(ui, format!("{} take{}, not graded", o.takes.len(), if o.takes.len() == 1 { "" } else { "s" }), t.dim);
                return;
            }
            // The takes that play are what the song sounds like: their scores, and their open marks.
            let playing: Vec<_> = o.takes.iter().filter(|k| o.picked(k.id)).filter_map(|k| Some((k.number, o.grade(k.id)?.score))).collect();
            for (n, score) in &playing {
                text(ui, format!("take {n}"), t.text);
                ui.label(RichText::new(score.to_string()).font(fonts::mono(13.0)).color(score_color(t, *score)));
            }
            let open = o.marks().iter().filter(|(_, m)| m.dismissed.is_none()).count();
            text(ui, format!("{open} to listen to again"), if open > 0 { t.orange } else { t.dim });
            // A better take than the one that plays is worth saying.
            for id in best_takes(o) {
                if !o.picked(id)
                    && let (Some(k), Some(g)) = (o.take(id), o.grade(id))
                {
                    text(ui, format!("take {} scores {} and does not play", k.number, g.score), t.ok);
                }
            }
        });
    }
}

pub fn panel(ui: &mut Ui, t: &Theme, song: &Song, list_h: f32, grading: bool, st: &mut State) -> Vec<Action> {
    let mut out = Vec::new();
    let Some(tr) = st.track(song) else {
        card(ui, t, |ui| {
            card_title(ui, t, "Producer");
            ui.add_space(6.0);
            scope_bar(ui, t, song, st, &mut out);
            song_body(ui, t, song, grading, &mut out);
        });
        return out;
    };
    let text = |ui: &mut Ui, s: String, ink| ui.label(RichText::new(s).font(fonts::ui(12.0)).color(ink));
    let reference = tr.reference.and_then(|r| song.track(r));
    card(ui, t, |ui| {
        card_title(ui, t, "Producer");
        ui.add_space(6.0);
        scope_bar(ui, t, song, st, &mut out);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&tr.name).font(fonts::semi(13.0)).color(t.bright));
            text(ui, "against".into(), t.dim);
            let name = reference.map(|r| r.name.clone()).unwrap_or_else(|| "pick a stem".into());
            ui.menu_button(RichText::new(format!("{name} ▾")).font(fonts::semi(13.0)).color(if reference.is_some() { t.bright } else { t.orange }), |ui| {
                ui.set_min_width(200.0);
                for o in song.tracks.iter().filter(|o| o.source == Source::Stem && o.midi.is_none()) {
                    if ui.button(&o.name).clicked() {
                        out.push(Action::Run(Command::SetReference { track: tr.name.clone(), to: Some(o.name.clone()) }));
                        ui.close();
                    }
                }
                if reference.is_some() && ui.button("No reference").clicked() {
                    out.push(Action::Run(Command::SetReference { track: tr.name.clone(), to: None }));
                    ui.close();
                }
            })
            .response
            .on_hover_text("The stem this track replaces: its takes are measured against it");
            if grading {
                ui.add(egui::Spinner::new().size(16.0).color(t.accent));
                ui.label(RichText::new(format!("Grading {} take{}…", tr.takes.len(), if tr.takes.len() == 1 { "" } else { "s" })).font(fonts::semi(13.0)).color(t.accent));
            } else if widgets::pill_small(ui, t, if tr.grades.is_empty() { "Grade takes" } else { "Grade again" })
                .on_hover_text("Measures every take against the stem: timing, and pitch for a voice. About a second a take")
                .clicked()
            {
                out.push(Action::Grade(Command::GradeTrack { track: tr.name.clone(), take: None }));
            }
            if !grading && !tr.grades.is_empty() && widgets::pill_small(ui, t, "Ask the producer").on_hover_text("Which take is best, and what to work on").clicked() {
                out.push(Action::Ask(format!("Look at the grades of {} and tell me which take to keep and what to work on.", tr.name)));
            }
        });
        if grading {
            ui.add_space(4.0);
            text(ui, "Measuring each take against the stem, about a second a take. The scores and marks show here when it is done.".into(), t.dim);
        }
        if tr.grades.is_empty() && grading {
            return;
        }
        if tr.grades.is_empty() {
            ui.add_space(4.0);
            text(ui, "Not graded yet. Guitar and bass are graded on timing (their own notes are not held against them); a voice on timing and pitch.".into(), t.dim);
            return;
        }
        let best = best_takes(tr);
        ui.add_space(6.0);
        egui::ScrollArea::vertical().id_salt("producer_takes").max_height((list_h * 0.45).max(60.0)).show(ui, |ui| {
            let mut takes: Vec<_> = tr.takes.iter().filter_map(|k| Some((k, tr.grade(k.id)?))).collect();
            takes.sort_by_key(|(k, _)| k.number);
            for (k, g) in takes {
                ui.horizontal_wrapped(|ui| {
                    let plays = tr.picked(k.id);
                    ui.label(RichText::new(format!("Take {}", k.number)).font(fonts::semi(13.0)).color(if plays { t.bright } else { t.text }));
                    ui.label(RichText::new(g.score.to_string()).font(fonts::mono(14.0)).color(score_color(t, g.score)));
                    if best.contains(&k.id) {
                        badge(ui, "BEST", t.ok, t.bg);
                    }
                    if plays {
                        badge(ui, "PLAYS", t.dim, t.bg);
                    }
                    let s = g.summary();
                    let rest = s.split_once(" · ").map(|x| x.1.to_string()).unwrap_or(s);
                    text(ui, rest, t.dim);
                    for n in &g.notes {
                        text(ui, n.clone(), t.orange);
                    }
                });
            }
        });
        let marks = tr.marks();
        let open = marks.iter().filter(|(_, m)| m.dismissed.is_none()).count();
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            badge(ui, &format!("TO LISTEN TO AGAIN · {open}"), if open > 0 { t.orange } else { t.dim }, t.bg);
            text(ui, "in the takes that play. They are on the track's lane too.".into(), t.dim);
        });
        egui::ScrollArea::vertical().id_salt("producer_marks").max_height((list_h * 0.55).max(80.0)).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            for (take, m) in &marks {
                let key = (tr.id, (m.t_s * 1000.0) as i64, m.kind);
                let gone = m.dismissed.is_some();
                ui.horizontal_wrapped(|ui| {
                    let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 18.0), Sense::hover());
                    let c = mark_color(t, m.kind);
                    if gone {
                        ui.painter().circle_stroke(dot.center(), 3.5, egui::Stroke::new(1.0, t.dim));
                    } else {
                        ui.painter().circle_filled(dot.center(), 4.0, c);
                    }
                    let label = ui
                        .add(egui::Label::new(RichText::new(&m.text).font(fonts::ui(12.5)).color(if gone { t.dim } else { t.bright })).sense(Sense::click()))
                        .on_hover_text("Click to put the playhead there");
                    if label.clicked() {
                        out.push(Action::Locate(song.s_to_bar(m.t_s)));
                    }
                    text(ui, format!("take {take}"), t.dim);
                    if let Some(why) = &m.dismissed {
                        text(ui, if why.is_empty() { "dismissed".into() } else { format!("dismissed: {why}") }, t.dim);
                        if widgets::pill_small(ui, t, "Restore").on_hover_text("Count it again").clicked() {
                            out.push(Action::Run(dismiss(song, tr, m, "", true)));
                        }
                    } else if st.dismissing == Some(key) {
                        let r = ui.add(egui::TextEdit::singleline(&mut st.reason).hint_text("Why it is not a fault (the producer learns from it)").desired_width(260.0));
                        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if !r.has_focus() && !r.lost_focus() {
                            r.request_focus();
                        }
                        if widgets::pill_small(ui, t, "Dismiss").clicked() || enter {
                            out.push(Action::Run(dismiss(song, tr, m, &st.reason, false)));
                            st.dismissing = None;
                            st.reason.clear();
                        } else if widgets::pill_small(ui, t, "Cancel").clicked() {
                            st.dismissing = None;
                            st.reason.clear();
                        }
                    } else if widgets::pill_small(ui, t, "Dismiss…").on_hover_text("Not a fault: it is left out of every take's score over these bars, with your reason").clicked() {
                        st.dismissing = Some(key);
                        st.reason.clear();
                    }
                });
            }
            if marks.is_empty() {
                text(ui, "Nothing marked in the takes that play.".into(), t.dim);
            }
        });
    });
    out
}

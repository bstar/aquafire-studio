//! The Producer tab's grading card (BASELINE › Changes › 2026-12-06: the producer grades
//! takes): the recorded track being judged, the stem it is measured against, each take's
//! score, and the places to listen to again, each of which can be dismissed with a reason.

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
}

pub enum Action {
    Run(Command),
    /// Grading takes seconds: run it off the screen's thread.
    Grade(Command),
    /// Put the playhead at this bar.
    Locate(f64),
    Ask(String),
    /// Judge this track instead.
    Pick(u32),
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

fn gradable(tr: &Track) -> bool {
    tr.source == Source::Recorded && tr.midi.is_none() && !tr.takes.is_empty()
}

/// The track the card is about: the selected one if it has takes, else the first graded
/// track, else the first with takes.
pub fn track_for(song: &Song, selected: Option<u32>) -> Option<&Track> {
    selected
        .and_then(|id| song.track(id))
        .filter(|t| gradable(t))
        .or_else(|| song.tracks.iter().find(|t| gradable(t) && !t.grades.is_empty()))
        .or_else(|| song.tracks.iter().find(|t| gradable(t)))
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

pub fn panel(ui: &mut Ui, t: &Theme, song: &Song, tr: &Track, list_h: f32, grading: bool, st: &mut State) -> Vec<Action> {
    let mut out = Vec::new();
    let text = |ui: &mut Ui, s: String, ink| ui.label(RichText::new(s).font(fonts::ui(12.0)).color(ink));
    let reference = tr.reference.and_then(|r| song.track(r));
    card(ui, t, |ui| {
        card_title(ui, t, "Producer · grading");
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.menu_button(RichText::new(format!("{} ▾", tr.name)).font(fonts::semi(13.0)).color(t.bright), |ui| {
                ui.set_min_width(200.0);
                for o in song.tracks.iter().filter(|o| gradable(o)) {
                    if ui.button(&o.name).clicked() {
                        out.push(Action::Pick(o.id));
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text("The recorded track being graded");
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
        // The best of each recording run that has more than one graded take.
        let best: Vec<u32> = {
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
        };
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

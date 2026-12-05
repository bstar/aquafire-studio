//! A drum track's cards in the inspector (BASELINE › Inspector › Track stack), under its Track
//! card: Kit (which kit, the kit sound, DrumGizmo's window), Notes (the editor, MIDI files), Feel
//! (how the written notes are played) and Pads (a button per kit piece).

use crate::fonts;
use crate::theme::Theme;
use crate::tone::{dim, knob, toggle_chip};
use crate::widgets::{self, badge, card};
use eframe::egui::{self, Color32, CornerRadius, Pos2, RichText, Sense, Ui, Vec2};
use aquafire_studio_engine::Command;
use aquafire_studio_engine::instrument::Status;
use aquafire_studio_model::Track;
use aquafire_studio_plugins::Kit;
use std::path::PathBuf;
use std::time::Instant;

/// One pad: a kit piece and the note that plays it.
pub struct Pad {
    pub name: String,
    pub key: u8,
    /// 1 just hit … 0 dark.
    pub lit: f32,
}

pub struct View<'a> {
    pub t: &'a Theme,
    pub track: &'a Track,
    pub color: Color32,
    /// The kit it plays, if found among the installed kits.
    pub kit: Option<&'a Kit>,
    pub kits: &'a [Kit],
    pub status: Option<Status>,
    pub error: String,
    pub pads: Vec<Pad>,
    pub window_open: bool,
    pub midi_files: &'a [PathBuf],
    /// MIDI devices playing into Aquafire Studio.
    pub midi_ports: &'a [String],
    pub armed: bool,
    pub recording: bool,
    /// The Kit view is showing in the song area.
    pub kit_open: bool,
    /// The drum editor is open on this track.
    pub notes_open: bool,
}

#[derive(Default)]
pub struct State {
    pub track: Option<u32>,
    pub confirm_clear: Option<Instant>,
    pub show_files: bool,
}

/// The knobs' bands per drum (low shelf, mid, high shelf), as the mix has them.
pub(crate) const BAND_LABELS: [[&str; 3]; 6] = [
    ["Low 60", "Mid 400", "Click 4.5k"],
    ["Body 200", "Mid 900", "Crack 5k"],
    ["Low 100", "Mid 500", "Attack 4k"],
    ["Low 300", "Mid 2k", "Air 8k"],
    ["Low 250", "Mid 2k", "Air 8k"],
    ["Low 120", "Mid 800", "High 6k"],
];

pub enum Action {
    Hit(u8, u8),
    Run(Command),
    OpenWindow,
    CloseWindow,
    /// Shows or hides the Kit view.
    Kit(bool),
    /// Opens the drum editor on a track, or closes it.
    Edit(Option<u32>),
}

/// One pad per kit piece (the lowest note that plays it), in the kit's note order.
pub fn pads_of(kit: &Kit) -> Vec<(String, u8)> {
    let mut out: Vec<(String, u8)> = Vec::new();
    for (key, name) in &kit.map {
        if !out.iter().any(|(n, _)| n == name) {
            out.push((name.clone(), *key));
        }
    }
    out
}

fn file_label(p: &std::path::Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `sound`: the Sound tab's cards (Kit, Pads); otherwise the Arrange tab's (Notes, Feel).
pub fn card_ui(ui: &mut Ui, v: &View, st: &mut State, sound: bool) -> Vec<Action> {
    let t = v.t;
    let tr = v.track;
    if st.track != Some(tr.id) {
        *st = State { track: Some(tr.id), ..State::default() };
    }
    let mut out = Vec::new();
    let name = tr.name.clone();
    let n = tr.notes().len();
    let ready = v.status == Some(Status::Ready);

    // Kit: what plays the notes.
    if sound {
        card(ui, t, |ui| {
            ui.horizontal(|ui| {
                crate::widgets::card_fold(ui, t, "Kit", true);
                let kit_name = v.kit.map(|k| k.name.clone()).or_else(|| tr.midi.as_ref().map(|m| m.instrument.label())).unwrap_or_default();
                ui.label(RichText::new(kit_name).font(fonts::ui(12.0)).color(t.dim));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    match v.status {
                        Some(Status::Loading) => badge(ui, "LOADING", t.raised, t.orange),
                        Some(Status::Failed) => badge(ui, "FAILED", t.raised, t.rec),
                        Some(Status::Ready) => {}
                        None => badge(ui, "NOT LOADED", t.raised, t.dim),
                    }
                    badge(ui, "DRUMGIZMO", t.raised, t.dim);
                });
            });
            if crate::widgets::folded(ui) {
                return;
            }
            match v.status {
                Some(Status::Loading) => dim(ui, t, "Loading the kit's samples (a big kit takes a minute the first time)…"),
                Some(Status::Failed) => {
                    ui.label(RichText::new(&v.error).font(fonts::ui(12.0)).color(t.rec));
                }
                _ => {}
            }
            if v.kits.is_empty() {
                dim(ui, t, &format!("No kits in {}.", aquafire_studio_plugins::kits_dir().display()));
            } else {
                ui.horizontal_wrapped(|ui| {
                    for k in v.kits {
                        let on = v.kit.is_some_and(|c| c.file == k.file);
                        if widgets::fl_button(ui, t, &k.name, Some(on), if on { crate::fl::Face::On } else { crate::fl::Face::Up }, 26.0).on_hover_text("The kit and its version (a full kit, or a smaller one that loads faster). The mix stays.").clicked() && !on {
                            out.push(Action::Run(Command::SetKit { track: name.clone(), kit: k.file.to_string_lossy().into_owned() }));
                        }
                    }
                });
            }
            ui.horizontal_wrapped(|ui| {
                if v.kit_open {
                    if widgets::fl_button(ui, t, "Close the kit sound", None, crate::fl::Face::On, 26.0).on_hover_text("Back to the tab you came from").clicked() {
                        out.push(Action::Kit(false));
                    }
                } else if widgets::fl_button(ui, t, "Kit sound", None, crate::fl::Face::Up, 26.0).on_hover_text("In the Sound tab: the kit's microphones, each drum's level, EQ and shape, the room and the reverb").clicked() {
                    out.push(Action::Kit(true));
                }
                if v.window_open {
                    if widgets::fl_button(ui, t, "Close DrumGizmo window", None, crate::fl::Face::On, 26.0).on_hover_text("Its own close button does nothing; close it here").clicked() {
                        out.push(Action::CloseWindow);
                    }
                } else {
                    let b = widgets::fl_button(ui, t, "DrumGizmo window", None, if ready { crate::fl::Face::Up } else { crate::fl::Face::Off }, 26.0);
                    if b.on_hover_text("DrumGizmo's own controls: humaniser, timing, levels, the kit picture.\nPick kits here, not in its window (that is not saved with the song).").clicked() && ready {
                        out.push(Action::OpenWindow);
                    }
                }
            });
            dim(ui, t, "Samples by DrumGizmo.org (CC BY 4.0).");
        });
        ui.add_space(crate::CARD_GAP);
    }

    // Notes: the part it plays.
    if !sound {
        card(ui, t, |ui| {
            ui.horizontal(|ui| {
                crate::widgets::card_fold(ui, t, "Notes", true);
                ui.label(RichText::new(format!("{n} hit{}", if n == 1 { "" } else { "s" })).font(fonts::ui(12.0)).color(t.dim));
                if v.recording {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| badge(ui, "RECORDING", t.rec, t.ink));
                }
            });
            if crate::widgets::folded(ui) {
                return;
            }
            ui.horizontal_wrapped(|ui| {
                if v.notes_open {
                    if widgets::fl_button(ui, t, "Close the editor", None, crate::fl::Face::On, 26.0).clicked() {
                        out.push(Action::Edit(None));
                    }
                } else if widgets::fl_button(ui, t, "Edit the notes", None, crate::fl::Face::Up, 26.0).on_hover_text("E · every hit on a grid over the whole song area: add, move, remove, set how hard").clicked() {
                    out.push(Action::Edit(Some(tr.id)));
                }
                if widgets::fl_button(ui, t, &format!("Read in a MIDI file ({})", v.midi_files.len()), None, if st.show_files { crate::fl::Face::On } else { crate::fl::Face::Up }, 26.0).clicked() {
                    st.show_files = !st.show_files;
                }
                if n > 0 {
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
                        if widgets::pill_small(ui, t, "Read in").on_hover_text("Its notes from bar 1 on the song's beat grid, replacing the notes there").clicked() {
                            out.push(Action::Run(Command::ImportMidi { track: name.clone(), path: f.to_string_lossy().into_owned(), at_bar: None, replace: None }));
                            st.show_files = false;
                        }
                        ui.add(egui::Label::new(RichText::new(file_label(f)).font(fonts::mono(11.0)).color(t.text)).truncate()).on_hover_text(f.display().to_string());
                    });
                }
            }
            let playing_in = if v.midi_ports.is_empty() {
                "No MIDI keyboard or pads connected (they play in as soon as they are).".to_string()
            } else {
                format!("Playing in: {}.", v.midi_ports.iter().map(|p| p.rsplit(':').next().unwrap_or(p).trim().to_string()).collect::<Vec<_>>().join(", "))
            };
            dim(ui, t, &if v.armed { playing_in } else { format!("{playing_in} Arm the track and press Record to record what you play.") });
        });
        ui.add_space(crate::CARD_GAP);
    }

    // Feel: how the written notes are played.
    if !sound {
        card(ui, t, |ui| {
            let feel = tr.midi.as_ref().map(|m| m.feel).unwrap_or_default();
            ui.horizontal(|ui| {
                crate::widgets::card_fold(ui, t, "Feel", true);
                let what = match feel.preset_name() {
                    Some("Machine") => "off · played exactly as written".to_string(),
                    Some(n) => format!("{n} · {:.0}%", feel.amount * 100.0),
                    None => format!("your own · {:.0}%", feel.amount * 100.0),
                };
                ui.label(RichText::new(what).font(fonts::ui(12.0)).color(t.dim));
            });
            if crate::widgets::folded(ui) {
                return;
            }
            let set = |f: &dyn Fn(&mut Command)| {
                let mut c = Command::SetFeel { track: name.clone(), preset: None, amount: None, swing: None, swing_on: None, wander_ms: None, loose_ms: None, dynamics: None, kick_ms: None, snare_ms: None, hats_ms: None, toms_ms: None, cymbals_ms: None, seed: None };
                f(&mut c);
                Action::Run(c)
            };
            ui.horizontal_wrapped(|ui| {
                for (id, pname, about) in aquafire_studio_model::FEEL_PRESETS {
                    let on = feel.preset_name() == Some(pname);
                    if widgets::fl_button(ui, t, pname, Some(on), if on { crate::fl::Face::On } else { crate::fl::Face::Up }, 26.0).on_hover_text(about).clicked() && !on {
                        out.push(set(&|c| {
                            if let Command::SetFeel { preset, .. } = c {
                                *preset = Some(id.to_string());
                            }
                        }));
                    }
                }
            });
            let ms = |v: f32| format!("{v:.1} ms");
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if let Some(nv) = knob(ui, t, "How much", feel.amount, 0.0, 1.0, 1.0, &if feel.amount <= 0.0 { "off".to_string() } else { format!("{:.0}%", feel.amount * 100.0) }, v.color) {
                    out.push(set(&|c| {
                        if let Command::SetFeel { amount, .. } = c {
                            *amount = Some(nv);
                        }
                    }));
                }
                if let Some(nv) = knob(ui, t, "Wander", feel.wander_ms, 0.0, 20.0, 5.0, &ms(feel.wander_ms), v.color) {
                    out.push(set(&|c| {
                        if let Command::SetFeel { wander_ms, .. } = c {
                            *wander_ms = Some(nv);
                        }
                    }));
                }
                if let Some(nv) = knob(ui, t, "Loose", feel.loose_ms, 0.0, 20.0, 3.5, &ms(feel.loose_ms), v.color) {
                    out.push(set(&|c| {
                        if let Command::SetFeel { loose_ms, .. } = c {
                            *loose_ms = Some(nv);
                        }
                    }));
                }
                if let Some(nv) = knob(ui, t, "Dynamics", feel.dynamics, 0.0, 1.0, 0.7, &format!("{:.0}%", feel.dynamics * 100.0), v.color) {
                    out.push(set(&|c| {
                        if let Command::SetFeel { dynamics, .. } = c {
                            *dynamics = Some(nv);
                        }
                    }));
                }
                if let Some(nv) = knob(ui, t, "Swing", feel.swing, 0.0, 1.0, 0.0, &if feel.swing <= 0.0 { "straight".to_string() } else { format!("{:.0}%", feel.swing * 100.0) }, v.color) {
                    out.push(set(&|c| {
                        if let Command::SetFeel { swing, .. } = c {
                            *swing = Some(nv);
                        }
                    }));
                }
            });
            dim(ui, t, "Wander: the whole kit drifting around the beat over a few bars. Loose: each hit's own scatter. Dynamics: accents on the beat, softer off-beats and doubles.");
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Swing on").font(fonts::ui(12.0)).color(t.dim));
                for (so, label) in [(aquafire_studio_model::SwingOn::Eighth, "1/8"), (aquafire_studio_model::SwingOn::Sixteenth, "1/16")] {
                    let on = feel.swing_on == so;
                    if widgets::fl_button(ui, t, label, Some(on), if on { crate::fl::Face::On } else { crate::fl::Face::Up }, 26.0).clicked() && !on {
                        out.push(set(&|c| {
                            if let Command::SetFeel { swing_on, .. } = c {
                                *swing_on = Some(so);
                            }
                        }));
                    }
                }
                if widgets::fl_button(ui, t, "Another take", None, crate::fl::Face::Up, 26.0).on_hover_text("The same feel, played a little differently").clicked() {
                    out.push(set(&|c| {
                        if let Command::SetFeel { seed, .. } = c {
                            *seed = Some(feel.seed.wrapping_add(1));
                        }
                    }));
                }
            });
            // Lean: each drum ahead of or behind the beat.
            ui.label(RichText::new("LEAN · each drum ahead of or behind the beat").font(fonts::ui(11.0)).color(t.dim));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                for (i, drum) in aquafire_studio_model::FEEL_DRUMS.iter().enumerate() {
                    let l = feel.lean_ms[i];
                    let text = if l.abs() < 0.05 { "on the beat".to_string() } else if l > 0.0 { format!("{l:.1} ms behind") } else { format!("{:.1} ms ahead", -l) };
                    if let Some(nv) = knob(ui, t, drum, l, -30.0, 30.0, 0.0, &text, v.color) {
                        out.push(set(&|c| {
                            if let Command::SetFeel { kick_ms, snare_ms, hats_ms, toms_ms, cymbals_ms, .. } = c {
                                *[kick_ms, snare_ms, hats_ms, toms_ms, cymbals_ms][i] = Some(nv);
                            }
                        }));
                    }
                }
            });
            dim(ui, t, "Worked out as the notes are played: the written notes never change, and Machine plays them exactly as written.");
        });
        ui.add_space(crate::CARD_GAP);
    }

    // Pads: a button per kit piece, to try a sound or tap a beat in.
    if sound {
        card(ui, t, |ui| {
            ui.horizontal(|ui| {
                crate::widgets::card_fold(ui, t, "Pads", false);
                ui.label(RichText::new(format!("{} pieces · click to play, harder towards the top", v.pads.len())).font(fonts::ui(12.0)).color(t.dim));
            });
            if crate::widgets::folded(ui) {
                return;
            }
            if v.pads.is_empty() {
                dim(ui, t, "This kit's MIDI map names no notes.");
                return;
            }
            let gap = 3.0;
            let cols = ((ui.available_width() + gap) / (92.0 + gap)).floor().clamp(3.0, 8.0) as usize;
            let w = ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32).floor();
            ui.spacing_mut().item_spacing = Vec2::splat(gap);
            for row in v.pads.chunks(cols) {
                ui.horizontal(|ui| {
                    for pad in row {
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 40.0), Sense::click());
                        let down = ready && resp.is_pointer_button_down_on();
                        if ready && resp.contains_pointer() && ui.input(|i| i.pointer.primary_pressed()) && let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                            let frac = ((p.y - r.top()) / r.height()).clamp(0.0, 1.0);
                            out.push(Action::Hit(pad.key, (127.0 - frac * 87.0).round() as u8));
                        }
                        let face = if !ready { crate::fl::Face::Off } else if down { crate::fl::Face::On } else { crate::fl::Face::Step };
                        let p = ui.painter();
                        crate::fl::button(p, t, r, 3.0, face, resp.hovered() && ready);
                        if pad.lit > 0.0 {
                            // Just hit: the face glows in the track's colour and fades.
                            p.rect_filled(r.shrink(1.0), CornerRadius::same(2), v.color.gamma_multiply(pad.lit * 0.8));
                        }
                        crate::fl::led(p, t, Pos2::new(r.left() + 9.0, r.top() + 10.0), v.color, pad.lit > 0.05);
                        let fg = if pad.lit > 0.5 { t.ink } else if ready { t.text } else { crate::fl::ink(t, crate::fl::Face::Off) };
                        let label = p.layout_no_wrap(crate::short_label(&pad.name, ((w - 12.0) / 6.5) as usize), fonts::bold(11.0), fg);
                        p.galley(Pos2::new(r.left() + 6.0, r.bottom() - 6.0 - label.size().y), label, fg);
                        p.text(Pos2::new(r.right() - 6.0, r.top() + 10.0), egui::Align2::RIGHT_CENTER, pad.key.to_string(), fonts::mono(10.0), if pad.lit > 0.5 { t.ink } else { t.dim });
                        resp.on_hover_text(format!("{} (note {}): click to play, harder towards the top", pad.name, pad.key));
                    }
                });
            }
        });
    }
    out
}

/// The kit's reverb: a chip per kind, then Amount, Decay (Gated: Gate), Pre-delay and Tone.
pub(crate) fn reverb_ui(ui: &mut Ui, t: &Theme, color: Color32, track: &str, r: &aquafire_studio_model::DrumReverb, out: &mut Vec<Command>) {
    use aquafire_studio_model::ReverbKind;
    let cmd = |kind: Option<String>, amount, decay_s, predelay_ms, tone| Command::SetDrumReverb { track: track.to_string(), kind, amount, decay_s, predelay_ms, tone };
    ui.horizontal_wrapped(|ui| {
        for k in ReverbKind::ALL {
            let on = r.kind == k;
            if toggle_chip(ui, t, k.label(), on) && !on {
                // Picking one with the reverb off turns it up to a usual amount.
                let amount = (r.amount == 0.0).then_some(0.3);
                out.push(cmd(Some(k.label().to_lowercase()), amount, None, None, None));
            }
        }
    });
    let gated = r.kind == ReverbKind::Gated;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if let Some(nv) = knob(ui, t, "Amount", r.amount, 0.0, 1.0, 0.0, &if r.amount <= 0.0 { "off".to_string() } else { format!("{:.0}%", r.amount * 100.0) }, color) {
            out.push(cmd(None, Some(nv), None, None, None));
        }
        let (lo, hi, label) = if gated { (0.05, 1.0, "Gate") } else { (0.2, 6.0, "Decay") };
        let def = r.kind.defaults().0;
        let text = if gated { format!("{:.0} ms", r.decay_s * 1000.0) } else { format!("{:.1} s", r.decay_s) };
        if let Some(nv) = knob(ui, t, label, r.decay_s, lo, hi, def, &text, color) {
            out.push(cmd(None, None, Some(nv), None, None));
        }
        if let Some(nv) = knob(ui, t, "Pre-delay", r.predelay_ms, 0.0, 100.0, r.kind.defaults().1, &format!("{:.0} ms", r.predelay_ms), color) {
            out.push(cmd(None, None, None, Some(nv), None));
        }
        if let Some(nv) = knob(ui, t, "Tone", r.tone, 0.0, 1.0, 0.5, if r.tone < 0.34 { "dark" } else if r.tone > 0.66 { "bright" } else { "warm" }, color) {
            out.push(cmd(None, None, None, None, Some(nv)));
        }
    });
    dim(ui, t, "Fed mostly by the snare and toms, a little by the kick and cymbals.");
}

/// The `.mid` files worth offering: the song folder (and its `midi/`), the album's `midi/`,
/// and Downloads (top levels only).
pub fn midi_files(song_dir: Option<&std::path::Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(d) = song_dir {
        dirs.push(d.to_path_buf());
        dirs.push(d.join("midi"));
        if let Some(a) = d.parent() {
            dirs.push(a.join("midi"));
        }
    }
    if let Some(h) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(h).join("Downloads"));
    }
    let mut out: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for d in dirs {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mid") || x.eq_ignore_ascii_case("midi")) {
                let at = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                out.push((at, p));
            }
        }
    }
    // Newest first.
    out.sort_by_key(|e| std::cmp::Reverse(e.0));
    out.dedup_by(|a, b| a.1 == b.1);
    out.into_iter().map(|(_, p)| p).take(40).collect()
}

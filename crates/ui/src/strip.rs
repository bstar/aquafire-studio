//! The rest of a track's strip: the compressor (Sound tab), and in the Mix tab the level, the
//! reverb send (with the song's one reverb) and the volume line.

use crate::fonts;
use crate::theme::Theme;
use crate::tone::{dim, knob};
use crate::widgets::{self, card};
use aquafire_studio_engine::{Command, Pos};
use aquafire_studio_model::{RIDE_OFF_DB, ReverbKind, Song, Track};
use eframe::egui::{Color32, RichText, Ui};

pub struct View<'a> {
    pub t: &'a Theme,
    pub song: &'a Song,
    pub track: &'a Track,
    pub color: Color32,
    /// The volume line is being edited in the track's lane.
    pub editing: bool,
    /// A stretch to put a ride on (song seconds): what is selected in the lane, or the loop.
    pub range: Option<(f64, f64)>,
}

pub enum Action {
    Run(Command),
    /// A command that takes a moment, and what to say while it runs.
    Slow(Command, &'static str),
    /// Turn editing the volume line in the lane on or off.
    Edit(bool),
    /// Open the pitch editor on this track.
    Notes,
}

fn compressor(track: &str) -> Command {
    Command::SetCompressor { track: track.to_string(), on: None, threshold_db: None, ratio: None, attack_ms: None, release_ms: None, makeup_db: None }
}

fn reverb() -> Command {
    Command::SetReverb { kind: None, decay_s: None, predelay_ms: None, tone: None, level_db: None }
}

/// The lowest the send knob goes before it is off.
const SEND_MIN: f32 = -40.0;

/// `sound`: the Sound tab's card (the compressor; for a MIDI track the level and reverb too);
/// otherwise the Mix tab's (level, reverb send, volume line).
pub fn cards(ui: &mut Ui, v: &View, sound: bool) -> Vec<Action> {
    let (t, tr) = (v.t, v.track);
    let mut out = Vec::new();
    let name = tr.name.clone();

    // ── Gate ──
    let gate = tr.strip.gate;
    if sound {
        card(ui, t, |ui| {
            ui.horizontal(|ui| {
                widgets::card_fold(ui, t, "Gate", gate.is_some());
                let text = match gate {
                    Some(g) => format!("up to {:.0} dB down under {:.0} dB", g.range_db, g.threshold_db).replace('-', "−"),
                    None => "off".into(),
                };
                ui.label(RichText::new(text).font(fonts::ui(12.0)).color(t.dim));
            });
            if widgets::folded(ui) {
                return;
            }
            let set = |on: Option<bool>| Command::SetGate { track: name.clone(), on, threshold_db: None, range_db: None };
            let g = gate.unwrap_or_default();
            let color = if gate.is_some() { v.color } else { t.dim };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.vertical(|ui| {
                    ui.add_space(34.0);
                    if widgets::fl_button(ui, t, "Gate", Some(gate.is_some()), if gate.is_some() { crate::fl::Face::On } else { crate::fl::Face::Up }, 24.0).on_hover_text("Turn the track down while it is quiet, so the room between phrases is not heard").clicked() {
                        out.push(Action::Run(set(Some(gate.is_none()))));
                    }
                });
                if let Some(x) = knob(ui, t, "Threshold", g.threshold_db, -80.0, -10.0, -45.0, &format!("{:.0} dB", g.threshold_db).replace('-', "−"), color) {
                    let mut cmd = set(None);
                    if let Command::SetGate { threshold_db, .. } = &mut cmd {
                        *threshold_db = Some(x.round());
                    }
                    out.push(Action::Run(cmd));
                }
                if let Some(x) = knob(ui, t, "Range", g.range_db, 3.0, 40.0, 15.0, &format!("{:.0} dB", g.range_db), color) {
                    let mut cmd = set(None);
                    if let Command::SetGate { range_db, .. } = &mut cmd {
                        *range_db = Some(x.round());
                    }
                    out.push(Action::Run(cmd));
                }
            });
            dim(ui, t, "After the EQ, before the compressor. Under the threshold the track fades down, by the range at most; a compressor after it then brings up the singing and not the room.");
        });
        ui.add_space(crate::CARD_GAP);
    }

    // ── Compressor ──
    let c = tr.strip.comp;
    if sound {
        card(ui, t, |ui| {
            ui.horizontal(|ui| {
                widgets::card_fold(ui, t, "Compressor", c.on);
                ui.label(RichText::new(if c.on { c.summary() } else { "off".into() }).font(fonts::ui(12.0)).color(t.dim));
            });
            if widgets::folded(ui) {
                return;
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.vertical(|ui| {
                    ui.add_space(34.0);
                    if widgets::fl_button(ui, t, "Compressor", Some(c.on), if c.on { crate::fl::Face::On } else { crate::fl::Face::Up }, 24.0).on_hover_text("Turn the track down while it is above the threshold, so its loud and quiet notes sit closer together").clicked() {
                        let mut cmd = compressor(&name);
                        if let Command::SetCompressor { on, .. } = &mut cmd {
                            *on = Some(!c.on);
                        }
                        out.push(Action::Run(cmd));
                    }
                });
                let color = if c.on { v.color } else { t.dim };
                let mut one = |ui: &mut Ui, label: &str, val: f32, lo: f32, hi: f32, def: f32, text: String, log: bool, set: &dyn Fn(&mut Command, f32)| {
                    let (val, lo, hi, def) = if log { (val.ln(), lo.ln(), hi.ln(), def.ln()) } else { (val, lo, hi, def) };
                    if let Some(x) = knob(ui, t, label, val, lo, hi, def, &text, color) {
                        let x = if log { x.exp() } else { x };
                        let mut cmd = compressor(&name);
                        set(&mut cmd, (x * 10.0).round() / 10.0);
                        out.push(Action::Run(cmd));
                    }
                };
                one(ui, "Threshold", c.threshold_db, -40.0, 0.0, -18.0, format!("{:.1} dB", c.threshold_db), false, &|cmd, x| {
                    if let Command::SetCompressor { threshold_db, .. } = cmd {
                        *threshold_db = Some(x);
                    }
                });
                one(ui, "Ratio", c.ratio, 1.0, 10.0, 2.0, format!("{:.1}:1", c.ratio), true, &|cmd, x| {
                    if let Command::SetCompressor { ratio, .. } = cmd {
                        *ratio = Some(x);
                    }
                });
                one(ui, "Attack", c.attack_ms, 1.0, 100.0, 30.0, format!("{:.0} ms", c.attack_ms), true, &|cmd, x| {
                    if let Command::SetCompressor { attack_ms, .. } = cmd {
                        *attack_ms = Some(x);
                    }
                });
                one(ui, "Release", c.release_ms, 50.0, 1000.0, 200.0, format!("{:.0} ms", c.release_ms), true, &|cmd, x| {
                    if let Command::SetCompressor { release_ms, .. } = cmd {
                        *release_ms = Some(x.round());
                    }
                });
                one(ui, "Make-up", c.makeup_db, 0.0, 12.0, 0.0, format!("{:+.1} dB", c.makeup_db), false, &|cmd, x| {
                    if let Command::SetCompressor { makeup_db, .. } = cmd {
                        *makeup_db = Some(x);
                    }
                });
            });
            dim(ui, t, "After the EQ, before the fader. Heard as you move it while the song plays.");
        });
        ui.add_space(crate::CARD_GAP);
    }

    // ── De-esser ──
    let deess = tr.strip.deess;
    if sound && !tr.is_midi() {
        card(ui, t, |ui| {
            ui.horizontal(|ui| {
                widgets::card_fold(ui, t, "De-esser", deess.is_some());
                let text = match deess {
                    Some(d) => format!("up to {:.0} dB off above {:.1} kHz", d.amount_db, d.freq_hz / 1000.0),
                    None => "off".into(),
                };
                ui.label(RichText::new(text).font(fonts::ui(12.0)).color(t.dim));
            });
            if widgets::folded(ui) {
                return;
            }
            let set = |on: Option<bool>| Command::SetDeEsser { track: name.clone(), on, freq_hz: None, amount_db: None };
            let d = deess.unwrap_or_default();
            let color = if deess.is_some() { v.color } else { t.dim };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.vertical(|ui| {
                    ui.add_space(34.0);
                    if widgets::fl_button(ui, t, "De-esser", Some(deess.is_some()), if deess.is_some() { crate::fl::Face::On } else { crate::fl::Face::Up }, 24.0).on_hover_text("Turn the \"s\" and \"sh\" sounds down, and nothing else").clicked() {
                        out.push(Action::Run(set(Some(deess.is_none()))));
                    }
                });
                if let Some(x) = knob(ui, t, "Amount", d.amount_db, 1.0, 18.0, 8.0, &format!("{:.1} dB", d.amount_db), color) {
                    let mut cmd = set(None);
                    if let Command::SetDeEsser { amount_db, .. } = &mut cmd {
                        *amount_db = Some((x * 2.0).round() / 2.0);
                    }
                    out.push(Action::Run(cmd));
                }
                if let Some(x) = knob(ui, t, "From", d.freq_hz, 3000.0, 10_000.0, 6000.0, &format!("{:.1} kHz", d.freq_hz / 1000.0), color) {
                    let mut cmd = set(None);
                    if let Command::SetDeEsser { freq_hz, .. } = &mut cmd {
                        *freq_hz = Some((x / 100.0).round() * 100.0);
                    }
                    out.push(Action::Run(cmd));
                }
            });
            dim(ui, t, "After the compressor. Only the top of the sound is turned down, and only while an \"s\" is most of what is heard; vowels pass as they are.");
        });
        ui.add_space(crate::CARD_GAP);
    }

    // ── Level: the track's fader, pan and spread ──
    // A keyboard or drum track's sound is shaped in one place: these show in Sound too.
    let in_sound = sound;
    let sound = sound && !tr.is_midi();
    if !sound {
        card(ui, t, |ui| {
            ui.horizontal(|ui| {
                widgets::card_fold(ui, t, "Level", true);
                ui.label(RichText::new(format!("{:+.1} dB · pan {}{}", tr.gain_db, aquafire_studio_model::pan_label(tr.pan), if tr.strip.spread > 0.0 { format!(" · spread {:.0}%", tr.strip.spread * 100.0) } else { String::new() }).replace('-', "−")).font(fonts::ui(12.0)).color(t.dim));
            });
            if widgets::folded(ui) {
                return;
            }
            ui.horizontal(|ui| {
                if let Some(db) = knob(ui, t, "Level", tr.gain_db, -40.0, 12.0, 0.0, &format!("{:+.1} dB", tr.gain_db).replace('-', "−"), v.color) {
                    out.push(Action::Run(Command::SetGain { track: name.clone(), db }));
                }
                if let Some(pan) = knob(ui, t, "Pan", tr.pan, -1.0, 1.0, 0.0, &aquafire_studio_model::pan_label(tr.pan), v.color) {
                    out.push(Action::Run(Command::SetPan { track: name.clone(), pan }));
                }
                let spread = (tr.strip.spread * 100.0).round();
                if let Some(x) = knob(ui, t, "Spread", spread, 0.0, 100.0, 0.0, &if spread > 0.0 { format!("{spread:.0}%") } else { "off".into() }, if spread > 0.0 { v.color } else { t.dim })
                    && x.round() != spread
                {
                    out.push(Action::Run(Command::SetSpread { track: name.clone(), percent: x.round() }));
                }
            });
        });
        ui.add_space(crate::CARD_GAP);
    }

    // ── Harmony: what a harmony track sings ──
    if let (Some(h), false) = (&tr.harmony, sound) {
        card(ui, t, |ui| {
            ui.horizontal(|ui| {
                widgets::card_fold(ui, t, "Harmony", true);
                let of = v.song.track(h.of).map_or("a track that is gone", |o| o.name.as_str());
                ui.label(RichText::new(format!("{of} · {}", h.describe())).font(fonts::ui(12.0)).color(t.dim));
            });
            if widgets::folded(ui) {
                return;
            }
            let set = || Command::SetHarmony { track: name.clone(), steps: None, semitones: None, key: None, from: None, to: None, silent: false, whole: false, voice: None };
            let at = |s: f64| Some(Pos::At(format!("{s:.4}s")));
            const SINGING: &str = "Singing the harmony…";
            ui.label(crate::fl::caps(ui.painter(), if v.range.is_some() { "The selected stretch sings" } else { "It sings" }, 10.0, t.dim));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (label, n) in [("Octave below", -7), ("5th below", -4), ("4th below", -3), ("3rd below", -2), ("3rd above", 2), ("4th above", 3), ("5th above", 4), ("6th above", 5), ("Octave above", 7)] {
                    let on = v.range.is_none() && h.semitones.is_none() && h.steps == n;
                    if crate::tone::toggle_chip(ui, t, label, on) && !on {
                        let mut cmd = set();
                        if let Command::SetHarmony { steps, from, to, .. } = &mut cmd {
                            *steps = Some(n);
                            if let Some((a, b)) = v.range {
                                (*from, *to) = (at(a), at(b));
                            }
                        }
                        out.push(Action::Slow(cmd, SINGING));
                    }
                }
                if let Some((a, b)) = v.range
                    && crate::tone::toggle_chip(ui, t, "Nothing", false)
                {
                    let mut cmd = set();
                    if let Command::SetHarmony { from, to, silent, .. } = &mut cmd {
                        (*from, *to, *silent) = (at(a), at(b), true);
                    }
                    out.push(Action::Slow(cmd, SINGING));
                }
            });
            ui.add_space(4.0);
            ui.label(crate::fl::caps(ui.painter(), "Key", 10.0, t.dim));
            let (tonic, minor) = h.key.split_once(' ').map_or((h.key.as_str(), false), |(a, b)| (a, b == "minor"));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let mut pick = |ui: &mut Ui, label: &str, on: bool, key: String| {
                    if crate::tone::toggle_chip(ui, t, label, on) && !on {
                        let mut cmd = set();
                        if let Command::SetHarmony { key: k, .. } = &mut cmd {
                            *k = Some(key);
                        }
                        out.push(Action::Slow(cmd, SINGING));
                    }
                };
                for n in ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"] {
                    pick(ui, n, n == tonic, format!("{n} {}", if minor { "minor" } else { "major" }));
                }
                ui.add_space(6.0);
                pick(ui, "major", !minor, format!("{tonic} major"));
                pick(ui, "minor", minor, format!("{tonic} minor"));
            });
            ui.add_space(4.0);
            for p in &h.parts {
                let what = p.steps.map_or("nothing".to_string(), aquafire_studio_model::harmony::interval_name);
                dim(ui, t, &format!("Bars {}–{}: {what}", aquafire_studio_engine::fmt_bar(v.song.s_to_bar(p.from_s)), aquafire_studio_engine::fmt_bar(v.song.s_to_bar(p.to_s))));
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (label, voice) in [("A second voice", true), ("An exact copy", false)] {
                    if crate::tone::toggle_chip(ui, t, label, h.voice == voice) && h.voice != voice {
                        let mut cmd = set();
                        if let Command::SetHarmony { voice: to, .. } = &mut cmd {
                            *to = Some(voice);
                        }
                        out.push(Action::Slow(cmd, SINGING));
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if widgets::pill_small(ui, t, "Sing it again").on_hover_text("Makes the harmony again from its track as it is now: after a new take or an edit to the line").clicked() {
                    out.push(Action::Slow(set(), SINGING));
                }
                if !h.parts.is_empty() && widgets::pill_small(ui, t, "One harmony all through").on_hover_text("Forgets the stretches that sing something else or nothing").clicked() {
                    let mut cmd = set();
                    if let Command::SetHarmony { whole, .. } = &mut cmd {
                        *whole = true;
                    }
                    out.push(Action::Slow(cmd, SINGING));
                }
            });
            dim(ui, t, "Select a stretch in the lanes to give just that part another interval, or nothing. The key decides which notes a third or a fifth lands on: if notes sound wrong, try the song's other likely keys.");
        });
        ui.add_space(crate::CARD_GAP);
    }

    // ── Tune: pitch correction against the part sung in tune ──
    let sung = matches!(tr.role, aquafire_studio_model::Role::LeadVocal | aquafire_studio_model::Role::BackingVocal);
    if !sound && !tr.is_midi() && (sung || tr.tune.is_some()) {
        let tune = tr.tune.as_ref();
        card(ui, t, |ui| {
            ui.horizontal(|ui| {
                widgets::card_fold(ui, t, "Tune", tune.is_some());
                let text = match tune {
                    Some(n) => n.describe(v.song.track(n.to).map_or("a track that is gone", |o| o.name.as_str())),
                    None => "off".into(),
                };
                ui.label(RichText::new(text).font(fonts::ui(12.0)).color(t.dim));
            });
            if widgets::folded(ui) {
                return;
            }
            const TUNING: &str = "Tuning…";
            let set = |on: Option<bool>, to: Option<&str>, amount: Option<f32>| Command::Tune { track: name.clone(), on, to: to.map(String::from), amount, key: None };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if crate::tone::toggle_chip(ui, t, "On", tune.is_some()) {
                    out.push(if tune.is_some() { Action::Run(set(Some(false), None, None)) } else { Action::Slow(set(None, None, None), TUNING) });
                }
                ui.add_space(6.0);
                for percent in [25.0, 50.0, 75.0, 100.0f32] {
                    let on = tune.is_some_and(|n| (n.amount * 100.0 - percent).abs() < 0.5);
                    if crate::tone::toggle_chip(ui, t, &format!("{percent:.0}%"), on) && !on {
                        out.push(Action::Slow(set(None, None, Some(percent)), TUNING));
                    }
                }
                if tune.is_some() {
                    ui.add_space(6.0);
                    if crate::tone::toggle_chip(ui, t, "Edit notes", false) {
                        out.push(Action::Notes);
                    }
                }
            });
            // What it can follow: the other sung audio tracks that are not made from one.
            let others: Vec<&Track> = v.song.tracks.iter().filter(|o| o.id != tr.id && !o.is_midi() && o.harmony.is_none() && matches!(o.role, aquafire_studio_model::Role::LeadVocal | aquafire_studio_model::Role::BackingVocal)).collect();
            if !others.is_empty() {
                ui.label(crate::fl::caps(ui.painter(), "It follows", 10.0, t.dim));
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for o in others {
                        let on = tune.is_some_and(|n| n.to == o.id);
                        if crate::tone::toggle_chip(ui, t, &o.name, on) && !on {
                            out.push(Action::Slow(set(None, Some(&o.name), None), TUNING));
                        }
                    }
                });
            }
            dim(ui, t, "Each note is moved to where the followed track sings it (the vocal stem; it can stay muted), in any octave. Your own vibrato, slides and timing stay. New takes are tuned as they are recorded.");
        });
        ui.add_space(crate::CARD_GAP);
    }

    // ── Echo ──
    let echo = tr.strip.echo;
    if !sound {
        card(ui, t, |ui| {
            ui.horizontal(|ui| {
                widgets::card_fold(ui, t, "Echo", echo.is_some());
                let text = match echo {
                    Some(e) => format!("{} · {:+.1} dB{}", e.note(), e.level_db, if e.stereo { " · stereo" } else { "" }).replace('-', "−"),
                    None => "off".into(),
                };
                ui.label(RichText::new(text).font(fonts::ui(12.0)).color(t.dim));
            });
            if widgets::folded(ui) {
                return;
            }
            let set = |on: Option<bool>| Command::SetEcho { track: name.clone(), on, beats: None, feedback: None, level_db: None, high_cut_hz: None, stereo: None };
            let e = echo.unwrap_or_default();
            let color = if echo.is_some() { v.color } else { t.dim };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if crate::tone::toggle_chip(ui, t, "On", echo.is_some()) {
                    out.push(Action::Run(set(Some(echo.is_none()))));
                }
                ui.add_space(6.0);
                for (label, beats) in [("1/16", 0.25), ("1/8", 0.5), ("dotted 1/8", 0.75), ("1/4", 1.0), ("1/2", 2.0)] {
                    let on = echo.is_some() && (e.beats - beats).abs() < 1e-3;
                    if crate::tone::toggle_chip(ui, t, label, on) && !on {
                        let mut cmd = set(None);
                        if let Command::SetEcho { beats: b, .. } = &mut cmd {
                            *b = Some(beats);
                        }
                        out.push(Action::Run(cmd));
                    }
                }
                ui.add_space(6.0);
                if crate::tone::toggle_chip(ui, t, "Stereo", echo.is_some() && e.stereo) {
                    let mut cmd = set(None);
                    if let Command::SetEcho { stereo, .. } = &mut cmd {
                        *stereo = Some(!(echo.is_some() && e.stereo));
                    }
                    out.push(Action::Run(cmd));
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if let Some(x) = knob(ui, t, "Level", e.level_db, -40.0, 0.0, -14.0, &format!("{:+.1} dB", e.level_db).replace('-', "−"), color) {
                    let mut cmd = set(None);
                    if let Command::SetEcho { level_db, .. } = &mut cmd {
                        *level_db = Some((x * 2.0).round() / 2.0);
                    }
                    out.push(Action::Run(cmd));
                }
                if let Some(x) = knob(ui, t, "Repeats", e.feedback, 0.0, 0.9, 0.3, &format!("{:.0}%", e.feedback * 100.0), color) {
                    let mut cmd = set(None);
                    if let Command::SetEcho { feedback, .. } = &mut cmd {
                        *feedback = Some((x * 100.0).round() / 100.0);
                    }
                    out.push(Action::Run(cmd));
                }
                if let Some(x) = knob(ui, t, "Tone", e.high_cut_hz, 500.0, 16_000.0, 4000.0, &format!("{:.1} kHz", e.high_cut_hz / 1000.0), color) {
                    let mut cmd = set(None);
                    if let Command::SetEcho { high_cut_hz, .. } = &mut cmd {
                        *high_cut_hz = Some((x / 100.0).round() * 100.0);
                    }
                    out.push(Action::Run(cmd));
                }
            });
            dim(ui, t, "Repeats of this track in time with the song, after its compressor; they go to its reverb send too. Tone makes the repeats darker than the track. Stereo sends them from side to side, left first.");
        });
        ui.add_space(crate::CARD_GAP);
    }

    // ── Reverb ──
    let (send, r) = (tr.strip.send_db, v.song.reverb);
    if !sound {
        card(ui, t, |ui| {
            ui.horizontal(|ui| {
                widgets::card_fold(ui, t, "Reverb", send.is_some());
                let text = match send {
                    Some(db) => format!("send {db:+.1} dB · {}", r.kind.label()),
                    None => "no send".into(),
                };
                ui.label(RichText::new(text).font(fonts::ui(12.0)).color(t.dim));
            });
            if widgets::folded(ui) {
                return;
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let shown = send.unwrap_or(SEND_MIN - 1.0);
                let text = send.map_or("off".to_string(), |db| format!("{db:+.1} dB"));
                if let Some(x) = knob(ui, t, "Send", shown, SEND_MIN - 1.0, 6.0, -12.0, &text, if send.is_some() { v.color } else { t.dim }) {
                    let db = (x >= SEND_MIN - 0.5).then(|| ((x * 2.0).round() / 2.0).max(SEND_MIN));
                    if db != send {
                        out.push(Action::Run(Command::SetSend { track: name.clone(), db }));
                    }
                }
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.add_space(6.0);
                    ui.label(crate::fl::caps(ui.painter(), "The song's reverb", 10.0, t.dim));
                    ui.horizontal_wrapped(|ui| {
                        for k in ReverbKind::ALL {
                            let on = r.kind == k;
                            if crate::tone::toggle_chip(ui, t, k.label(), on) && !on {
                                let mut cmd = reverb();
                                if let Command::SetReverb { kind, .. } = &mut cmd {
                                    *kind = Some(k.label().to_lowercase());
                                }
                                out.push(Action::Run(cmd));
                            }
                        }
                    });
                });
            });
            // A send that moves through the song (a swell): said here, and cleared.
            if !tr.strip.send_rides.is_empty() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("send moves · {} points", tr.strip.send_rides.len())).font(fonts::ui(12.0)).color(t.dim));
                    if crate::tone::toggle_chip(ui, t, "Steady", false) {
                        out.push(Action::Run(Command::SetSendRides { track: name.clone(), points: Vec::new() }));
                    }
                });
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let color = t.accent;
                let gated = r.kind == ReverbKind::Gated;
                let (lo, hi, label) = if gated { (0.2, 1.0, "Gate") } else { (0.2, 8.0, "Decay") };
                let text = if gated { format!("{:.0} ms", r.decay_s * 1000.0) } else { format!("{:.1} s", r.decay_s) };
                if let Some(x) = knob(ui, t, label, r.decay_s, lo, hi, r.kind.defaults().0.max(lo), &text, color) {
                    let mut cmd = reverb();
                    if let Command::SetReverb { decay_s, .. } = &mut cmd {
                        *decay_s = Some((x * 20.0).round() / 20.0);
                    }
                    out.push(Action::Run(cmd));
                }
                if let Some(x) = knob(ui, t, "Pre-delay", r.predelay_ms, 0.0, 120.0, r.kind.defaults().1, &format!("{:.0} ms", r.predelay_ms), color) {
                    let mut cmd = reverb();
                    if let Command::SetReverb { predelay_ms, .. } = &mut cmd {
                        *predelay_ms = Some(x.round());
                    }
                    out.push(Action::Run(cmd));
                }
                if let Some(x) = knob(ui, t, "Tone", r.tone, 0.0, 1.0, 0.5, if r.tone < 0.34 { "dark" } else if r.tone > 0.66 { "bright" } else { "warm" }, color) {
                    let mut cmd = reverb();
                    if let Command::SetReverb { tone, .. } = &mut cmd {
                        *tone = Some((x * 100.0).round() / 100.0);
                    }
                    out.push(Action::Run(cmd));
                }
                if let Some(x) = knob(ui, t, "Level", r.level_db, -24.0, 12.0, 0.0, &format!("{:+.1} dB", r.level_db), color) {
                    let mut cmd = reverb();
                    if let Command::SetReverb { level_db, .. } = &mut cmd {
                        *level_db = Some((x * 2.0).round() / 2.0);
                    }
                    out.push(Action::Run(cmd));
                }
            });
            dim(ui, t, "Send is this track's; the reverb itself is one for the whole song, so every track sits in the same room. Heard as you move it while the song plays.");
        });
        ui.add_space(crate::CARD_GAP);
    }

    // ── Volume line ──
    let rides = &tr.strip.rides;
    if !in_sound {
        card(ui, t, |ui| {
            ui.horizontal(|ui| {
                widgets::card_fold(ui, t, "Volume line", true);
                ui.label(RichText::new(tr.strip.summary()).font(fonts::ui(12.0)).color(t.dim));
            });
            if widgets::folded(ui) {
                return;
            }
            let at = |s: f64| Pos::At(format!("{s:.4}s"));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if widgets::fl_button(ui, t, "Draw in lane", Some(v.editing), if v.editing { crate::fl::Face::On } else { crate::fl::Face::Up }, 24.0)
                    .on_hover_text("Edit this track's level through the song in its lane: time runs down, louder is to the right, the dashed line is the fader's own level.\nClick to add a point · drag a point to move it (Shift: off the beat) · right-click a point to remove it")
                    .clicked()
                {
                    out.push(Action::Edit(!v.editing));
                }
                let ride = |from_db: Option<f32>, to_db: f32| v.range.map(|(a, b)| Command::RideVolume { track: name.clone(), from: at(a), to: at(b), from_db, to_db });
                let need = "Select a stretch in the track's lane first (or set a loop)";
                for (label, tip, cmd) in [
                    ("Fade in", "From silence up to the fader's level over the selected stretch", ride(Some(RIDE_OFF_DB), 0.0)),
                    ("Fade out", "Down to silence over the selected stretch", ride(None, RIDE_OFF_DB)),
                    ("−3 dB", "The selected stretch 3 dB quieter, the rest as it was", ride(Some(-3.0), -3.0)),
                    ("+3 dB", "The selected stretch 3 dB louder, the rest as it was", ride(Some(3.0), 3.0)),
                ] {
                    let b = ui.add_enabled_ui(cmd.is_some(), |ui| widgets::fl_button(ui, t, label, None, crate::fl::Face::Up, 24.0)).inner;
                    if b.on_hover_text(tip).on_disabled_hover_text(need).clicked()
                        && let Some(c) = cmd
                    {
                        out.push(Action::Run(c));
                    }
                }
                if !rides.is_empty() && widgets::fl_button(ui, t, "Clear", None, crate::fl::Face::Up, 24.0).on_hover_text("Remove the whole volume line (undo brings it back)").clicked() {
                    out.push(Action::Run(Command::SetRides { track: name.clone(), points: Vec::new(), stroke: None }));
                }
            });
            dim(ui, t, "The level changing through the song, on top of the fader: fades, a solo lifted, a part tucked under the vocal.");
        });
    }
    out
}

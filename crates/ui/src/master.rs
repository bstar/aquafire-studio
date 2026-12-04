//! The Master cards (Mix mode): what the whole mix goes through after the tracks are added
//! up. Level and limiter in one card with the meters, the mix's own EQ in the next.

use crate::fonts;
use crate::theme::Theme;
use crate::tone::{dim, knob};
use crate::widgets::{self, card};
use aquafire_studio_engine::Command;
use aquafire_studio_model::Master;
use eframe::egui::{RichText, Ui};

pub struct View<'a> {
    pub t: &'a Theme,
    pub master_db: f32,
    pub master: &'a Master,
    pub sample_rate: u32,
    /// The output's peak (0..1, with the meter's decay).
    pub peak: f32,
    /// Loudness of the last 3 s, LUFS.
    pub lufs: Option<f32>,
    /// How much the limiter is turning the mix down, dB.
    pub reduction_db: f32,
    /// How much the compressor is turning the mix down, dB.
    pub squeeze_db: f32,
    pub playing: bool,
}

/// The name `set_eq` knows the mix's EQ by.
const NAME: &str = "master";

fn limiter() -> Command {
    Command::SetMasterLimiter { on: None, push_db: None, ceiling_db: None, release_ms: None }
}

fn compressor() -> Command {
    Command::SetMasterCompressor { on: None, threshold_db: None, ratio: None, attack_ms: None, release_ms: None, makeup_db: None }
}

pub fn cards(ui: &mut Ui, v: &View, eq_ui: &mut crate::eq::State) -> Vec<Command> {
    let t = v.t;
    let mut out = Vec::new();
    let l = v.master.limiter;
    let c = v.master.compressor;
    card(ui, t, |ui| {
        ui.horizontal(|ui| {
            widgets::card_fold(ui, t, "Master", true);
            ui.label(RichText::new(format!("{:+.1} dB · compressor {} · limiter {}", v.master_db, if c.on { "on" } else { "off" }, if l.on { "on" } else { "off" })).font(fonts::ui(12.0)).color(t.dim));
        });
        if widgets::folded(ui) {
            return;
        }
        // The meters: what leaves the master right now.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let peak_db = 20.0 * v.peak.max(1e-4).log10();
            let quiet = !v.playing && v.peak < 1e-4;
            let peak = if quiet { "—".to_string() } else { format!("{peak_db:+.1} dB") };
            widgets::readout_fixed(ui, t, "PEAK", &peak, if peak_db > -0.9 && !quiet { t.orange } else { t.lt }, "−00.0 dB", "The loudest moment of the output just now. 0 dB is full scale.");
            let loud = match v.lufs.filter(|x| *x > -69.0 && v.playing) {
                Some(x) => format!("{x:.1} LUFS"),
                None => "—".to_string(),
            };
            widgets::readout_fixed(ui, t, "LOUDNESS (3 s)", &loud, t.lt, "−00.0 LUFS", "How loud the last 3 seconds are to the ear. Finished rock and metal sits around −9 to −12 in its loud parts; streaming services play songs at about −14 overall.");
            let sq = if c.on { format!("−{:.1} dB", v.squeeze_db.max(0.0)) } else { "off".to_string() };
            widgets::readout_fixed(ui, t, "COMPRESSING", &sq, if v.squeeze_db > 6.0 { t.orange } else { t.lt }, "−00.0 dB", "How much the compressor is turning the mix down. 1 to 3 dB in the loud parts is the usual glue; much more pumps.");
            let red = if l.on { format!("−{:.1} dB", v.reduction_db.max(0.0)) } else { "off".to_string() };
            widgets::readout_fixed(ui, t, "LIMITING", &red, if v.reduction_db > 6.0 { t.orange } else { t.lt }, "−00.0 dB", "How much the limiter is turning the peaks down. Up to 3 or 4 dB is hard to hear; much more starts to sound squashed.");
        });
        ui.add_space(4.0);
        // The compressor.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.vertical(|ui| {
                ui.add_space(34.0);
                if widgets::fl_button(ui, t, "Compressor", Some(c.on), if c.on { crate::fl::Face::On } else { crate::fl::Face::Up }, 24.0).on_hover_text("Turn the mix down gently while it is above the threshold, so loud and quiet parts sit closer together").clicked() {
                    let mut cmd = compressor();
                    if let Command::SetMasterCompressor { on, .. } = &mut cmd {
                        *on = Some(!c.on);
                    }
                    out.push(cmd);
                }
            });
            let color = if c.on { t.accent } else { t.dim };
            let mut one = |ui: &mut Ui, label: &str, val: f32, lo: f32, hi: f32, def: f32, text: String, log: bool, set: &dyn Fn(&mut Command, f32)| {
                let (val, lo, hi, def) = if log { (val.ln(), lo.ln(), hi.ln(), def.ln()) } else { (val, lo, hi, def) };
                if let Some(x) = knob(ui, t, label, val, lo, hi, def, &text, color) {
                    let x = if log { x.exp() } else { x };
                    let mut cmd = compressor();
                    set(&mut cmd, (x * 10.0).round() / 10.0);
                    out.push(cmd);
                }
            };
            one(ui, "Threshold", c.threshold_db, -40.0, 0.0, -18.0, format!("{:.1} dB", c.threshold_db), false, &|cmd, x| {
                if let Command::SetMasterCompressor { threshold_db, .. } = cmd {
                    *threshold_db = Some(x);
                }
            });
            one(ui, "Ratio", c.ratio, 1.0, 10.0, 2.0, format!("{:.1}:1", c.ratio), true, &|cmd, x| {
                if let Command::SetMasterCompressor { ratio, .. } = cmd {
                    *ratio = Some(x);
                }
            });
            one(ui, "Attack", c.attack_ms, 1.0, 100.0, 30.0, format!("{:.0} ms", c.attack_ms), true, &|cmd, x| {
                if let Command::SetMasterCompressor { attack_ms, .. } = cmd {
                    *attack_ms = Some(x);
                }
            });
            one(ui, "Release", c.release_ms, 50.0, 1000.0, 200.0, format!("{:.0} ms", c.release_ms), true, &|cmd, x| {
                if let Command::SetMasterCompressor { release_ms, .. } = cmd {
                    *release_ms = Some(x.round());
                }
            });
            one(ui, "Make-up", c.makeup_db, 0.0, 12.0, 0.0, format!("{:+.1} dB", c.makeup_db), false, &|cmd, x| {
                if let Command::SetMasterCompressor { makeup_db, .. } = cmd {
                    *makeup_db = Some(x);
                }
            });
        });
        // Level and the limiter.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if let Some(db) = knob(ui, t, "Level", v.master_db, -24.0, 6.0, -6.0, &format!("{:+.1} dB", v.master_db), t.accent) {
                out.push(Command::SetMasterGain { db: (db * 10.0).round() / 10.0 });
            }
            ui.vertical(|ui| {
                ui.add_space(34.0);
                if widgets::fl_button(ui, t, "Limiter", Some(l.on), if l.on { crate::fl::Face::On } else { crate::fl::Face::Up }, 24.0).on_hover_text("Hold the mix under the ceiling, and let Push make it louder").clicked() {
                    let mut c = limiter();
                    if let Command::SetMasterLimiter { on, .. } = &mut c {
                        *on = Some(!l.on);
                    }
                    out.push(c);
                }
            });
            let color = if l.on { t.accent } else { t.dim };
            if let Some(x) = knob(ui, t, "Push", l.push_db, 0.0, 18.0, 0.0, &format!("{:+.1} dB", l.push_db), color) {
                let mut c = limiter();
                if let Command::SetMasterLimiter { push_db, .. } = &mut c {
                    *push_db = Some((x * 10.0).round() / 10.0);
                }
                out.push(c);
            }
            if let Some(x) = knob(ui, t, "Ceiling", l.ceiling_db, -6.0, 0.0, -1.0, &format!("{:.1} dB", l.ceiling_db), color) {
                let mut c = limiter();
                if let Command::SetMasterLimiter { ceiling_db, .. } = &mut c {
                    *ceiling_db = Some((x * 10.0).round() / 10.0);
                }
                out.push(c);
            }
            if let Some(x) = knob(ui, t, "Release", l.release_ms.ln(), 20f32.ln(), 1000f32.ln(), 150f32.ln(), &format!("{:.0} ms", l.release_ms), color) {
                let mut c = limiter();
                if let Command::SetMasterLimiter { release_ms, .. } = &mut c {
                    *release_ms = Some(x.exp().round());
                }
                out.push(c);
            }
        });
        dim(ui, t, "The whole mix goes through the Master EQ, then the compressor, Level and the limiter. Playback and a bounce of the mix use it; single tracks and stems do not.");
    });
    ui.add_space(crate::CARD_GAP);
    out.extend(crate::eq::card_for(ui, t, &v.master.eq, NAME, u32::MAX, "Master EQ", "Heard at once.", t.accent, v.sample_rate, eq_ui));
    out
}

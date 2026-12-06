//! The Tape card: a track's tape machine (any kind of track), before its EQ.

use crate::fonts;
use crate::theme::Theme;
use crate::tone::{dim, knob};
use crate::widgets::{self, card};
use aquafire_studio_engine::Command;
use aquafire_studio_model::{TAPE_SPEEDS, Tape, Track};
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};

pub(crate) fn set(track: &str) -> Command {
    Command::SetTape { track: track.to_string(), on: None, drive: None, saturation: None, bias: None, speed_ips: None, warmth: None, wow: None, flutter: None, hiss: None, mix: None, level_db: None, reset: false }
}

/// What the machine shows of the song right now.
pub struct Now<'a> {
    pub playing: bool,
    pub play_s: f64,
    pub len_s: f64,
    /// What the track plays at the playhead, for the meters; `None` between clips.
    pub src: Option<Src<'a>>,
}

/// The audio under the playhead.
pub struct Src<'a> {
    /// Which audio: the track, and the take when it is one.
    pub key: (u32, Option<u32>),
    /// Where in that audio the playhead is, seconds.
    pub at_s: f64,
    /// The clip's own gain.
    pub gain: f32,
    /// The audio itself; without it the levels read before are used.
    pub audio: Option<&'a std::sync::Arc<aquafire_studio_project::Audio>>,
}

/// Meter levels a second: each is the average size of the signal over 5 ms, per channel.
const VU_PER_SEC: usize = 200;
/// The level that reads 0 VU (where the scale turns red), dBFS RMS.
const VU_ZERO_DBFS: f32 = -18.0;
/// Where 0 VU is on the scale, as a share of the needle's sweep.
const VU_ZERO_AT: f32 = 0.64;

type Levels = std::sync::Arc<Vec<Vec<f32>>>;

/// The average rectified level of each channel, `VU_PER_SEC` a second: what a VU meter's
/// movement is driven by.
fn levels(audio: &aquafire_studio_project::Audio) -> Vec<Vec<f32>> {
    let per = (audio.sample_rate as usize / VU_PER_SEC).max(1);
    audio.channels.iter().map(|c| c.chunks(per).map(|b| b.iter().map(|x| x.abs()).sum::<f32>() / b.len() as f32).collect()).collect()
}

/// Where a VU needle stands at `at_s`, as a share of its sweep: the levels before it through
/// the movement of a real meter (99% of a steady tone in 0.3 s, a slight overshoot, the same
/// way back). The scale is even in volts, as a VU scale is.
fn needle(levels: &[f32], at_s: f64, gain: f32) -> f32 {
    const ZETA: f32 = 0.8;
    const OMEGA: f32 = 15.9;
    let dt = 1.0 / VU_PER_SEC as f32;
    let end = ((at_s.max(0.0) * VU_PER_SEC as f64) as usize).min(levels.len());
    // 1.5 s back is long enough for the movement to have forgotten what came before.
    let (mut x, mut v) = (0.0f32, 0.0f32);
    for l in &levels[end.saturating_sub(VU_PER_SEC * 3 / 2)..end] {
        v += (OMEGA * OMEGA * (l - x) - 2.0 * ZETA * OMEGA * v) * dt;
        x += v * dt;
    }
    // A sine's average is 0.9 of its RMS; a VU scale is marked for sines.
    let zero = 10f32.powf(VU_ZERO_DBFS / 20.0) * 0.9003;
    (VU_ZERO_AT * x.max(0.0) * gain / zero).min(1.04)
}

/// The machine picture's own size and where its parts are, in the picture's pixels.
const PIC: Vec2 = Vec2::new(1396.0, 1055.0);
const HUBS: [Pos2; 2] = [Pos2::new(310.0, 226.0), Pos2::new(1086.0, 226.0)];
const REEL_R: f32 = 205.0;
/// The wound tape on a reel, as a share of the reel's radius: empty and full.
const PACK: (f32, f32) = (0.36, 0.92);
/// The tape's way from the left reel to the right one: tension arm, guides, heads, capstan.
const PATH: [Pos2; 13] = [
    Pos2::new(186.0, 459.0),
    Pos2::new(253.0, 564.0),
    Pos2::new(269.0, 570.0),
    Pos2::new(369.0, 568.0),
    Pos2::new(446.0, 576.0),
    Pos2::new(534.0, 585.0),
    Pos2::new(824.0, 585.0),
    Pos2::new(934.0, 564.0),
    Pos2::new(984.0, 558.0),
    Pos2::new(1029.0, 566.0),
    Pos2::new(1129.0, 571.0),
    Pos2::new(1147.0, 559.0),
    Pos2::new(1210.0, 459.0),
];
const LAMPS: [Pos2; 2] = [Pos2::new(287.0, 756.0), Pos2::new(1106.0, 756.0)];
/// The two meters: the window and the needle's pivot under it.
const METERS: [(Rect, Pos2); 2] = [
    (Rect { min: Pos2::new(423.0, 720.0), max: Pos2::new(678.0, 856.0) }, Pos2::new(549.0, 885.0)),
    (Rect { min: Pos2::new(718.0, 720.0), max: Pos2::new(973.0, 856.0) }, Pos2::new(844.0, 885.0)),
];

/// The pictures, scaled for a machine `px` screen pixels wide.
#[derive(Clone)]
struct Art {
    px: usize,
    machine: egui::TextureHandle,
    reel: egui::TextureHandle,
    lamp: egui::TextureHandle,
}

fn art(ctx: &egui::Context, width: f32) -> Art {
    static SRC: std::sync::OnceLock<[egui::ColorImage; 3]> = std::sync::OnceLock::new();
    let px = (width * ctx.pixels_per_point()).round().max(1.0) as usize;
    let id = egui::Id::unique("tape_art");
    if let Some(a) = ctx.data(|d| d.get_temp::<Art>(id)).filter(|a| a.px == px) {
        return a;
    }
    let src = SRC.get_or_init(|| {
        [
            crate::stage::picture(include_bytes!("../../../assets/tape/machine.png")),
            crate::stage::picture(include_bytes!("../../../assets/tape/reel.png")),
            crate::stage::picture(include_bytes!("../../../assets/tape/lamp.png")),
        ]
    });
    let k = px as f32 / PIC.x;
    let side = |s: f32| (s * k).round().max(1.0) as usize;
    let o = egui::TextureOptions::LINEAR;
    let a = Art {
        px,
        machine: ctx.load_texture("tape-machine", crate::stage::shrink(&src[0], px, side(PIC.y)), o),
        reel: ctx.load_texture("tape-reel", crate::stage::shrink(&src[1], side(REEL_R * 2.0), side(REEL_R * 2.0)), o),
        lamp: ctx.load_texture("tape-lamp", crate::stage::shrink(&src[2], side(44.0), side(44.0)), o),
    };
    ctx.data_mut(|d| d.insert_temp(id, a.clone()));
    a
}

/// A picture drawn in `rect`, turned by `angle` about the middle of it.
fn stamp(p: &egui::Painter, tex: &egui::TextureHandle, rect: Rect, angle: f32, tint: Color32) {
    let mut m = egui::Mesh::with_texture(tex.id());
    m.add_rect_with_uv(rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), tint);
    if angle != 0.0 {
        m.rotate(egui::emath::Rot2::from_angle(angle), rect.center());
    }
    p.add(egui::Shape::mesh(m));
}

/// Where the tape touches a reel's wound tape (centre `c`, radius `r`) on its way to `to`:
/// the outer side, left for the left reel.
fn tangent(c: Pos2, r: f32, to: Pos2, left: bool) -> Pos2 {
    let d = to - c;
    let (phi, al) = (d.y.atan2(d.x), (r / d.length().max(r)).acos());
    let at = |a: f32| c + Vec2::new(a.cos(), a.sin()) * r;
    let (a, b) = (at(phi + al), at(phi - al));
    if (a.x < b.x) == left { a } else { b }
}

/// The point `s` along a line of points.
fn along(pts: &[Pos2], mut s: f32) -> Pos2 {
    for w in pts.windows(2) {
        let l = w[0].distance(w[1]);
        if s <= l {
            return w[0] + (w[1] - w[0]) * (s / l.max(1e-3));
        }
        s -= l;
    }
    pts[pts.len() - 1]
}

/// The machine: the reels turn with the song (the left one empties onto the right one, a
/// fuller reel turning slower), the tape runs over the heads and the meters follow the track.
fn machine(ui: &mut Ui, tape: &Tape, track: u32, width: f32, now: &Now) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, (width * PIC.y / PIC.x).round()), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let art = art(ui.ctx(), width);
    let p = ui.painter_at(rect);
    let k = width / PIC.x;
    let at = |q: Pos2| rect.min + q.to_vec2() * k;
    let running = tape.on && now.playing;
    if running {
        ui.ctx().request_repaint();
    }
    let tint = if tape.on { Color32::WHITE } else { Color32::from_gray(150) };
    stamp(&p, &art.machine, rect, 0.0, tint);

    // How far the song is: the tape run so far, and how much is on each reel.
    let ips = (tape.speed_ips as f64 / 15.0).max(0.1);
    let len = now.len_s.max(1.0);
    let t = now.play_s.clamp(0.0, len);
    let share = (t / len) as f32;
    let area = |f: f32| PACK.0 * PACK.0 + (PACK.1 * PACK.1 - PACK.0 * PACK.0) * f;
    let packs = [area(1.0 - 0.9 * share).sqrt(), area(0.1 + 0.9 * share).sqrt()];
    // Reel radii per second of tape, so that a reel at half turns about 0.6 times a second at 15 ips.
    let v = 2.6 * ips;
    let c = 0.9 * (PACK.1 * PACK.1 - PACK.0 * PACK.0) as f64 / (v * len);
    let (s0, t0) = (area(1.0).sqrt() as f64, area(0.1).sqrt() as f64);
    let x = v * t;
    let turns = [(2.0 / c) * (s0 - (s0 * s0 - c * x).max(0.0).sqrt()), (2.0 / c) * ((t0 * t0 + c * x).sqrt() - t0)];

    // The tape: off the left reel, round the path and onto the right reel.
    let brown = Color32::from_rgb(70, 43, 29).gamma_multiply(if tape.on { 1.0 } else { 0.75 });
    let mut line = Vec::with_capacity(PATH.len() + 2);
    line.push(tangent(HUBS[0], REEL_R * packs[0], PATH[0], true));
    line.extend(PATH);
    line.push(tangent(HUBS[1], REEL_R * packs[1], PATH[PATH.len() - 1], false));
    let wide = (5.5 * k).max(1.4);
    p.add(egui::Shape::line(line.iter().map(|q| at(*q)).collect(), Stroke::new(wide, brown)));
    if tape.on {
        // Light catching the tape as it moves.
        let total: f32 = line.windows(2).map(|w| w[0].distance(w[1])).sum();
        const GAP: f32 = 64.0;
        let run = ((420.0 * ips * t) % GAP as f64) as f32;
        let mut s = run;
        while s + 16.0 < total {
            p.line_segment([at(along(&line, s)), at(along(&line, s + 16.0))], Stroke::new(wide * 0.55, Color32::from_rgba_unmultiplied(214, 160, 120, 150)));
            s += GAP;
        }
    }
    for (i, hub) in HUBS.into_iter().enumerate() {
        let c = at(hub);
        let r = REEL_R * k;
        // A soft shadow, the wound tape with its rings, then the reel over it.
        for j in 0..4 {
            p.circle_filled(c + Vec2::new(1.5, 2.5) * (1.0 + j as f32 * 0.4), r + j as f32, Color32::from_black_alpha(22));
        }
        let pack = r * packs[i];
        p.circle_filled(c, pack, Color32::from_rgb(88, 55, 37));
        for j in 1..6 {
            let rr = r * PACK.0 + (pack - r * PACK.0) * j as f32 / 6.0;
            p.circle_stroke(c, rr, Stroke::new(1.0, Color32::from_rgba_unmultiplied(40, 22, 14, if j % 2 == 0 { 70 } else { 34 })));
        }
        p.circle_stroke(c, pack, Stroke::new(1.0, Color32::from_rgba_unmultiplied(150, 104, 76, 120)));
        // Both reels turn anticlockwise in play.
        let angle = -(turns[i] % std::f64::consts::TAU) as f32 + i as f32 * 0.6;
        stamp(&p, &art.reel, Rect::from_center_size(c, Vec2::splat(r * 2.0)), angle, tint);
    }
    if tape.on {
        for l in LAMPS {
            let c = at(l);
            p.circle_filled(c, 26.0 * k, Color32::from_rgba_unmultiplied(255, 170, 60, 26));
            stamp(&p, &art.lamp, Rect::from_center_size(c, Vec2::splat(44.0 * k)), 0.0, Color32::WHITE);
        }
    }

    // The meters: the level going onto the tape where the playhead is (the track, pushed by
    // Drive), left and right, moving as a VU needle does. Stopped, they fall to rest.
    let lv: Option<Levels> = now.src.as_ref().and_then(|src| {
        let id = egui::Id::unique(("tape_vu", src.key));
        let had = ui.data(|d| d.get_temp::<(usize, Levels)>(id));
        match src.audio {
            Some(a) if had.as_ref().is_none_or(|h| h.0 != std::sync::Arc::as_ptr(a) as usize) => {
                let l: Levels = std::sync::Arc::new(levels(a));
                ui.data_mut(|d| d.insert_temp(id, (std::sync::Arc::as_ptr(a) as usize, l.clone())));
                Some(l)
            }
            _ => had.map(|h| h.1),
        }
    });
    let push = 10f32.powf((tape.drive - 0.5) * 12.0 / 20.0);
    let dt = ui.input(|i| i.stable_dt).min(0.1);
    for (i, (win, pivot)) in METERS.into_iter().enumerate() {
        let id = egui::Id::unique(("tape_needle", track, i));
        let was = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(0.0);
        let v = match (&lv, &now.src) {
            (Some(l), Some(src)) if running && !l.is_empty() => needle(&l[i.min(l.len() - 1)], src.at_s, src.gain * push),
            _ => was * (-dt / 0.12).exp(),
        };
        ui.data_mut(|d| d.insert_temp(id, v));
        if !running && v > 0.002 {
            ui.ctx().request_repaint();
        }
        let a = (-48.0 + 96.0 * v).to_radians();
        let dir = Vec2::new(a.sin(), -a.cos());
        let glass = p.with_clip_rect(Rect::from_min_max(at(win.min), at(win.max)).intersect(rect));
        glass.line_segment([at(pivot + dir * 20.0) + Vec2::new(1.0, 1.5), at(pivot + dir * 140.0) + Vec2::new(1.0, 1.5)], Stroke::new((3.0 * k).max(1.0), Color32::from_black_alpha(50)));
        glass.line_segment([at(pivot + dir * 20.0), at(pivot + dir * 140.0)], Stroke::new((3.0 * k).max(1.0), Color32::from_rgb(34, 22, 18)));
    }
}

pub fn card_ui(ui: &mut Ui, t: &Theme, tr: &Track, color: Color32, now: &Now) -> Vec<Command> {
    let tape = &tr.tape;
    let mut out = Vec::new();
    card(ui, t, |ui| {
        ui.horizontal(|ui| {
            widgets::card_fold(ui, t, "Tape", true);
            ui.label(RichText::new(tape.summary()).font(fonts::ui(12.0)).color(t.dim));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::fl_button(ui, t, "On", Some(tape.on), if tape.on { crate::fl::Face::On } else { crate::fl::Face::Up }, 22.0).on_hover_text("Hear the track with or without the tape machine").clicked() {
                    let mut c = set(&tr.name);
                    if let Command::SetTape { on, .. } = &mut c {
                        *on = Some(!tape.on);
                    }
                    out.push(c);
                }
                if *tape != (Tape { on: tape.on, ..Tape::default() }) && widgets::fl_button(ui, t, "Reset", None, crate::fl::Face::Up, 22.0).on_hover_text("Put every knob back (undo brings them back)").clicked() {
                    let mut c = set(&tr.name);
                    if let Command::SetTape { reset, .. } = &mut c {
                        *reset = true;
                    }
                    out.push(c);
                }
            });
        });
        if widgets::folded(ui) {
            return;
        }
        if tape.on && !aquafire_studio_plugins::tape::installed() {
            ui.label(RichText::new("The tape machine is not loaded in this window yet: close Aquafire Studio and start it again, once.").font(fonts::ui(12.0)).color(t.orange));
        }
        let col = if tape.on { color } else { t.dim };
        // The machine at the left with its speed switch under it, the knobs in a block beside
        // it: three in a row (what goes on, what the tape does, what comes off), or under the
        // machine where the card is too narrow for that.
        const KNOB: f32 = 84.0;
        const GAP: f32 = 8.0;
        let block = 3.0 * KNOB + 2.0 * GAP;
        let full = ui.available_width();
        let beside = full >= 240.0 + 14.0 + block;
        let width = if beside { (full - 14.0 - block).min(360.0) } else { full.min(360.0) };
        // Beside the machine the knobs spread over the width that is left.
        let gap = if beside { ((full - 14.0 - width - 3.0 * KNOB) / 3.0).clamp(GAP, 44.0) } else { GAP };
        let pct = |x: f32| format!("{:.0}%", x * 100.0);
        let hiss = tape.hiss_db().map_or("off".to_string(), |d| format!("−{:.0} dB", -d));
        type Put = fn(&mut Command, f32);
        macro_rules! put {
            ($f:ident) => {{
                fn put(c: &mut Command, x: f32) {
                    if let Command::SetTape { $f, .. } = c {
                        *$f = Some(x);
                    }
                }
                put as Put
            }};
        }
        let knobs: [(&str, f32, f32, f32, f32, String, f32, Put); 9] = [
            ("Drive", tape.drive, 0.0, 1.0, 0.5, pct(tape.drive), 0.01, put!(drive)),
            ("Saturation", tape.saturation, 0.0, 1.0, 0.5, pct(tape.saturation), 0.01, put!(saturation)),
            ("Bias", tape.bias, 0.0, 1.0, 0.5, pct(tape.bias), 0.01, put!(bias)),
            ("Warmth", tape.warmth, 0.0, 1.0, 0.35, pct(tape.warmth), 0.01, put!(warmth)),
            ("Wow", tape.wow, 0.0, 1.0, 0.0, pct(tape.wow), 0.01, put!(wow)),
            ("Flutter", tape.flutter, 0.0, 1.0, 0.0, pct(tape.flutter), 0.01, put!(flutter)),
            ("Hiss", tape.hiss, 0.0, 1.0, 0.0, hiss, 0.01, put!(hiss)),
            ("Mix", tape.mix, 0.0, 1.0, 1.0, pct(tape.mix), 0.01, put!(mix)),
            ("Level", tape.level_db, -12.0, 12.0, 0.0, crate::tone::db(tape.level_db), 0.1, put!(level_db)),
        ];
        let per_row = if beside { 3 } else { ((full + GAP) / (KNOB + GAP)).floor().clamp(1.0, 9.0) as usize };
        let mut speed = None;
        let mut turned = None;
        let mut left = |ui: &mut Ui| {
            machine(ui, tape, tr.id, width, now);
            ui.add_space(4.0);
            let at = TAPE_SPEEDS.iter().position(|s| *s == tape.speed_ips).unwrap_or(1);
            ui.horizontal(|ui| {
                speed = widgets::segmented(ui, t, &["7.5", "15", "30"], at, 22.0, false);
                ui.label(RichText::new("ips").font(fonts::ui(12.0)).color(t.dim));
            });
        };
        let mut right = |ui: &mut Ui| {
            ui.spacing_mut().item_spacing = Vec2::new(gap, 2.0);
            for row in knobs.chunks(per_row) {
                ui.horizontal(|ui| {
                    for (label, val, lo, hi, def, text, step, put) in row {
                        if let Some(x) = knob(ui, t, label, *val, *lo, *hi, *def, text, col) {
                            turned = Some((*put, (x / step).round() * step));
                        }
                    }
                });
            }
        };
        if beside {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                ui.vertical(|ui| left(ui));
                ui.vertical(|ui| right(ui));
            });
        } else {
            left(ui);
            ui.add_space(4.0);
            right(ui);
        }
        if let Some(i) = speed {
            let mut c = set(&tr.name);
            if let Command::SetTape { speed_ips, .. } = &mut c {
                *speed_ips = Some(TAPE_SPEEDS[i]);
            }
            out.push(c);
        }
        if let Some((put, x)) = turned {
            let mut c = set(&tr.name);
            put(&mut c, x);
            out.push(c);
        }
        let keys = if tr.is_keys() { " A keys part plays through it late by the machine's delay; its bounce is in time." } else { "" };
        dim(ui, t, &format!("The track printed to analogue tape, before its EQ: Drive and Saturation thicken and round the peaks, Warmth and a slower speed soften the top. The loudness stays as it was; Level changes it. Heard as you move it while the song plays (the first time a few seconds after it is switched on).{keys}"));
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_needle_reads_zero_for_a_tone_at_the_reference_and_gets_there_as_a_vu_meter_does() {
        // A 1 kHz sine at -18 dBFS RMS, starting at 1 s.
        let amp = 10f32.powf(VU_ZERO_DBFS / 20.0) * std::f32::consts::SQRT_2;
        let tone: Vec<f32> = (0..48_000 * 4).map(|i| if i < 48_000 { 0.0 } else { amp * (i as f32 * std::f32::consts::TAU * 1000.0 / 48_000.0).sin() }).collect();
        let lv = levels(&aquafire_studio_project::Audio { sample_rate: 48_000, channels: vec![tone] });
        let at = |s: f64| needle(&lv[0], s, 1.0) / VU_ZERO_AT;
        assert_eq!(at(0.9), 0.0);
        assert!((at(3.5) - 1.0).abs() < 0.01, "steady: {}", at(3.5));
        assert!(at(1.1) < 0.75, "too quick: {}", at(1.1));
        assert!(at(1.3) > 0.97, "99% in 0.3 s: {}", at(1.3));
        let top = (0..200).map(|i| at(1.0 + i as f64 * 0.005)).fold(0.0f32, f32::max);
        assert!(top > 1.0 && top < 1.03, "overshoot: {top}");
        // The scale is even in volts: 2 dB hotter reads 1.26 times as far along, and the
        // needle stops at its pin.
        assert!((needle(&lv[0], 3.5, 1.2589) / VU_ZERO_AT - 1.2589).abs() < 0.02);
        assert_eq!(needle(&lv[0], 3.5, 8.0), 1.04);
    }
}

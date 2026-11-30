//! A tube power stage: what sits between an amp's tone stack and its speaker.
//!
//! An amp capture holds the amp's distortion but not the slow part of how a tube stage
//! behaves: the supply giving under a hard chord and coming back, and the low resonance of a
//! speaker loading the output. This stage adds those, with a soft clipper whose bias moves it
//! from even (smooth) to lopsided (gritty). It runs at twice the sample rate so the new
//! harmonics do not fold back as fizz.

use crate::dsp::{Biquad, Coefs, DcBlock, db_to_gain, dc_coef, one_pole};
use aquafire_studio_model::tone::TubeKind;

#[derive(Debug, Clone, Copy, Default)]
pub struct TubeParams {
    pub on: bool,
    /// Gain into the clipper.
    pub drive: f32,
    /// Gain after it, so more drive is thicker rather than just louder.
    pub makeup: f32,
    /// Offset into the clipper (the bias) and what it leaves at rest.
    pub offset: f32,
    pub rest: f32,
    /// How far the supply gives at full level, 0..0.5.
    pub sag: f32,
    pub sag_attack: f32,
    pub sag_release: f32,
    pub body: Coefs,
    pub mix: f32,
    pub dc: f32,
    /// The kind of tube: its clipping curve, and (when `voiced`) a filter before the clipper
    /// and one after it, both at the doubled rate.
    pub shape: Shape,
    pub voiced: bool,
    pub pre: Coefs,
    pub post: Coefs,
}

/// How a tube rounds a peak off.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Shape {
    /// Even and gradual.
    #[default]
    Even,
    /// Clean for longer, then a firm corner.
    Firm,
    /// Bends from the very start and never quite flattens.
    Soft,
}

impl Shape {
    #[inline]
    fn clip(self, v: f32) -> f32 {
        match self {
            Shape::Even => v.tanh(),
            Shape::Firm => v / (1.0 + v * v * v * v).sqrt().sqrt(),
            Shape::Soft => 1.6 * v / (1.0 + 1.6 * v.abs()),
        }
    }
}

/// What makes one kind of tube sound unlike another.
struct Voice {
    shape: Shape,
    /// The offset into the clipper is `lean + bias × tilt`.
    lean: f32,
    tilt: f32,
    /// Sag: how much of the knob it takes, and how fast it gives and returns (ms).
    sag: f32,
    attack_ms: f32,
    release_ms: f32,
    /// Body: where the resonance sits, how wide, and how much of the knob it takes.
    body_hz: f32,
    body_q: f32,
    body: f32,
}

fn voice(kind: TubeKind) -> Voice {
    match kind {
        TubeKind::Kt88 => Voice { shape: Shape::Even, lean: 0.0, tilt: 0.7, sag: 0.5, attack_ms: 6.0, release_ms: 140.0, body_hz: 105.0, body_q: 0.9, body: 1.0 },
        TubeKind::El34 => Voice { shape: Shape::Firm, lean: 0.0, tilt: 0.6, sag: 0.58, attack_ms: 5.0, release_ms: 170.0, body_hz: 120.0, body_q: 0.8, body: 1.0 },
        TubeKind::Ax7 => Voice { shape: Shape::Even, lean: 0.22, tilt: 0.85, sag: 0.18, attack_ms: 3.0, release_ms: 60.0, body_hz: 150.0, body_q: 1.0, body: 0.6 },
        TubeKind::B300 => Voice { shape: Shape::Soft, lean: 0.18, tilt: 0.8, sag: 0.72, attack_ms: 10.0, release_ms: 240.0, body_hz: 85.0, body_q: 0.7, body: 1.0 },
    }
}

/// The level a clipper leaves of a steady note of size `a` leaning by `offset`.
fn held(shape: Shape, a: f32, offset: f32) -> f32 {
    const N: usize = 48;
    let rest = shape.clip(offset);
    let sum: f32 = (0..N).map(|i| (shape.clip(a * (std::f32::consts::TAU * i as f32 / N as f32).sin() + offset) - rest).powi(2)).sum();
    (sum / N as f32).sqrt()
}

impl TubeParams {
    pub fn from(t: &aquafire_studio_model::tone::Tube, sr: f32) -> TubeParams {
        let drive_db = t.drive_db.clamp(0.0, 24.0);
        let k = voice(t.kind);
        let offset = k.lean + t.bias.clamp(0.0, 1.0) * k.tilt;
        let drive = db_to_gain(drive_db);
        // Every kind plays a moderate note as loud as the first did, so changing tubes
        // changes the voice and not the volume.
        let trim = if k.shape == Shape::Even && k.lean == 0.0 && k.tilt == 0.7 {
            1.0
        } else {
            let even = t.bias.clamp(0.0, 1.0) * 0.7;
            (held(Shape::Even, 0.25 * drive, even) / held(k.shape, 0.25 * drive, offset).max(1e-6)).clamp(0.5, 2.5)
        };
        // The filters either side of the clipper run at the doubled rate.
        let up = sr * 2.0;
        let (pre, post) = match t.kind {
            TubeKind::Kt88 => (None, None),
            // Mids go in hot, so they are what breaks up; a little is taken back after.
            TubeKind::El34 => (Some(Coefs::peaking(up, 850.0, 0.7, 4.0)), Some(Coefs::peaking(up, 850.0, 0.7, -1.5))),
            // Lows are thinned before the clip (tight), and the top is lifted after it.
            TubeKind::Ax7 => (Some(Coefs::low_shelf(up, 160.0, -4.0)), Some(Coefs::high_shelf(up, 3500.0, 2.5))),
            // The top is rounded off after the clip.
            TubeKind::B300 => (None, Some(Coefs::high_shelf(up, 4500.0, -3.5))),
        };
        let flat = Coefs::peaking(up, 1000.0, 1.0, 0.0);
        TubeParams {
            on: t.on,
            drive,
            makeup: db_to_gain(-0.62 * drive_db) * trim,
            offset,
            rest: k.shape.clip(offset),
            sag: t.sag.clamp(0.0, 1.0) * k.sag,
            // The envelope runs at twice the rate.
            sag_attack: one_pole(up, k.attack_ms),
            sag_release: one_pole(up, k.release_ms),
            body: Coefs::peaking(sr, k.body_hz, k.body_q, t.body_db.clamp(0.0, 12.0) * k.body),
            mix: t.mix.clamp(0.0, 1.0),
            dc: dc_coef(sr),
            shape: k.shape,
            voiced: pre.is_some() || post.is_some(),
            pre: pre.unwrap_or(flat),
            post: post.unwrap_or(flat),
        }
    }
}

/// Taps of the half-band filter used on the way up and on the way down.
const TAPS: usize = 31;
const RING: usize = 32;

#[derive(Debug)]
pub struct Tube {
    fir: [f32; TAPS],
    up: [f32; RING],
    down: [f32; RING],
    at: usize,
    env: f32,
    body: Biquad,
    pre: Biquad,
    post: Biquad,
    dc: DcBlock,
    was_on: bool,
}

impl Default for Tube {
    fn default() -> Tube {
        // A windowed-sinc low-pass at a quarter of the doubled rate (Blackman window).
        let mut fir = [0f32; TAPS];
        let mid = (TAPS / 2) as f32;
        let mut sum = 0.0;
        for (i, c) in fir.iter_mut().enumerate() {
            let k = i as f32 - mid;
            let sinc = if k == 0.0 { 0.5 } else { (std::f32::consts::PI * 0.5 * k).sin() / (std::f32::consts::PI * k) };
            let w = std::f32::consts::TAU * i as f32 / (TAPS - 1) as f32;
            *c = sinc * (0.42 - 0.5 * w.cos() + 0.08 * (2.0 * w).cos());
            sum += *c;
        }
        for c in fir.iter_mut() {
            *c /= sum;
        }
        Tube { fir, up: [0.0; RING], down: [0.0; RING], at: 0, env: 0.0, body: Biquad::default(), pre: Biquad::default(), post: Biquad::default(), dc: DcBlock::default(), was_on: false }
    }
}

impl Tube {
    fn fir(&self, ring: &[f32; RING], at: usize) -> f32 {
        let mut acc = 0.0;
        for (i, c) in self.fir.iter().enumerate() {
            acc += c * ring[(at + RING - i) & (RING - 1)];
        }
        acc
    }

    pub fn process(&mut self, p: &TubeParams, io: &mut [f32]) {
        if !p.on {
            if self.was_on {
                *self = Tube { fir: self.fir, ..Tube::default() };
            }
            return;
        }
        self.was_on = true;
        for s in io.iter_mut() {
            let mut out = 0.0;
            // Two samples at the doubled rate for each one in: the input, then a zero.
            for half in 0..2 {
                self.at = (self.at + 1) & (RING - 1);
                self.up[self.at] = if half == 0 { *s * 2.0 } else { 0.0 };
                let x = self.fir(&self.up, self.at);
                let v = if p.voiced { self.pre.run(&p.pre, x) } else { x } * p.drive;
                // The supply follows the level: quick to give, slow to come back.
                let level = v.abs().min(2.0) * 0.5;
                let coef = if level > self.env { p.sag_attack } else { p.sag_release };
                self.env = level + (self.env - level) * coef;
                let room = 1.0 - p.sag * self.env;
                let mut wet = room * (p.shape.clip(v / room + p.offset) - p.rest) * p.makeup;
                if p.voiced {
                    wet = self.post.run(&p.post, wet);
                }
                self.down[self.at] = x + (wet - x) * p.mix;
                if half == 1 {
                    out = self.fir(&self.down, self.at);
                }
            }
            *s = if out.is_finite() { out } else { 0.0 };
        }
        self.dc.process(p.dc, io);
        self.body.process(&p.body, io);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aquafire_studio_model::tone::Tube as Model;

    const SR: f32 = 48_000.0;

    fn sine(hz: f32, amp: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (std::f32::consts::TAU * hz * i as f32 / SR).sin() * amp).collect()
    }

    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt()
    }

    /// The level of one frequency in `v` (a single-bin Fourier sum).
    fn tone_level(v: &[f32], hz: f32) -> f32 {
        let (mut re, mut im) = (0f32, 0f32);
        for (i, x) in v.iter().enumerate() {
            let a = std::f32::consts::TAU * hz * i as f32 / SR;
            re += x * a.cos();
            im += x * a.sin();
        }
        2.0 * (re * re + im * im).sqrt() / v.len() as f32
    }

    fn run(m: &Model, x: &[f32]) -> Vec<f32> {
        let p = TubeParams::from(m, SR);
        let mut t = Tube::default();
        let mut y = x.to_vec();
        for c in y.chunks_mut(64) {
            t.process(&p, c);
        }
        y
    }

    #[test]
    fn off_leaves_the_sound_alone() {
        let x = sine(220.0, 0.4, 4800);
        assert_eq!(run(&Model { on: false, ..Model::default() }, &x), x);
    }

    #[test]
    fn mix_at_zero_is_the_sound_itself_a_moment_later() {
        let x = sine(220.0, 0.4, 9600);
        let y = run(&Model { on: true, mix: 0.0, body_db: 0.0, ..Model::default() }, &x);
        // Up and down through the filter: 15 samples late, otherwise the same (but for the
        // slight turn the DC blocker gives the phase).
        let worst = (2000..9000).map(|i| (y[i + 15] - x[i]).abs()).fold(0f32, f32::max);
        assert!(worst < 0.03, "worst {worst}");
    }

    #[test]
    fn bias_adds_even_harmonics_and_drive_adds_more_of_all() {
        let x = sine(200.0, 0.3, 48_000);
        let even = |bias: f32, drive: f32| {
            let y = run(&Model { on: true, bias, drive_db: drive, sag: 0.0, body_db: 0.0, mix: 1.0, ..Model::default() }, &x);
            (tone_level(&y[4800..], 400.0), tone_level(&y[4800..], 600.0))
        };
        let (flat2, flat3) = even(0.0, 6.0);
        let (lop2, _) = even(0.8, 6.0);
        let (_, hot3) = even(0.0, 18.0);
        assert!(flat2 < 0.001, "an even clipper made a second harmonic: {flat2}");
        assert!(lop2 > 0.01, "bias made no second harmonic: {lop2}");
        assert!(hot3 > flat3 * 2.0, "drive added no third harmonic: {flat3} → {hot3}");
    }

    #[test]
    fn drive_thickens_without_getting_much_louder() {
        let x = sine(200.0, 0.3, 48_000);
        let level = |drive: f32| rms(&run(&Model { on: true, drive_db: drive, sag: 0.0, body_db: 0.0, bias: 0.3, mix: 1.0, ..Model::default() }, &x)[4800..]);
        let (lo, hi) = (level(0.0), level(24.0));
        let change = 20.0 * (hi / lo).log10();
        assert!(change.abs() < 6.0, "0 → 24 dB of drive changed the level by {change:.1} dB");
    }

    #[test]
    fn sag_gives_under_a_loud_note_and_comes_back() {
        // Quiet, loud, quiet: with sag the loud part is held back.
        let mut x = sine(200.0, 0.05, 24_000);
        x.extend(sine(200.0, 0.6, 24_000));
        let loud = |sag: f32| rms(&run(&Model { on: true, sag, drive_db: 6.0, body_db: 0.0, bias: 0.3, mix: 1.0, ..Model::default() }, &x)[36_000..]);
        assert!(loud(1.0) < loud(0.0) * 0.9, "sag held nothing back: {} vs {}", loud(1.0), loud(0.0));
    }

    #[test]
    fn body_lifts_the_low_end() {
        let x = sine(105.0, 0.05, 48_000);
        let level = |body: f32| rms(&run(&Model { on: true, body_db: body, sag: 0.0, drive_db: 0.0, bias: 0.0, mix: 1.0, ..Model::default() }, &x)[24_000..]);
        let lift = 20.0 * (level(6.0) / level(0.0)).log10();
        assert!((lift - 6.0).abs() < 0.7, "6 dB of body lifted 105 Hz by {lift:.1} dB");
    }

    #[test]
    fn it_stays_finite_and_bounded_at_every_extreme() {
        let x = sine(82.0, 1.5, 24_000);
        let y = run(&Model { on: true, drive_db: 24.0, bias: 1.0, sag: 1.0, body_db: 12.0, mix: 1.0, ..Model::default() }, &x);
        assert!(y.iter().all(|v| v.is_finite() && v.abs() < 4.0));
    }

    fn kind(kind: TubeKind) -> Model {
        Model { on: true, kind, sag: 0.0, body_db: 0.0, bias: 0.0, drive_db: 9.0, mix: 1.0 }
    }

    #[test]
    fn every_kind_has_its_own_voice_at_about_the_same_level() {
        let x = sine(200.0, 0.25, 48_000);
        let first = run(&kind(TubeKind::Kt88), &x);
        for k in [TubeKind::Ax7, TubeKind::El34, TubeKind::B300] {
            let y = run(&kind(k), &x);
            let apart = rms(&y[4800..].iter().zip(&first[4800..]).map(|(a, b)| a - b).collect::<Vec<_>>());
            assert!(apart > 0.005, "{k:?} sounds like the first kind");
            let change = 20.0 * (rms(&y[4800..]) / rms(&first[4800..])).log10();
            assert!(change.abs() < 3.0, "{k:?} is {change:.1} dB off the first kind's level");
        }
    }

    #[test]
    fn the_triodes_lean_and_the_power_tubes_do_not() {
        // With the bias at zero only the triodes make a second harmonic.
        let x = sine(200.0, 0.3, 48_000);
        let second = |k| tone_level(&run(&kind(k), &x)[4800..], 400.0);
        assert!(second(TubeKind::Kt88) < 0.001 && second(TubeKind::El34) < 0.001);
        assert!(second(TubeKind::Ax7) > 0.005 && second(TubeKind::B300) > 0.005);
    }

    #[test]
    fn the_old_triode_sags_most_and_the_small_one_least() {
        let mut x = sine(200.0, 0.05, 24_000);
        x.extend(sine(200.0, 0.6, 24_000));
        let held = |k, sag: f32| rms(&run(&Model { sag, ..kind(k) }, &x)[36_000..]);
        let give = |k| held(k, 1.0) / held(k, 0.0);
        assert!(give(TubeKind::B300) < give(TubeKind::Kt88) && give(TubeKind::Kt88) < give(TubeKind::Ax7));
    }

    #[test]
    fn every_kind_stays_bounded_at_every_extreme() {
        let x = sine(82.0, 1.5, 24_000);
        for k in TubeKind::ALL {
            let y = run(&Model { on: true, drive_db: 24.0, bias: 1.0, sag: 1.0, body_db: 12.0, mix: 1.0, kind: k }, &x);
            assert!(y.iter().all(|v| v.is_finite() && v.abs() < 5.0), "{k:?}");
        }
    }
}

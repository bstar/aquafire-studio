//! Effects after the cab: an analog-style stereo spreader, a tempo-synced echo and a
//! Freeverb-style room.

use crate::dsp::{Biquad, Coefs};

/// Longest echo, seconds (a dotted half at 60 BPM).
pub const MAX_DELAY_S: f32 = 4.0;

pub struct Delay {
    buf: Vec<f32>,
    write: usize,
    /// Current delay in samples; it glides to a new time like tape instead of jumping.
    now: f32,
    lp: Biquad,
    /// The right side's line and filter, for a stereo echo.
    other: Vec<f32>,
    lp_other: Biquad,
}

/// How much of a stereo echo's repeat is heard on the other side too, so one ear is never
/// left with nothing.
const ECHO_BLEED: f32 = 0.2;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DelayParams {
    pub on: bool,
    pub samples: f32,
    pub feedback: f32,
    pub mix: f32,
    pub tone: Coefs,
    /// The repeats go from side to side (left first) instead of down the middle.
    pub stereo: bool,
}

impl Delay {
    pub fn new(sr: f32) -> Delay {
        Delay { buf: vec![0.0; (sr * MAX_DELAY_S) as usize + 4], write: 0, now: 0.0, lp: Biquad::default(), other: vec![0.0; (sr * MAX_DELAY_S) as usize + 4], lp_other: Biquad::default() }
    }

    /// Forgets the repeats in the line.
    pub fn clear(&mut self) {
        self.buf.fill(0.0);
        self.other.fill(0.0);
        self.lp = Biquad::default();
        self.lp_other = Biquad::default();
    }

    /// Adds the echo of `x` to `l` and `r`. With the effect off, repeats already in the line
    /// still ring out.
    pub fn process(&mut self, p: &DelayParams, x: &[f32], l: &mut [f32], r: &mut [f32]) {
        let len = self.buf.len();
        let target = p.samples.clamp(1.0, (len - 3) as f32);
        if self.now == 0.0 {
            self.now = target;
        }
        let feed_in = if p.on { 1.0 } else { 0.0 };
        for i in 0..x.len() {
            self.now += (target - self.now) * 0.0005;
            let pos = self.write as f32 - self.now + len as f32;
            let i0 = pos.floor() as usize % len;
            let frac = pos.fract();
            let y = self.buf[i0] * (1.0 - frac) + self.buf[(i0 + 1) % len] * frac;
            if p.stereo {
                // Two lines feeding each other: a repeat on the left makes the next on the
                // right, and that one the next on the left.
                let z = self.other[i0] * (1.0 - frac) + self.other[(i0 + 1) % len] * frac;
                self.buf[self.write] = x[i] * feed_in + self.lp_other.run(&p.tone, z) * p.feedback;
                self.other[self.write] = self.lp.run(&p.tone, y) * p.feedback;
                self.write = (self.write + 1) % len;
                l[i] += (y + z * ECHO_BLEED) * p.mix;
                r[i] += (z + y * ECHO_BLEED) * p.mix;
                continue;
            }
            let fb = self.lp.run(&p.tone, y) * p.feedback;
            self.buf[self.write] = x[i] * feed_in + fb;
            self.write = (self.write + 1) % len;
            let wet = y * p.mix;
            l[i] += wet;
            r[i] += wet;
        }
    }
}

/// The right voice's delay, as a multiple of the left one's.
const SPREAD_RATIO: f32 = 1.6;
/// The voices' drift rates, Hz: unrelated, so the two never move together.
const SPREAD_RATES: [f32; 2] = [0.37, 0.53];
/// Pitch drift at full: this much delay swing, seconds.
const SPREAD_SWING_S: f32 = 0.0015;
/// Room in the delay lines, seconds.
const SPREAD_MAX_S: f32 = 0.12;

#[derive(Debug, Clone, Copy, Default)]
pub struct SpreadParams {
    pub on: bool,
    pub width: f32,
    /// The two voices' delays and their swing, samples.
    pub delay: [f32; 2],
    pub swing: f32,
    /// LFO step per sample, radians.
    pub step: [f32; 2],
    pub tone: Coefs,
}

impl SpreadParams {
    pub fn from(s: &aquafire_studio_model::tone::Spread, sr: f32) -> SpreadParams {
        let time = s.time_ms.clamp(5.0, 40.0) * 0.001 * sr;
        SpreadParams {
            on: s.on,
            width: s.width.clamp(0.0, 1.0),
            delay: [time, time * SPREAD_RATIO],
            swing: s.drift.clamp(0.0, 1.0) * SPREAD_SWING_S * sr,
            step: SPREAD_RATES.map(|hz| std::f32::consts::TAU * hz / sr),
            tone: Coefs::lowpass(sr, s.tone_hz.clamp(1500.0, 12_000.0), 0.707),
        }
    }
}

/// Makes one guitar fill both speakers. Two analog-delay voices of the guitar (each a
/// bucket-brigade line as it sounds: the top filtered off going in and coming out, a soft squash,
/// and a delay time that drifts so its pitch does) are added on the left and taken away on the
/// right. Neither side comes first, so the guitar does not lean to one speaker; the two sides
/// just stop being the same. Summed to mono the voices cancel and the plain guitar is left.
pub struct Spreader {
    buf: [Vec<f32>; 2],
    write: usize,
    phase: [f32; 2],
    now: [f32; 2],
    pre: [Biquad; 2],
    post: [Biquad; 2],
    /// The width in use, gliding to the setting so switching it is not a click.
    width: f32,
}

impl Spreader {
    pub fn new(sr: f32) -> Spreader {
        let n = (sr * SPREAD_MAX_S) as usize + 4;
        Spreader { buf: [vec![0.0; n], vec![0.0; n]], write: 0, phase: [0.0, 2.1], now: [0.0; 2], pre: Default::default(), post: Default::default(), width: 0.0 }
    }

    /// Makes `l` and `r` from the mono guitar `x`. Off (and faded out) it leaves them alone.
    pub fn process(&mut self, p: &SpreadParams, x: &[f32], l: &mut [f32], r: &mut [f32]) {
        let target = if p.on { p.width } else { 0.0 };
        if target == 0.0 && self.width < 1e-4 {
            self.width = 0.0;
            return;
        }
        let len = self.buf[0].len();
        for i in 0..x.len() {
            self.width += (target - self.width) * 0.001;
            let mut voice = [0.0f32; 2];
            for v in 0..2 {
                // Into the line: band-limited and gently squashed, as the chips do.
                let s = self.pre[v].run(&p.tone, x[i]);
                self.buf[v][self.write] = (s * 1.5).tanh() / 1.5;
                self.phase[v] += p.step[v];
                if self.phase[v] > std::f32::consts::TAU {
                    self.phase[v] -= std::f32::consts::TAU;
                }
                let want = (p.delay[v] + p.swing * self.phase[v].sin()).clamp(2.0, (len - 3) as f32);
                if self.now[v] == 0.0 {
                    self.now[v] = want;
                }
                self.now[v] += (want - self.now[v]) * 0.002;
                let pos = self.write as f32 - self.now[v] + len as f32;
                let i0 = pos.floor() as usize % len;
                let frac = pos.fract();
                let y = self.buf[v][i0] * (1.0 - frac) + self.buf[v][(i0 + 1) % len] * frac;
                voice[v] = self.post[v].run(&p.tone, y);
            }
            self.write = (self.write + 1) % len;
            // The difference of the voices is the side signal: nothing at the very bottom, so
            // the low end stays in the middle. Equal power; at full width left and right have
            // as much apart as in common, which is as wide as two speakers go without a hole.
            let side = (voice[0] - voice[1]) * std::f32::consts::FRAC_1_SQRT_2;
            let a = self.width * std::f32::consts::FRAC_PI_4;
            let (dry, wet) = (a.cos(), a.sin());
            l[i] = l[i] * dry + side * wet;
            r[i] = r[i] * dry - side * wet;
        }
    }
}

const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASSES: [usize; 4] = [556, 441, 341, 225];
const SPREAD: usize = 23;

struct Comb {
    buf: Vec<f32>,
    i: usize,
    store: f32,
}

impl Comb {
    #[inline]
    fn run(&mut self, x: f32, feedback: f32, damp: f32) -> f32 {
        let y = self.buf[self.i];
        self.store = y * (1.0 - damp) + self.store * damp;
        self.buf[self.i] = x + self.store * feedback;
        self.i = (self.i + 1) % self.buf.len();
        y
    }
}

struct AllPass {
    buf: Vec<f32>,
    i: usize,
}

impl AllPass {
    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let b = self.buf[self.i];
        let y = -x + b;
        self.buf[self.i] = x + b * 0.5;
        self.i = (self.i + 1) % self.buf.len();
        y
    }
}

/// Jezar's Freeverb: eight combs and four all-passes per side, the right side detuned.
pub struct Reverb {
    combs: [Vec<Comb>; 2],
    allpasses: [Vec<AllPass>; 2],
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ReverbParams {
    pub on: bool,
    pub feedback: f32,
    pub damp: f32,
    pub mix: f32,
}

impl ReverbParams {
    pub fn from(on: bool, size: f32, damping: f32, mix: f32) -> ReverbParams {
        ReverbParams { on, feedback: 0.7 + size.clamp(0.0, 1.0) * 0.28, damp: damping.clamp(0.0, 1.0) * 0.4, mix: mix.clamp(0.0, 1.0) }
    }
}

impl Reverb {
    pub fn new(sr: f32) -> Reverb {
        let scale = sr / 44_100.0;
        let len = |n: usize, side: usize| (((n + side * SPREAD) as f32 * scale) as usize).max(1);
        let side = |s: usize| {
            (
                COMBS.iter().map(|&n| Comb { buf: vec![0.0; len(n, s)], i: 0, store: 0.0 }).collect::<Vec<_>>(),
                ALLPASSES.iter().map(|&n| AllPass { buf: vec![0.0; len(n, s)], i: 0 }).collect::<Vec<_>>(),
            )
        };
        let (c0, a0) = side(0);
        let (c1, a1) = side(1);
        Reverb { combs: [c0, c1], allpasses: [a0, a1] }
    }

    /// Adds the room to `l` and `r`, fed from `x`. Switched off, the tail still dies away.
    pub fn process(&mut self, p: &ReverbParams, x: &[f32], l: &mut [f32], r: &mut [f32]) {
        let feed = if p.on { 0.015 } else { 0.0 };
        let wet = p.mix * 3.0;
        for i in 0..x.len() {
            let input = x[i] * feed;
            for side in 0..2 {
                let mut acc = 0.0;
                for c in self.combs[side].iter_mut() {
                    acc += c.run(input, p.feedback, p.damp);
                }
                for a in self.allpasses[side].iter_mut() {
                    acc = a.run(acc);
                }
                if side == 0 {
                    l[i] += acc * wet;
                } else {
                    r[i] += acc * wet;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_repeats_on_time_and_fades() {
        let sr = 48_000.0;
        let mut d = Delay::new(sr);
        let p = DelayParams { on: true, samples: 1000.0, feedback: 0.5, mix: 1.0, tone: Coefs::IDENTITY, stereo: false };
        let mut x = vec![0.0f32; 4000];
        x[0] = 1.0;
        let (mut l, mut r) = (vec![0.0; 4000], vec![0.0; 4000]);
        d.process(&p, &x, &mut l, &mut r);
        assert!((l[1000] - 1.0).abs() < 1e-3);
        assert!((l[2000] - 0.5).abs() < 1e-3);
        assert!((l[3000] - 0.25).abs() < 1e-3);
        assert_eq!(l, r);
        // In stereo the same repeats go left, right, left, a little of each on the other side.
        let mut d = Delay::new(sr);
        let (mut l, mut r) = (vec![0.0; 4000], vec![0.0; 4000]);
        d.process(&DelayParams { stereo: true, ..p }, &x, &mut l, &mut r);
        assert!((l[1000] - 1.0).abs() < 1e-3 && (r[1000] - ECHO_BLEED).abs() < 1e-3);
        assert!((r[2000] - 0.5).abs() < 1e-3 && (l[2000] - 0.5 * ECHO_BLEED).abs() < 1e-3);
        assert!((l[3000] - 0.25).abs() < 1e-3);
    }

    #[test]
    fn reverb_tail_is_stereo_and_decays() {
        let mut rv = Reverb::new(48_000.0);
        let p = ReverbParams::from(true, 0.5, 0.5, 0.5);
        let n = 48_000 * 3;
        let mut x = vec![0.0f32; n];
        x[0] = 1.0;
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        rv.process(&p, &x, &mut l, &mut r);
        let e = |s: &[f32]| s.iter().map(|v| v * v).sum::<f32>();
        assert!(e(&l[4800..24_000]) > 1e-4);
        assert!(e(&l[n - 4800..]) < e(&l[4800..9600]) * 0.01);
        assert_ne!(l, r);
    }
}

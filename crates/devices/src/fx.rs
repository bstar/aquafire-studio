//! Time effects after the cab: a tempo-synced echo and a Freeverb-style room.

use crate::dsp::{Biquad, Coefs};

/// Longest echo, seconds (a dotted half at 60 BPM).
pub const MAX_DELAY_S: f32 = 4.0;

pub struct Delay {
    buf: Vec<f32>,
    write: usize,
    /// Current delay in samples; it glides to a new time like tape instead of jumping.
    now: f32,
    lp: Biquad,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DelayParams {
    pub on: bool,
    pub samples: f32,
    pub feedback: f32,
    pub mix: f32,
    pub tone: Coefs,
}

impl Delay {
    pub fn new(sr: f32) -> Delay {
        Delay { buf: vec![0.0; (sr * MAX_DELAY_S) as usize + 4], write: 0, now: 0.0, lp: Biquad::default() }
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
            let fb = self.lp.run(&p.tone, y) * p.feedback;
            self.buf[self.write] = x[i] * feed_in + fb;
            self.write = (self.write + 1) % len;
            let wet = y * p.mix;
            l[i] += wet;
            r[i] += wet;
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
        let p = DelayParams { on: true, samples: 1000.0, feedback: 0.5, mix: 1.0, tone: Coefs::IDENTITY };
        let mut x = vec![0.0f32; 4000];
        x[0] = 1.0;
        let (mut l, mut r) = (vec![0.0; 4000], vec![0.0; 4000]);
        d.process(&p, &x, &mut l, &mut r);
        assert!((l[1000] - 1.0).abs() < 1e-3);
        assert!((l[2000] - 0.5).abs() < 1e-3);
        assert!((l[3000] - 0.25).abs() < 1e-3);
        assert_eq!(l, r);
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

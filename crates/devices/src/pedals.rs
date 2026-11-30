//! Pedals in front of the amp: a compressor and a phaser.

use crate::dsp::{db_to_gain, one_pole};
use std::f32::consts::PI;

#[derive(Debug, Clone, Copy, Default)]
pub struct CompParams {
    pub on: bool,
    pub threshold_db: f32,
    /// 1 − 1/ratio.
    pub slope: f32,
    pub attack: f32,
    pub release: f32,
    pub makeup: f32,
    pub blend: f32,
}

impl CompParams {
    pub fn from(c: &aquafire_studio_model::tone::Compressor, sr: f32) -> CompParams {
        CompParams {
            on: c.on,
            threshold_db: c.threshold_db.clamp(-60.0, 0.0),
            slope: 1.0 - 1.0 / c.ratio.clamp(1.0, 20.0),
            attack: one_pole(sr, c.attack_ms.clamp(0.1, 100.0)),
            release: one_pole(sr, c.release_ms.clamp(5.0, 2000.0)),
            makeup: db_to_gain(c.level_db.clamp(-24.0, 24.0)),
            blend: c.blend.clamp(0.0, 1.0),
        }
    }
}

/// Feed-forward compressor with a peak envelope (attack/release one-poles) and parallel blend.
#[derive(Debug, Default)]
pub struct Compressor {
    env: f32,
    /// Gain reduction now, dB (≤ 0), for a meter.
    pub reduction_db: f32,
}

impl Compressor {
    pub fn process(&mut self, p: &CompParams, io: &mut [f32]) {
        if !p.on {
            self.env = 0.0;
            self.reduction_db = 0.0;
            return;
        }
        let mut most = 0f32;
        for s in io.iter_mut() {
            let x = *s;
            let a = x.abs();
            let c = if a > self.env { p.attack } else { p.release };
            self.env = a + (self.env - a) * c;
            let env_db = 20.0 * self.env.max(1e-9).log10();
            let gr = ((p.threshold_db - env_db) * p.slope).min(0.0);
            most = most.min(gr);
            let wet = x * db_to_gain(gr);
            *s = (x + (wet - x) * p.blend) * p.makeup;
        }
        self.reduction_db = most;
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PhaserParams {
    pub on: bool,
    /// LFO phase step per sample (cycles).
    pub step: f32,
    pub depth: f32,
    pub feedback: f32,
    pub mix: f32,
    /// π / sample rate, for the all-pass coefficient.
    pub pi_over_sr: f32,
}

impl PhaserParams {
    pub fn from(p: &aquafire_studio_model::tone::Phaser, sr: f32) -> PhaserParams {
        PhaserParams {
            on: p.on,
            step: p.rate_hz.clamp(0.01, 10.0) / sr,
            depth: p.depth.clamp(0.0, 1.0),
            feedback: p.feedback.clamp(0.0, 0.9),
            mix: p.mix.clamp(0.0, 1.0),
            pi_over_sr: PI / sr,
        }
    }
}

/// Lowest and highest notch sweep, Hz.
const SWEEP_LO: f32 = 180.0;
const SWEEP_HI: f32 = 2200.0;

/// Four first-order all-passes swept by a triangle LFO on a log scale, with feedback.
#[derive(Debug, Default)]
pub struct Phaser {
    phase: f32,
    /// Each stage's previous input and output.
    x1: [f32; 4],
    y1: [f32; 4],
    fb: f32,
}

impl Phaser {
    pub fn process(&mut self, p: &PhaserParams, io: &mut [f32]) {
        if !p.on {
            *self = Phaser { phase: self.phase, ..Default::default() };
            return;
        }
        let span = (SWEEP_HI / SWEEP_LO).ln();
        let mut k = 0;
        let mut a = 0.0;
        for s in io.iter_mut() {
            // Coefficient every 16 samples: the sweep is slow, tan is not free.
            if k == 0 {
                let tri = 1.0 - (2.0 * self.phase - 1.0).abs();
                let fc = SWEEP_LO * (span * (0.5 + (tri - 0.5) * p.depth)).exp();
                let t = (fc * p.pi_over_sr).tan();
                a = (t - 1.0) / (t + 1.0);
            }
            k = (k + 1) & 15;
            self.phase += p.step;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            let dry = *s;
            let mut v = dry + self.fb * p.feedback;
            for i in 0..4 {
                let y = a * v + self.x1[i] - a * self.y1[i];
                self.x1[i] = v;
                self.y1[i] = y;
                v = y;
            }
            // Keep denormals and runaway feedback out.
            self.fb = if v.is_finite() { v.clamp(-4.0, 4.0) } else { 0.0 };
            *s = dry * (1.0 - p.mix) + v * p.mix;
        }
    }
}

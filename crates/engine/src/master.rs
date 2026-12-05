//! The master section as the audio thread and a bounce run it: the mix's EQ, the master
//! level, the limiter, and the loudness meter.
//!
//! Nothing here looks ahead, so the master adds no delay: playback, monitoring and recording
//! line up exactly as they do without it. The audio thread only ever `try_lock`s the chain; a
//! block where something else holds it plays with the master level alone.

use aquafire_studio_devices::dsp::{self, Biquad, Coefs, db_to_gain};
use aquafire_studio_model::{Master, eq::MAX_BANDS};
use std::sync::{Arc, Mutex};

/// After a peak the limiter holds its gain this long before it starts to let go.
const HOLD_S: f32 = 0.010;
/// The loudness meter's window: 30 pieces of 100 ms (3 s, "short-term").
const PIECES: usize = 30;

/// The limiter's settings as numbers the audio thread uses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lim {
    pub push: f32,
    pub ceiling: f32,
    /// Share of the way back to no limiting per frame.
    pub release: f32,
}

/// The compressor's settings as numbers the audio thread uses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Comp {
    pub threshold_db: f32,
    /// 1/ratio − 1: dB of gain per dB over the threshold (negative).
    pub slope: f32,
    /// Share of the way to more (attack) or less (release) reduction per frame.
    pub attack: f32,
    pub release: f32,
    pub makeup: f32,
}

/// The compressor eases in over this many dB around the threshold.
const KNEE_DB: f32 = 6.0;

impl Comp {
    /// One frame of a compressor whose loudest side is at `peak`: moves `now` (the gain
    /// reduction so far, dB, 0 or less) and returns the gain for this frame. `floor` is
    /// [`Comp::floor`].
    #[inline]
    pub fn step(&self, floor: f32, peak: f32, now: &mut f32) -> f32 {
        let want = if peak <= floor {
            0.0
        } else {
            let over = 20.0 * peak.log10() - self.threshold_db;
            if over >= KNEE_DB / 2.0 { self.slope * over } else { self.slope * (over + KNEE_DB / 2.0).powi(2) / (2.0 * KNEE_DB) }
        };
        *now += (want - *now) * if want < *now { self.attack } else { self.release };
        db_to_gain(*now) * self.makeup
    }

    /// The level under which the compressor does nothing.
    pub fn floor(&self) -> f32 {
        db_to_gain(self.threshold_db - KNEE_DB / 2.0)
    }

    pub fn of(c: &aquafire_studio_model::Compressor, sr: u32) -> Comp {
        Comp { threshold_db: c.threshold_db, slope: 1.0 / c.ratio - 1.0, attack: 1.0 - dsp::one_pole(sr as f32, c.attack_ms), release: 1.0 - dsp::one_pole(sr as f32, c.release_ms), makeup: db_to_gain(c.makeup_db) }
    }
}

/// A whole track through the compressor `c` (the master's, with the same knee), its sides
/// turned down together. Returns the most it turned the track down, dB (0 or more).
pub fn compress(c: &aquafire_studio_model::Compressor, sr: u32, channels: &mut [Vec<f32>]) -> f32 {
    let c = Comp::of(&c.clamped(), sr);
    let floor = c.floor();
    let n = channels.iter().map(Vec::len).min().unwrap_or(0);
    let (mut now, mut most) = (0.0f32, 0.0f32);
    for i in 0..n {
        let peak = channels.iter().fold(0.0f32, |m, ch| m.max(ch[i].abs()));
        let g = c.step(floor, peak, &mut now);
        most = most.min(now);
        for ch in channels.iter_mut() {
            ch[i] *= g;
        }
    }
    -most
}

/// The master's settings for one render state, and the chain that keeps the filters' and the
/// limiter's state between blocks.
#[derive(Debug, Clone)]
pub struct Bus {
    pub eq: Vec<Coefs>,
    pub comp: Option<Comp>,
    pub lim: Option<Lim>,
    pub run: Arc<Mutex<Chain>>,
}

/// What one block of the master did.
#[derive(Debug, Clone, Copy)]
pub struct Stats {
    /// The limiter ran: the block is already under its ceiling.
    pub limited: bool,
    /// The most the limiter turned the mix down in this block, dB (0 or more).
    pub reduction_db: f32,
    /// The most the compressor turned the mix down in this block, dB (0 or more).
    pub squeeze_db: f32,
    /// Loudness of the last 3 s, LUFS.
    pub lufs: f32,
}

#[derive(Debug)]
pub struct Chain {
    eq: [[Biquad; MAX_BANDS]; 2],
    /// The compressor's gain, dB (0 or less).
    comp_db: f32,
    /// The limiter's gain and frames of hold left.
    g: f32,
    hold: u32,
    /// Loudness: the two weighting filters per side, the piece being summed, and the pieces.
    k: [[Biquad; 2]; 2],
    k_coefs: [Coefs; 2],
    k_rate: f32,
    acc: f64,
    acc_n: u32,
    pieces: [f32; PIECES],
    at: usize,
    lufs: f32,
}

impl Default for Chain {
    fn default() -> Chain {
        Chain { eq: Default::default(), comp_db: 0.0, g: 1.0, hold: 0, k: Default::default(), k_coefs: [Coefs::IDENTITY; 2], k_rate: 0.0, acc: 0.0, acc_n: 0, pieces: [0.0; PIECES], at: 0, lufs: -70.0 }
    }
}

impl Bus {
    /// The master of `m` at `sr`, running in `run`.
    pub fn new(m: &Master, sr: u32, run: Arc<Mutex<Chain>>) -> Bus {
        let l = m.limiter.clamped();
        let c = m.compressor.clamped();
        Bus {
            eq: dsp::eq_coefs(&m.eq, sr as f32),
            comp: c.on.then(|| Comp { threshold_db: c.threshold_db, slope: 1.0 / c.ratio - 1.0, attack: 1.0 - dsp::one_pole(sr as f32, c.attack_ms), release: 1.0 - dsp::one_pole(sr as f32, c.release_ms), makeup: db_to_gain(c.makeup_db) }),
            lim: l.on.then(|| Lim { push: db_to_gain(l.push_db), ceiling: db_to_gain(l.ceiling_db), release: 1.0 - dsp::one_pole(sr as f32, l.release_ms) }),
            run,
        }
    }

    /// A master with its own fresh chain (a bounce).
    pub fn fresh(m: &Master, sr: u32) -> Bus {
        Bus::new(m, sr, Arc::new(Mutex::new(Chain::default())))
    }

    /// Runs a block of the mix through the EQ, `gain` (the master level) and the limiter, and
    /// measures it. `None` when the chain is busy: nothing was done to the block.
    pub fn process(&self, gain: f32, sr: u32, left: &mut [f32], right: &mut [f32]) -> Option<Stats> {
        let mut guard = self.run.try_lock().ok()?;
        let ch = &mut *guard;
        for (c, f) in self.eq.iter().zip(0..MAX_BANDS) {
            ch.eq[0][f].process(c, left);
            ch.eq[1][f].process(c, right);
        }
        let mut squeeze = 0.0f32;
        match self.comp {
            Some(c) => {
                // Below this nothing is over the knee: no need for the logarithm.
                let floor = db_to_gain(c.threshold_db - KNEE_DB / 2.0);
                for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                    let peak = l.abs().max(r.abs());
                    let want = if peak <= floor {
                        0.0
                    } else {
                        let over = 20.0 * peak.log10() - c.threshold_db;
                        if over >= KNEE_DB / 2.0 { c.slope * over } else { c.slope * (over + KNEE_DB / 2.0).powi(2) / (2.0 * KNEE_DB) }
                    };
                    ch.comp_db += (want - ch.comp_db) * if want < ch.comp_db { c.attack } else { c.release };
                    squeeze = squeeze.min(ch.comp_db);
                    let g = db_to_gain(ch.comp_db) * c.makeup;
                    (*l, *r) = (*l * g, *r * g);
                }
            }
            None => ch.comp_db = 0.0,
        }
        let mut low = 1.0f32;
        match self.lim {
            Some(lim) => {
                let push = gain * lim.push;
                let hold = (HOLD_S * sr as f32) as u32;
                for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                    let (x, y) = (*l * push, *r * push);
                    let peak = x.abs().max(y.abs());
                    let want = if peak > lim.ceiling { lim.ceiling / peak } else { 1.0 };
                    if want < ch.g {
                        ch.g = want;
                        ch.hold = hold;
                    } else if ch.hold > 0 {
                        ch.hold -= 1;
                    } else {
                        ch.g = (ch.g + (1.0 - ch.g) * lim.release).min(want);
                    }
                    low = low.min(ch.g);
                    (*l, *r) = (x * ch.g, y * ch.g);
                }
            }
            None => {
                ch.g = 1.0;
                ch.hold = 0;
                for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                    (*l, *r) = (*l * gain, *r * gain);
                }
            }
        }
        ch.measure(sr, left, right);
        Some(Stats { limited: self.lim.is_some(), squeeze_db: -squeeze, reduction_db: -20.0 * low.max(1e-6).log10(), lufs: ch.lufs })
    }
}

impl Chain {
    /// Loudness the way meters measure it (BS.1770 weighting, both sides added), over 3 s.
    fn measure(&mut self, sr: u32, left: &[f32], right: &[f32]) {
        if self.k_rate != sr as f32 {
            self.k_rate = sr as f32;
            self.k_coefs = [Coefs::shelf_q(sr as f32, 1681.97, 0.7072, 4.0, true), Coefs::highpass(sr as f32, 38.14, 0.5003)];
        }
        let piece = (sr / 10).max(1);
        let [a, b] = self.k_coefs;
        for (l, r) in left.iter().zip(right) {
            let (x, y) = (self.k[0][0].run(&a, *l), self.k[1][0].run(&a, *r));
            let (x, y) = (self.k[0][1].run(&b, x), self.k[1][1].run(&b, y));
            self.acc += (x * x + y * y) as f64;
            self.acc_n += 1;
            if self.acc_n >= piece {
                self.pieces[self.at] = (self.acc / self.acc_n as f64) as f32;
                self.at = (self.at + 1) % PIECES;
                (self.acc, self.acc_n) = (0.0, 0);
                let mean = self.pieces.iter().sum::<f32>() / PIECES as f32;
                self.lufs = if mean > 1e-9 { (-0.691 + 10.0 * mean.log10()).max(-70.0) } else { -70.0 };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aquafire_studio_model::{BandKind, EqBand, Limiter};

    fn sine(hz: f32, amp: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (i as f32 * hz * std::f32::consts::TAU / 48_000.0).sin() * amp).collect()
    }

    #[test]
    fn an_unset_master_is_only_the_master_level() {
        let bus = Bus::fresh(&Master::default(), 48_000);
        let (mut l, mut r) = (sine(440.0, 0.5, 4800), sine(440.0, 0.25, 4800));
        let want = l.clone();
        let st = bus.process(0.5, 48_000, &mut l, &mut r).unwrap();
        assert!(l.iter().zip(&want).all(|(a, b)| (a - b * 0.5).abs() < 1e-7));
        assert_eq!(st.reduction_db, 0.0);
    }

    #[test]
    fn the_limiter_never_lets_the_mix_over_its_ceiling_and_push_makes_it_louder() {
        let mut m = Master::default();
        m.limiter = Limiter { on: true, push_db: 12.0, ceiling_db: -1.0, release_ms: 150.0 };
        let bus = Bus::fresh(&m, 48_000);
        let (mut l, mut r) = (sine(220.0, 0.6, 48_000 * 4), sine(331.0, 0.6, 48_000 * 4));
        let mut st = None;
        for (a, b) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            st = bus.process(1.0, 48_000, a, b);
        }
        let peak = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak <= db_to_gain(-1.0) + 1e-5, "peak {peak}");
        let st = st.unwrap();
        assert!(st.reduction_db > 5.0, "{st:?}");
        // The same tones without the limiter, measured the same way, are quieter.
        let plain = Bus::fresh(&Master::default(), 48_000);
        let (mut l, mut r) = (sine(220.0, 0.6, 48_000 * 4), sine(331.0, 0.6, 48_000 * 4));
        let quiet = plain.process(1.0, 48_000, &mut l, &mut r).unwrap();
        assert!(st.lufs > quiet.lufs + 2.0, "{} vs {}", st.lufs, quiet.lufs);
    }

    #[test]
    fn the_compressor_turns_down_what_is_over_its_threshold_by_its_ratio() {
        let mut m = Master::default();
        m.compressor = aquafire_studio_model::Compressor { on: true, threshold_db: -20.0, ratio: 4.0, attack_ms: 5.0, release_ms: 100.0, makeup_db: 0.0 };
        let bus = Bus::fresh(&m, 48_000);
        // A tone 12 dB over the threshold comes out 3 dB over it: 9 dB down.
        let (mut l, mut r) = (sine(440.0, db_to_gain(-8.0), 48_000), sine(440.0, db_to_gain(-8.0), 48_000));
        let st = bus.process(1.0, 48_000, &mut l, &mut r).unwrap();
        let peak = l[40_000..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((20.0 * peak.log10() + 17.0).abs() < 1.0, "{}", 20.0 * peak.log10());
        assert!(st.squeeze_db > 7.0 && st.squeeze_db < 9.5, "{st:?}");
        // A tone well under the threshold is left alone.
        let bus = Bus::fresh(&m, 48_000);
        let (mut l, mut r) = (sine(440.0, 0.01, 4800), sine(440.0, 0.01, 4800));
        let want = l.clone();
        let st = bus.process(1.0, 48_000, &mut l, &mut r).unwrap();
        assert_eq!(l, want);
        assert_eq!(st.squeeze_db, 0.0);
    }

    #[test]
    fn loudness_reads_a_full_scale_1k_tone_on_both_sides_at_about_zero() {
        // One side alone reads −3.01 LUFS, and the second adds 3 dB.
        let bus = Bus::fresh(&Master::default(), 48_000);
        let (mut l, mut r) = (sine(997.0, 1.0, 48_000 * 4), sine(997.0, 1.0, 48_000 * 4));
        let st = bus.process(1.0, 48_000, &mut l, &mut r).unwrap();
        assert!((st.lufs - 0.0).abs() < 0.3, "{}", st.lufs);
    }

    #[test]
    fn the_master_eq_filters_the_mix() {
        let mut m = Master::default();
        m.eq.bands.push(EqBand::new(BandKind::LowCut, 200.0, 0.0));
        let bus = Bus::fresh(&m, 48_000);
        let (mut l, mut r) = (sine(40.0, 0.5, 48_000), sine(40.0, 0.5, 48_000));
        bus.process(1.0, 48_000, &mut l, &mut r).unwrap();
        let peak = l[24_000..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak < 0.05, "{peak}");
    }
}

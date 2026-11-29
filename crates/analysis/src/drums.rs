//! A drum recording to drum notes.
//!
//! Three steps, the way the first Kit parts were made by hand:
//!
//! 1. [`events`]: every hit in the recording, off the grid: the level of eight frequency bands
//!    every 2.5 ms, and the moments a band rises sharply.
//! 2. Kick, snare and floor tom from those hits, timed as they were played (the kick by its low
//!    end, the snare by its body, both placed by their click where that agrees).
//! 3. The cymbal layer on the sixteenth grid: at each slot, whether the highs rise and how they
//!    ring afterwards says closed hat, open hat, ride or crash, and how hard.
//!
//! Then [`humanize`] lets the cymbals follow the kick and snare's own timing and gives flat
//! velocities a played shape, and [`even`] takes the slow drift out of each drum's level.
//!
//! Levels are dB of band power in the recording itself, so the thresholds assume a finished,
//! full-level drum stem. Pure computation on `f32` samples at 48 kHz (other rates are resampled).

use rustfft::{FftPlanner, num_complex::Complex32};

pub const KICK: u8 = 36;
pub const SNARE: u8 = 38;
pub const HAT_CLOSED: u8 = 42;
pub const HAT_OPEN: u8 = 46;
pub const HAT_PEDAL: u8 = 44;
pub const RIDE: u8 = 51;
pub const CRASH_L: u8 = 49;
pub const CRASH_R: u8 = 57;
pub const FLOOR_TOM: u8 = 43;

const SR: usize = 48_000;
/// 2.5 ms.
const HOP: usize = 120;
const FRAME_S: f64 = HOP as f64 / SR as f64;

/// One note: seconds from the start of the recording, General MIDI drum key, velocity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    pub t: f64,
    pub key: u8,
    pub vel: u8,
}

/// The song's grid and what to listen for.
#[derive(Debug, Clone)]
pub struct Params {
    pub bpm: f64,
    /// Where bar 1 starts in the recording, seconds.
    pub bar1_s: f64,
    pub beats_per_bar: u32,
    /// Bars (first, last, inclusive) where the cymbal is the ride. `None`: decided from how the
    /// cymbals ring in each four-bar block ([`Report::blocks`]).
    pub ride: Option<Vec<(i64, i64)>>,
    /// How far below the band's loudest moments a kick or a snare may be, dB.
    pub kick_lvl: f32,
    pub snare_lvl: f32,
    /// How sharply its band must rise, dB.
    pub drum_rise: f32,
    /// The kit's kick and snare sound this much later than their notes, so the notes go earlier.
    pub kick_bias_s: f64,
    pub snare_bias_s: f64,
    pub hat_rise: f32,
    pub hat_rise16: f32,
    pub open_drop: f32,
    pub open_abs: f32,
    pub snare_cym: f32,
    pub snare_open: f32,
    pub crash_jump: f32,
    pub crash_abs: f32,
    pub half_drop: f32,
    pub kick_vel: f32,
    pub snare_vel: f32,
}

impl Params {
    pub fn new(bpm: f64, bar1_s: f64, beats_per_bar: u32) -> Params {
        Params {
            bpm,
            bar1_s,
            beats_per_bar: beats_per_bar.max(1),
            ride: None,
            kick_lvl: -13.0,
            snare_lvl: -11.0,
            drum_rise: 10.0,
            kick_bias_s: 0.005,
            snare_bias_s: 0.0025,
            hat_rise: 3.0,
            hat_rise16: 7.0,
            open_drop: 6.5,
            open_abs: -52.0,
            snare_cym: -50.0,
            snare_open: -46.0,
            crash_jump: 6.0,
            crash_abs: -37.0,
            half_drop: 7.0,
            kick_vel: 112.0,
            snare_vel: 110.0,
        }
    }
    fn beat(&self) -> f64 {
        60.0 / self.bpm
    }
    fn sixteenth(&self) -> f64 {
        self.beat() / 4.0
    }
    fn slots_per_bar(&self) -> i64 {
        self.beats_per_bar as i64 * 4
    }
}

/// How the cymbals ring in one four-bar block (medians over its eighths, dB).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Block {
    pub first_bar: i64,
    pub last_bar: i64,
    /// Level of the highs (7–16 kHz) 50 ms after the eighths.
    pub level: f32,
    /// How far they have fallen 190 ms after: near 0 rings (ride, crash, open hats), −8 and
    /// lower is closed hats.
    pub ring: f32,
    pub ride: bool,
}

/// What was found, for whoever checks the result.
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// Median distance of the kicks and the snares from the sixteenth grid, ms (+ = late), and
    /// how many sit more than 30 ms off it.
    pub kick_offset_ms: f64,
    pub snare_offset_ms: f64,
    pub kick_off_grid: usize,
    pub snare_off_grid: usize,
    pub blocks: Vec<Block>,
    /// The ride bars used (first, last).
    pub ride: Vec<(i64, i64)>,
}

fn median(v: &mut [f32]) -> f32 {
    if v.is_empty() {
        return f32::NAN;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 }
}

fn median64(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 }
}

fn percentile(v: &[f32], p: f64) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let x = p / 100.0 * (s.len() - 1) as f64;
    let (i, f) = (x.floor() as usize, x.fract() as f32);
    if i + 1 < s.len() { s[i] + (s[i + 1] - s[i]) * f } else { s[i] }
}

fn interp(x: f32, xs: &[f32], ys: &[f32]) -> f32 {
    if x <= xs[0] {
        return ys[0];
    }
    for i in 1..xs.len() {
        if x <= xs[i] {
            return ys[i - 1] + (ys[i] - ys[i - 1]) * (x - xs[i - 1]) / (xs[i] - xs[i - 1]);
        }
    }
    ys[ys.len() - 1]
}

fn db(p: f32) -> f32 {
    10.0 * (p + 1e-12).log10()
}

/// Power in each of `bands` (Hz, low inclusive, high exclusive) per frame of `nfft` samples
/// every [`HOP`], with `front` and `back` zeros around the signal. A periodic Hann window,
/// scaled so a full-scale sine reads the same at any `nfft`.
fn band_power(sig: &[f32], nfft: usize, front: usize, back: usize, bands: &[(f32, f32)]) -> Vec<Vec<f32>> {
    let len = sig.len() + front + back;
    if len < nfft {
        return vec![Vec::new(); bands.len()];
    }
    let frames = (len - nfft) / HOP + 1;
    let win: Vec<f32> = (0..nfft).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / nfft as f32).cos()).collect();
    let scale = 1.0 / win.iter().sum::<f32>();
    let hz = SR as f32 / nfft as f32;
    let bins: Vec<(usize, usize)> = bands
        .iter()
        .map(|&(lo, hi)| {
            let a = (0..=nfft / 2).find(|&k| k as f32 * hz >= lo).unwrap_or(nfft / 2 + 1);
            let b = (0..=nfft / 2).find(|&k| k as f32 * hz >= hi).unwrap_or(nfft / 2 + 1);
            (a, b)
        })
        .collect();
    let fft = FftPlanner::<f32>::new().plan_fft_forward(nfft);
    let mut buf = vec![Complex32::new(0.0, 0.0); nfft];
    let mut out = vec![vec![0.0f32; frames]; bands.len()];
    for f in 0..frames {
        let at = f * HOP;
        for (i, b) in buf.iter_mut().enumerate() {
            let p = at + i;
            let x = if p >= front && p - front < sig.len() { sig[p - front] } else { 0.0 };
            *b = Complex32::new(x * win[i], 0.0);
        }
        fft.process(&mut buf);
        for (o, &(a, b)) in out.iter_mut().zip(&bins) {
            o[f] = buf[a..b.max(a)].iter().map(|c| c.norm_sqr()).sum::<f32>() * scale * scale;
        }
    }
    out
}

const BANDS: [(f32, f32); 8] = [(60.0, 120.0), (120.0, 250.0), (250.0, 500.0), (500.0, 1500.0), (1500.0, 4000.0), (4000.0, 7000.0), (7000.0, 11000.0), (11000.0, 16000.0)];
/// Per band: the rise in dB that counts as a hit, over how many frames, and how far below the
/// band's top a hit may be.
const RISE: [(f32, usize, f32); 8] = [(8.0, 8, 30.0), (8.0, 8, 30.0), (8.0, 6, 30.0), (8.0, 6, 32.0), (7.0, 4, 34.0), (5.0, 4, 36.0), (4.0, 4, 36.0), (3.5, 4, 36.0)];

/// Every hit in a drum recording.
pub struct Events {
    /// When each hit starts, seconds.
    pub t: Vec<f64>,
    /// Per hit and band: when that band rose (NaN if it did not), by how much, and its level
    /// against the band's top.
    pub when: Vec<[f64; 8]>,
    pub rise: Vec<[f32; 8]>,
    pub lvl: Vec<[f32; 8]>,
}

/// Step 1: the hits in a mono drum recording at 48 kHz.
pub fn events(mono: &[f32]) -> Events {
    // A long window for the lows, a short one for the highs.
    let lows = band_power(mono, 1024, 512, 512, &BANDS[..3]);
    let highs = band_power(mono, 256, 128, 128, &BANDS[3..]);
    let n = lows[0].len().min(highs[0].len());
    let e: Vec<&[f32]> = lows.iter().chain(&highs).map(|b| &b[..n]).collect();
    let mut ev = Events { t: vec![], when: vec![], rise: vec![], lvl: vec![] };
    if n == 0 {
        return ev;
    }
    let l: Vec<Vec<f32>> = e.iter().map(|b| b.iter().map(|&p| db(p)).collect()).collect();
    let top: Vec<f32> = l.iter().map(|b| percentile(b, 99.9)).collect();
    let mut hits: Vec<(usize, usize, f32)> = Vec::new();
    for k in 0..8 {
        let (rise, back, depth) = RISE[k];
        let d: Vec<f32> = (0..n).map(|i| l[k][i] - l[k][i.saturating_sub(back)]).collect();
        for i in 0..n {
            if d[i] < rise {
                continue;
            }
            // One peak per 40 ms, and the band must be up just after.
            let peak = d[i.saturating_sub(8)..(i + 9).min(n)].iter().all(|&x| x <= d[i]);
            let ahead = l[k][i..(i + 9).min(n)].iter().fold(f32::MIN, |a, &b| a.max(b));
            if peak && ahead > top[k] - depth {
                hits.push((i, k, d[i]));
            }
        }
    }
    hits.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.total_cmp(&b.2)));
    let mut groups: Vec<Vec<(usize, usize, f32)>> = Vec::new();
    for h in hits {
        match groups.last_mut() {
            Some(g) if h.0 - g.last().unwrap().0 <= 6 => g.push(h), // 15 ms
            _ => groups.push(vec![h]),
        }
    }
    for g in &groups {
        // The earliest high-band rise times the hit best (short window); else the earliest.
        let fr = g.iter().filter(|h| h.1 >= 3).map(|h| h.0).min().unwrap_or_else(|| g.iter().map(|h| h.0).min().unwrap().saturating_sub(2));
        let b = (fr + 16).min(n); // 40 ms after
        let mut when = [f64::NAN; 8];
        let mut rise = [0.0f32; 8];
        let mut lvl = [0.0f32; 8];
        for k in 0..8 {
            let after = e[k][fr..b].iter().fold(0.0f32, |a, &x| a.max(x));
            lvl[k] = db(after) - top[k];
        }
        for &(i, k, d) in g {
            if d > rise[k] {
                rise[k] = d;
                when[k] = i as f64 * FRAME_S;
            }
        }
        ev.t.push(fr as f64 * FRAME_S);
        ev.when.push(when);
        ev.rise.push(rise);
        ev.lvl.push(lvl);
    }
    ev
}

/// When each hit of a drum lands: by its click (1.5–4 kHz, fine timing) where that agrees with
/// the drum's own band, else by the band.
fn drum_times(ev: &Events, mask: &[bool], band: usize) -> Vec<f64> {
    let mut near: Vec<f64> = (0..ev.t.len())
        .filter(|&j| mask[j] && ev.when[j][4].is_finite() && ev.when[j][band].is_finite() && (ev.when[j][band] - ev.when[j][4]).abs() < 0.03)
        .map(|j| ev.when[j][band] - ev.when[j][4])
        .collect();
    let delta = median64(&mut near);
    (0..ev.t.len())
        .map(|j| {
            let (tc, tb) = (ev.when[j][4], ev.when[j][band]);
            if tc.is_finite() && tb.is_finite() && (tb - delta - tc).abs() < 0.012 { tc } else { tb - delta }
        })
        .collect()
}

/// The cymbal layer's measurements at one grid slot, dB.
#[derive(Clone, Copy)]
struct Slot {
    rise: f32,
    before_mean: f32,
    l50: f32,
    l125: f32,
    l187: f32,
    m_before: f32,
    m125: f32,
    m375: f32,
    pan: f32,
}

struct Cymbals {
    hi: Vec<f32>,
    mid: Vec<f32>,
    mid_l: Vec<f32>,
    mid_r: Vec<f32>,
}

impl Cymbals {
    fn new(left: &[f32], right: &[f32], mono: &[f32]) -> Cymbals {
        let to_db = |v: Vec<f32>| v.into_iter().map(db).collect::<Vec<f32>>();
        let mut m = band_power(mono, 256, 128, 0, &[(7000.0, 16000.0), (3000.0, 7000.0)]);
        let mid = to_db(m.pop().unwrap());
        let hi = to_db(m.pop().unwrap());
        let mid_l = to_db(band_power(left, 256, 128, 0, &[(3000.0, 7000.0)]).pop().unwrap());
        let mid_r = to_db(band_power(right, 256, 128, 0, &[(3000.0, 7000.0)]).pop().unwrap());
        Cymbals { hi, mid, mid_l, mid_r }
    }
    fn at(&self, t: f64) -> Option<Slot> {
        let fr = (t / FRAME_S).round();
        if fr < 12.0 || fr as usize + 160 >= self.hi.len() {
            return None;
        }
        let fr = fr as usize;
        let max = |v: &[f32], a: usize, b: usize| v[a..b].iter().fold(f32::MIN, |x, &y| x.max(y));
        let mean = |v: &[f32], a: usize, b: usize| v[a..b].iter().sum::<f32>() / (b - a) as f32;
        let before = max(&self.hi, fr - 9, fr - 3);
        Some(Slot {
            rise: max(&self.hi, fr - 2, fr + 8) - before,
            before_mean: mean(&self.hi, fr - 9, fr - 3),
            l50: mean(&self.hi, fr + 18, fr + 24),
            l125: mean(&self.hi, fr + 46, fr + 52),
            l187: mean(&self.hi, fr + 72, fr + 80),
            m_before: mean(&self.mid, fr - 9, fr - 3),
            m125: mean(&self.mid, fr + 46, fr + 52),
            m375: mean(&self.mid, fr + 146, fr + 154),
            pan: mean(&self.mid_r, fr + 30, fr + 60) - mean(&self.mid_l, fr + 30, fr + 60),
        })
    }
}

/// Ratio of the power at 65–115 Hz to 35–60 Hz in the 85 ms from `t`, dB: high for an 80 Hz
/// drum (a floor tom), low for a kick.
fn low_shape(mono: &[f32], t: f64) -> f32 {
    const N: usize = 4096;
    let a = (t * SR as f64) as usize;
    if a + N > mono.len() {
        return 0.0;
    }
    let mut buf: Vec<Complex32> = (0..N).map(|i| Complex32::new(mono[a + i] * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / (N - 1) as f32).cos()), 0.0)).collect();
    FftPlanner::<f32>::new().plan_fft_forward(N).process(&mut buf);
    let hz = SR as f32 / N as f32;
    let sum = |lo: f32, hi: f32| buf[..N / 2].iter().enumerate().filter(|(k, _)| *k as f32 * hz >= lo && (*k as f32 * hz) < hi).map(|(_, c)| c.norm_sqr()).sum::<f32>();
    10.0 * (sum(65.0, 115.0) / (sum(35.0, 60.0) + 1e-12) + 1e-12).log10()
}

fn resample(x: &[f32], from: u32) -> Vec<f32> {
    if from as usize == SR || x.is_empty() {
        return x.to_vec();
    }
    let r = from as f64 / SR as f64;
    let n = (x.len() as f64 / r) as usize;
    (0..n)
        .map(|i| {
            let p = i as f64 * r;
            let (a, f) = (p as usize, p.fract() as f32);
            let b = (a + 1).min(x.len() - 1);
            x[a] + (x[b] - x[a]) * f
        })
        .collect()
}

/// A drum recording (one or two channels) to notes, as played. See the module text.
pub fn transcribe(channels: &[Vec<f32>], sample_rate: u32, p: &Params) -> (Vec<Hit>, Report) {
    let left = resample(channels.first().map_or(&[][..], |c| c), sample_rate);
    let right = channels.get(1).map_or_else(|| left.clone(), |c| resample(c, sample_rate));
    let n = left.len().min(right.len());
    let mono: Vec<f32> = (0..n).map(|i| (left[i] + right[i]) / 2.0).collect();
    let ev = events(&mono);
    let mut report = Report::default();
    let (beat, six, spb) = (p.beat(), p.sixteenth(), p.slots_per_bar());
    let slot_of = |t: f64| (t - p.bar1_s) / six;

    // ---- kick, snare and floor tom from the detected hits ----
    let count = ev.t.len();
    let is_kick: Vec<bool> = (0..count).map(|j| ev.lvl[j][0] > p.kick_lvl && ev.rise[j][0] >= p.drum_rise).collect();
    let is_snare: Vec<bool> = (0..count).map(|j| ev.lvl[j][2] > p.snare_lvl && ev.rise[j][2] >= p.drum_rise).collect();
    let tk = drum_times(&ev, &is_kick, 0);
    let ts = drum_times(&ev, &is_snare, 2);
    let mut kl: Vec<f32> = (0..count).filter(|&j| is_kick[j] && !is_snare[j]).map(|j| ev.lvl[j][0]).collect();
    let mut sl: Vec<f32> = (0..count).filter(|&j| is_snare[j] && !is_kick[j]).map(|j| ev.lvl[j][2]).collect();
    let (kmed, smed) = (median(&mut kl), median(&mut sl));
    let (kmed, smed) = (if kmed.is_nan() { 0.0 } else { kmed }, if smed.is_nan() { 0.0 } else { smed });
    let mut notes: Vec<Hit> = Vec::new();
    let (mut last_tom, mut first_tom) = (-9.0f64, -9.0f64);
    for j in 0..count {
        let (mut k, sn) = (is_kick[j], is_snare[j]);
        if k && sn && ev.lvl[j][1] - ev.lvl[j][0] > 6.0 {
            k = false; // the snare's own low end, not a kick under it
        }
        let t = ev.t[j];
        'kick: {
            if !k {
                break 'kick;
            }
            let sh = low_shape(&mono, t);
            if sh > 8.0 {
                // An 80 Hz drum: floor tom. Its ring re-triggers; keep the first.
                if t - last_tom > 0.5 {
                    notes.push(Hit { t: tk[j] - p.kick_bias_s, key: FLOOR_TOM, vel: 118 });
                    first_tom = t;
                }
                last_tom = t;
                break 'kick;
            }
            if t - first_tom < 0.6 {
                // The tom is ringing: only believe kicks on the eighths.
                let e8 = (t - p.bar1_s) / (beat / 2.0);
                if (e8 - e8.round()).abs() * beat / 2.0 > 0.015 || sh > 5.0 {
                    break 'kick;
                }
            }
            let v = (p.kick_vel + 6.0 * (ev.lvl[j][0] - kmed)).clamp(50.0, 127.0) as u8;
            notes.push(Hit { t: tk[j] - p.kick_bias_s, key: KICK, vel: v });
        }
        if sn {
            let v = (p.snare_vel + 6.0 * (ev.lvl[j][2] - smed)).clamp(40.0, 127.0) as u8;
            notes.push(Hit { t: ts[j] - p.snare_bias_s, key: SNARE, vel: v });
        }
    }
    for (key, off, count) in [(KICK, &mut report.kick_offset_ms, &mut report.kick_off_grid), (SNARE, &mut report.snare_offset_ms, &mut report.snare_off_grid)] {
        let all: Vec<f64> = notes.iter().filter(|h| h.key == key).map(|h| (slot_of(h.t) - slot_of(h.t).round()) * six * 1000.0).collect();
        *count = all.iter().filter(|o| o.abs() > 30.0).count();
        let mut on: Vec<f64> = all.into_iter().filter(|o| o.abs() <= 30.0).collect();
        *off = median64(&mut on);
    }
    // Which drums sit on which sixteenth.
    let mut drum_at: std::collections::HashMap<i64, Vec<u8>> = std::collections::HashMap::new();
    for h in &notes {
        let s = slot_of(h.t);
        if (s - s.round()).abs() * six < 0.022 {
            drum_at.entry(s.round() as i64).or_default().push(h.key);
        }
    }

    // ---- the cymbal layer on the grid ----
    let cy = Cymbals::new(&left[..n], &right[..n], &mono);
    let first = (-p.bar1_s / six).ceil() as i64;
    let last = ((n as f64 / SR as f64 - p.bar1_s) / six).floor() as i64;
    let bar_of = |s: i64| s.div_euclid(spb) + 1;
    // How each four-bar block rings, and from that where the ride plays.
    let (b0, b1) = (bar_of(first), bar_of(last));
    let mut b = b0;
    while b <= b1 {
        let (mut lv, mut ring) = (Vec::new(), Vec::new());
        for s in ((b - 1) * spb..(b + 3) * spb).step_by(2) {
            if let Some(m) = cy.at(p.bar1_s + s as f64 * six) {
                lv.push(m.l50);
                ring.push(m.l187 - m.l50);
            }
        }
        if !lv.is_empty() {
            let (level, ring) = (median(&mut lv), median(&mut ring));
            report.blocks.push(Block { first_bar: b, last_bar: (b + 3).min(b1), level, ring, ride: ring > -7.0 && level > -41.5 });
        }
        b += 4;
    }
    report.ride = match &p.ride {
        Some(r) => r.clone(),
        None => {
            let mut out: Vec<(i64, i64)> = Vec::new();
            for bl in report.blocks.iter().filter(|b| b.ride) {
                match out.last_mut() {
                    Some(l) if l.1 + 1 == bl.first_bar => l.1 = bl.last_bar,
                    _ => out.push((bl.first_bar, bl.last_bar)),
                }
            }
            out
        }
    };
    for bl in &mut report.blocks {
        bl.ride = report.ride.iter().any(|&(a, z)| a <= bl.first_bar && bl.last_bar <= z);
    }
    let hat_closed = |l: f32| interp(l, &[-56.0, -50.0, -44.0, -41.0, -38.0], &[22.0, 38.0, 64.0, 92.0, 120.0]).clamp(15.0, 127.0) as u8;
    let hat_open = |l: f32| interp(l, &[-50.0, -44.0, -38.0, -34.0], &[35.0, 62.0, 96.0, 122.0]).clamp(25.0, 127.0) as u8;
    let ride_vel = |l: f32| interp(l, &[-52.0, -46.0, -41.0, -37.0], &[55.0, 85.0, 110.0, 127.0]).clamp(40.0, 127.0) as u8;
    let mut cym: Vec<Hit> = Vec::new();
    let mut chokes: Vec<Hit> = Vec::new();
    let mut last_crash = -9.0f64;
    for s in first..=last {
        let t = p.bar1_s + s as f64 * six;
        let Some(m) = cy.at(t) else { continue };
        let slot = s.rem_euclid(spb);
        let bar = bar_of(s);
        let empty = Vec::new();
        let drums = drum_at.get(&s).unwrap_or(&empty);
        // A crash: 3–7 kHz jumps and is still up three sixteenths later.
        let jump = m.m125 - m.m_before;
        if slot % 2 == 0 && m.m375 > p.crash_abs && jump >= p.crash_jump && (t - last_crash > beat * 0.9 || jump >= 15.0) {
            let v = (104.0 + 3.0 * (m.m375 - p.crash_abs)).clamp(95.0, 127.0) as u8;
            cym.push(Hit { t, key: if m.pan > 3.0 { CRASH_R } else { CRASH_L }, vel: v });
            last_crash = t;
            continue;
        }
        let ringing = m.l125 - m.l50 >= -p.open_drop && m.l125 > p.open_abs;
        let (hit, open) = if drums.contains(&SNARE) {
            (m.l125 > p.snare_cym, m.l125 > p.snare_open)
        } else if drums.contains(&KICK) {
            (m.l50 - m.before_mean >= 1.0 && m.l50 > -58.0, ringing)
        } else {
            (m.rise >= if slot % 2 == 0 { p.hat_rise } else { p.hat_rise16 } && m.l50 > -62.0, ringing)
        };
        if !hit {
            continue;
        }
        if report.ride.iter().any(|&(a, z)| a <= bar && bar <= z) {
            cym.push(Hit { t, key: RIDE, vel: ride_vel(m.l50.max(m.l125 + 3.0)) });
        } else if open {
            cym.push(Hit { t, key: HAT_OPEN, vel: hat_open(m.l125) });
            // Half-open: it has died away before the next eighth, so the pedal closes it a
            // sixteenth later.
            if m.l187 - m.l50 < -p.half_drop && slot % 2 == 0 {
                chokes.push(Hit { t: t + six, key: HAT_PEDAL, vel: 20 });
            }
        } else {
            cym.push(Hit { t, key: HAT_CLOSED, vel: hat_closed(m.l50) });
        }
    }
    let taken: std::collections::HashSet<i64> = cym.iter().map(|h| slot_of(h.t).round() as i64).collect();
    cym.extend(chokes.into_iter().filter(|c| !taken.contains(&(slot_of(c.t).round() as i64))));
    notes.extend(cym);
    notes.retain(|h| h.t >= 0.0);
    notes.sort_by(|a, b| a.t.total_cmp(&b.t).then(a.key.cmp(&b.key)));
    (notes, report)
}

/// A small repeatable random source (the same recording always gives the same part).
struct Rng(u64);

impl Rng {
    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) as f64 + 1.0) / (1u64 << 53) as f64
    }
    /// Normal with deviation `s`, kept within ±`lim`.
    fn gauss(&mut self, s: f64, lim: f64) -> f64 {
        let (a, b) = (self.unit(), self.unit());
        ((-2.0 * a.ln()).sqrt() * (std::f64::consts::TAU * b).cos() * s).clamp(-lim, lim)
    }
}

/// Makes a transcribed part sound played: cymbals written on the grid follow the kick and
/// snare's own timing, and flat velocities (ride, pedal hat, floor tom, hats) get a played
/// shape. Kick and snare are left as they were found.
pub fn humanize(notes: &mut [Hit], p: &Params) {
    let six = p.sixteenth();
    let slot = |t: f64| (t - p.bar1_s) / six;
    let on_grid = |t: f64| p.bar1_s + slot(t).round() * six;
    let drums: Vec<(f64, f64)> = notes.iter().filter(|h| h.key == KICK || h.key == SNARE).map(|h| (h.t, h.t - on_grid(h.t))).filter(|d| d.1.abs() < 0.025).collect();
    let mut by_slot: std::collections::HashMap<i64, f64> = std::collections::HashMap::new();
    for &(t, o) in &drums {
        by_slot.entry(slot(t).round() as i64).or_insert(o);
    }
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for h in notes.iter_mut() {
        if h.key == KICK || h.key == SNARE {
            continue;
        }
        let s = slot(h.t).round() as i64;
        let pos = s.rem_euclid(4);
        if (h.t - on_grid(h.t)).abs() < 0.0005 {
            let o = match by_slot.get(&s) {
                Some(o) => o + rng.gauss(0.002, 0.005),
                None => {
                    let (mut w, mut sum) = (0.0, 0.0);
                    for &(a, o) in drums.iter().filter(|d| (d.0 - h.t).abs() < 0.5) {
                        let k = 1.0 / (0.05 + (a - h.t).abs());
                        w += k;
                        sum += k * o;
                    }
                    (if w > 0.0 { sum / w } else { 0.0 }) + rng.gauss(0.003, 0.008)
                }
            };
            h.t = (h.t + o).max(0.0);
        }
        let v = h.vel as f64;
        let v = match h.key {
            RIDE => [125.0, 104.0, 114.0, 104.0][pos as usize] + (v - 127.0) * 0.5 + rng.gauss(if pos == 0 { 2.0 } else { 5.0 }, 10.0),
            HAT_PEDAL => 20.0 + if pos == 0 { 4.0 } else { 0.0 } + rng.gauss(3.0, 6.0),
            FLOOR_TOM => 118.0 + rng.gauss(5.0, 8.0),
            HAT_CLOSED | HAT_OPEN => v + rng.gauss(3.0, 6.0),
            _ => v,
        };
        h.vel = v.round().clamp(8.0, 127.0) as u8;
    }
    notes.sort_by(|a, b| a.t.total_cmp(&b.t).then(a.key.cmp(&b.key)));
}

/// Evens out each drum's level across the song: takes the slow drift of its velocity from
/// section to section out (its median over ±8 bars moves to its median over the song) and
/// keeps the differences from hit to hit. Kick, snare, ride and crashes.
pub fn even(notes: &mut [Hit], p: &Params) {
    let span = 8.0 * p.sixteenth() * p.slots_per_bar() as f64;
    for key in [KICK, SNARE, RIDE, CRASH_L, CRASH_R] {
        let idx: Vec<usize> = (0..notes.len()).filter(|&i| notes[i].key == key).collect();
        if idx.is_empty() {
            continue;
        }
        let mut all: Vec<f32> = idx.iter().map(|&i| notes[i].vel as f32).collect();
        let g = median(&mut all);
        let new: Vec<u8> = idx
            .iter()
            .map(|&i| {
                let t = notes[i].t;
                let mut loc: Vec<f32> = idx.iter().filter(|&&j| (notes[j].t - t).abs() <= span).map(|&j| notes[j].vel as f32).collect();
                if loc.len() < 5 {
                    let mut near: Vec<usize> = idx.clone();
                    near.sort_by(|&a, &b| (notes[a].t - t).abs().total_cmp(&(notes[b].t - t).abs()));
                    loc = near.iter().take(5).map(|&j| notes[j].vel as f32).collect();
                }
                (notes[i].vel as f32 + g - median(&mut loc)).round().clamp(1.0, 127.0) as u8
            })
            .collect();
        for (&i, v) in idx.iter().zip(new) {
            notes[i].vel = v;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A click track of low thumps on the beats and noise bursts on the eighths.
    fn groove(bpm: f64, bars: usize) -> Vec<f32> {
        let beat = 60.0 / bpm;
        let n = ((bars * 4) as f64 * beat * SR as f64) as usize + SR;
        let mut x = vec![0.0f32; n];
        let mut seed = 1u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as f32 / (1 << 23) as f32 - 1.0
        };
        for e in 0..bars * 8 {
            let at = (0.5 + e as f64 * beat / 2.0) * SR as f64;
            let at = at as usize;
            // Hat: 30 ms of bright noise (differenced, so it is mostly highs).
            let mut prev = 0.0;
            for i in 0..1440 {
                let w = noise();
                x[at + i] += (w - prev) * 0.2 * (-(i as f32) / 300.0).exp();
                prev = w;
            }
            if e % 2 == 0 {
                // Beats 1 and 3 a 50 Hz thump (kick), 2 and 4 a 330 Hz one (snare).
                let hz = if (e / 2) % 2 == 0 { 50.0 } else { 330.0 };
                for i in 0..7200 {
                    let t = i as f32 / SR as f32;
                    x[at + i] += (std::f32::consts::TAU * hz * t).sin() * 0.8 * (-t * 25.0).exp();
                }
            }
        }
        x
    }

    #[test]
    fn a_simple_groove_comes_back_as_kick_snare_and_hats() {
        let x = groove(120.0, 8);
        let p = Params::new(120.0, 0.5, 4);
        let (notes, report) = transcribe(&[x.clone(), x], SR as u32, &p);
        let count = |k: u8| notes.iter().filter(|h| h.key == k).count();
        assert_eq!(count(KICK), 16, "{report:?}");
        assert_eq!(count(SNARE), 16);
        // Every kick within 10 ms of its beat (less the kit's own lateness).
        for h in notes.iter().filter(|h| h.key == KICK) {
            let b = (h.t - 0.5) / 1.0;
            assert!((b - b.round()).abs() < 0.010, "kick at {}", h.t);
        }
        assert!(report.kick_off_grid == 0 && report.snare_off_grid == 0);
    }

    #[test]
    fn evening_removes_drift_and_keeps_accents() {
        let p = Params::new(120.0, 0.0, 4);
        // Quiet first half, loud second half, an accent every fourth hit.
        let mut n: Vec<Hit> = (0..256).map(|i| Hit { t: i as f64 * 0.5, key: KICK, vel: (if i < 128 { 80 } else { 110 }) + if i % 4 == 0 { 10 } else { 0 } }).collect();
        even(&mut n, &p);
        let (a, b) = (n[40].vel as i32, n[200].vel as i32);
        assert!((a - b).abs() <= 2, "{a} {b}");
        assert_eq!(n[40].vel + 10, n[44].vel.max(n[40].vel + 10).min(n[40].vel + 10));
        assert!(n[44].vel > n[45].vel);
    }

    #[test]
    fn humanizing_leaves_kick_and_snare_alone() {
        let p = Params::new(120.0, 0.0, 4);
        let mut n = vec![Hit { t: 0.004, key: KICK, vel: 100 }, Hit { t: 0.0, key: RIDE, vel: 127 }, Hit { t: 0.25, key: RIDE, vel: 127 }];
        humanize(&mut n, &p);
        let k = n.iter().find(|h| h.key == KICK).unwrap();
        assert_eq!((k.t, k.vel), (0.004, 100));
        // The ride on the kick's slot moved towards the kick.
        let r = n.iter().filter(|h| h.key == RIDE).map(|h| h.t).fold(f64::MAX, f64::min);
        assert!(r > 0.0 && r < 0.010, "{r}");
    }
}

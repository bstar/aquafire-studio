//! Audio analysis for Aquafire Studio.
//!
//! - [`onsets`]: drum hits from a spectral-flux novelty curve (1024-point frames, 128 hop),
//!   with sub-frame peak times and a low-band (kick) strength per hit.
//! - [`fit_grid`]: how well the hits sit on a fixed-BPM eighth-note grid: phase, share on the
//!   grid, linear drift and the tempo that would remove it, per-20 s median offsets.
//! - [`downbeat`]: which eighth-note phase is beat 1 (kick-weighted), and where bar 1 falls.
//! - [`sections`]: song sections from which stems play in each 4-bar phrase.
//! - [`grade`]: a recorded take against the stem it replaces: timing, notes, sung pitch.
//!
//! Everything here is pure computation on mono `f32` samples, so it is tested without audio
//! hardware and runs off the audio thread.

pub mod repeats;
pub mod drums;
pub mod kitmatch;
pub mod soundmatch;
pub mod grade;
pub mod harmony;

use rustfft::{FftPlanner, num_complex::Complex};
use aquafire_studio_model::{Role, Section};

const FRAME: usize = 1024;
const HOP: usize = 128;

/// One detected hit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Onset {
    /// Seconds from the start of the audio.
    pub t: f64,
    /// Novelty peak height (arbitrary units).
    pub strength: f32,
    /// Share of the novelty below ~150 Hz: high for kicks, low for hats.
    pub low: f32,
}

/// Mixes interleaved or per-channel audio down to mono.
pub fn to_mono(channels: &[Vec<f32>]) -> Vec<f32> {
    let n = channels.iter().map(|c| c.len()).max().unwrap_or(0);
    let k = channels.len().max(1) as f32;
    (0..n).map(|i| channels.iter().map(|c| c.get(i).copied().unwrap_or(0.0)).sum::<f32>() / k).collect()
}

/// Detects hits in a (drum) signal.
pub fn onsets(mono: &[f32], sample_rate: u32) -> Vec<Onset> {
    if mono.len() < FRAME * 2 {
        return Vec::new();
    }
    let sr = sample_rate as f64;
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(FRAME);
    let window: Vec<f32> = (0..FRAME).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / FRAME as f32).cos()).collect();
    let bins = FRAME / 2 + 1;
    let low_bins = ((150.0 / sr * FRAME as f64).ceil() as usize).max(2);
    let frames = (mono.len() - FRAME) / HOP + 1;

    let mut prev = vec![0.0f32; bins];
    let mut cur = vec![0.0f32; bins];
    let mut buf = vec![Complex::new(0.0f32, 0.0); FRAME];
    let mut prev_lin = vec![0.0f32; bins];
    let mut cur_lin = vec![0.0f32; bins];
    let mut flux = Vec::with_capacity(frames);
    let mut flux_low = Vec::with_capacity(frames);
    let mut lin_total = Vec::with_capacity(frames);
    for f in 0..frames {
        let off = f * HOP;
        for i in 0..FRAME {
            buf[i] = Complex::new(mono[off + i] * window[i], 0.0);
        }
        fft.process(&mut buf);
        // Log-magnitude flux finds hits of every kind; linear-magnitude flux tells kicks apart,
        // because a kick's low-frequency energy dominates the linear spectrum.
        let (mut total, mut lin, mut lin_low) = (0.0f32, 0.0f32, 0.0f32);
        for b in 0..bins {
            let m = buf[b].norm();
            cur[b] = (1.0 + 100.0 * m).ln();
            cur_lin[b] = m;
            total += (cur[b] - prev[b]).max(0.0);
            let dl = (cur_lin[b] - prev_lin[b]).max(0.0);
            lin += dl;
            if b < low_bins {
                lin_low += dl;
            }
        }
        std::mem::swap(&mut prev, &mut cur);
        std::mem::swap(&mut prev_lin, &mut cur_lin);
        // The first frame has no predecessor; its flux is the whole spectrum.
        flux.push(if f == 0 { 0.0 } else { total });
        flux_low.push(if f == 0 { 0.0 } else { lin_low });
        lin_total.push(if f == 0 { 0.0 } else { lin });
    }

    // Remove the slowly varying part (64-frame moving mean) so loud passages don't swamp quiet ones.
    let w = 64usize;
    let mut prefix = vec![0.0f64; flux.len() + 1];
    for (i, v) in flux.iter().enumerate() {
        prefix[i + 1] = prefix[i] + *v as f64;
    }
    let nov: Vec<f32> = (0..flux.len())
        .map(|i| {
            let a = i.saturating_sub(w / 2);
            let b = (i + w / 2).min(flux.len());
            let mean = (prefix[b] - prefix[a]) / (b - a) as f64;
            (flux[i] as f64 - mean).max(0.0) as f32
        })
        .collect();

    // Peaks above the 97th percentile, at least 90 ms apart.
    let mut sorted = nov.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let threshold = sorted[((sorted.len() as f64 * 0.97) as usize).min(sorted.len() - 1)].max(1e-6);
    let min_gap = ((0.09 * sr) / HOP as f64).round() as usize;
    let mut picked: Vec<usize> = Vec::new();
    for i in 1..nov.len().saturating_sub(1) {
        if nov[i] < threshold || nov[i] < nov[i - 1] || nov[i] < nov[i + 1] {
            continue;
        }
        if let Some(&last) = picked.last()
            && i - last < min_gap {
                if nov[i] > nov[last] {
                    picked.pop();
                } else {
                    continue;
                }
            }
        picked.push(i);
    }

    // Frame f's flux is the change from frame f-1 to f; its time is the centre of frame f.
    let frame_t = |x: f64| (x * HOP as f64 + FRAME as f64 / 2.0) / sr;
    picked
        .into_iter()
        .map(|i| {
            let (a, b, c) = (nov[i - 1] as f64, nov[i] as f64, nov[i + 1] as f64);
            let den = a - 2.0 * b + c;
            let d = if den.abs() > 1e-12 { (0.5 * (a - c) / den).clamp(-0.5, 0.5) } else { 0.0 };
            let rough = frame_t(i as f64 + d);
            // The low-band share over this frame and the next (an attack can straddle two frames).
            let j = (i + 1).min(flux.len() - 1);
            let lin = lin_total[i] + lin_total[j];
            let low = if lin > 0.0 { (flux_low[i] + flux_low[j]) / lin } else { 0.0 };
            Onset { t: attack_time(mono, sr, rough), strength: nov[i], low }
        })
        .collect()
}

/// Refines a frame-resolution onset to the start of the attack in the waveform: within ±25 ms
/// of `rough`, the first sample whose 1 ms envelope reaches 20% of the local peak. The frame
/// estimate alone runs several ms early (the flux rises as soon as the attack enters the window).
fn attack_time(mono: &[f32], sr: f64, rough: f64) -> f64 {
    let a = (((rough - 0.025) * sr).max(0.0)) as usize;
    let b = (((rough + 0.025) * sr) as usize).min(mono.len());
    if b <= a + 2 {
        return rough;
    }
    let w = ((0.001 * sr) as usize).max(1);
    let env: Vec<f32> = (a..b).map(|i| mono[i.saturating_sub(w / 2)..(i + w / 2 + 1).min(mono.len())].iter().fold(0.0f32, |m, v| m.max(v.abs()))).collect();
    let peak = env.iter().fold(0.0f32, |m, v| m.max(*v));
    if peak <= 0.0 {
        return rough;
    }
    // Look for the rise that leads into the peak, not an earlier, quieter hit in the window.
    let pk = env.iter().position(|v| *v >= peak).unwrap_or(0);
    let mut k = pk;
    while k > 0 && env[k - 1] >= peak * 0.2 {
        k -= 1;
    }
    (a + k) as f64 / sr
}

/// How a set of hits fits a fixed-tempo eighth-note grid.
#[derive(Debug, Clone, PartialEq)]
pub struct GridFit {
    pub bpm: f64,
    /// Grid phase in seconds, in `0..beat/2`.
    pub phase_s: f64,
    pub hits: usize,
    /// Share of hits within 30 ms of the grid.
    pub on_grid: f32,
    /// Linear drift of on-grid hits, ms per minute (positive: the audio runs late, i.e. slower).
    pub drift_ms_per_min: f32,
    pub measured_bpm: f64,
    /// Median offset of on-grid hits per consecutive 20 s window, ms (NaN-free: empty windows are skipped).
    pub windows_ms: Vec<f32>,
}

/// Residual of `t` against an eighth-note grid with the given phase, in seconds (−e/2..e/2).
fn residual(t: f64, phase: f64, eighth: f64) -> f64 {
    let x = (t - phase) / eighth;
    (x - x.round()) * eighth
}

pub fn fit_grid(hits: &[Onset], bpm: f64) -> GridFit {
    let beat = 60.0 / bpm;
    let eighth = beat / 2.0;
    let mut best = (f64::MIN, 0.0);
    for k in 0..2000 {
        let ph = eighth * k as f64 / 2000.0;
        let score: f64 = hits.iter().map(|o| (-(residual(o.t, ph, eighth) / 0.010).powi(2)).exp()).sum();
        if score > best.0 {
            best = (score, ph);
        }
    }
    let phase = best.1;
    let res: Vec<f64> = hits.iter().map(|o| residual(o.t, phase, eighth)).collect();
    let near: Vec<(f64, f64)> = hits.iter().zip(&res).filter(|(_, r)| r.abs() < 0.030).map(|(o, r)| (o.t, *r)).collect();
    let on_grid = if hits.is_empty() { 0.0 } else { near.len() as f32 / hits.len() as f32 };

    // Least-squares slope of residual against time.
    let slope = if near.len() >= 2 {
        let n = near.len() as f64;
        let mt = near.iter().map(|p| p.0).sum::<f64>() / n;
        let mr = near.iter().map(|p| p.1).sum::<f64>() / n;
        let cov: f64 = near.iter().map(|p| (p.0 - mt) * (p.1 - mr)).sum();
        let var: f64 = near.iter().map(|p| (p.0 - mt).powi(2)).sum();
        if var > 0.0 { cov / var } else { 0.0 }
    } else {
        0.0
    };

    let end = hits.last().map(|o| o.t).unwrap_or(0.0);
    let mut windows_ms = Vec::new();
    let mut w0 = 0.0;
    while w0 < end {
        let mut v: Vec<f64> = near.iter().filter(|p| p.0 >= w0 && p.0 < w0 + 20.0).map(|p| p.1).collect();
        if v.len() > 4 {
            v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            windows_ms.push((v[v.len() / 2] * 1000.0) as f32);
        }
        w0 += 20.0;
    }

    GridFit {
        bpm,
        phase_s: phase,
        hits: hits.len(),
        on_grid,
        drift_ms_per_min: (slope * 1000.0 * 60.0) as f32,
        measured_bpm: bpm * (1.0 - slope),
        windows_ms,
    }
}

/// Picks beat 1 among the eighth-note phases (kick-weighted) and returns bar 1's time: the
/// downbeat nearest the first hit, moved forward a bar if it would fall before 0.
pub fn downbeat(hits: &[Onset], fit: &GridFit, beats_per_bar: u32) -> f64 {
    let beat = 60.0 / fit.bpm;
    let eighth = beat / 2.0;
    let bar = beat * beats_per_bar as f64;
    let candidates = (2 * beats_per_bar) as usize;
    let mut best = (f64::MIN, fit.phase_s);
    for k in 0..candidates {
        let c = fit.phase_s + k as f64 * eighth;
        // Kicks land on beat 1 far more than anywhere else; the backbeat (snare) is low in "low".
        let score: f64 = hits
            .iter()
            .filter(|o| {
                let x = (o.t - c) / bar;
                ((x - x.round()) * bar).abs() < 0.030
            })
            .map(|o| (o.strength as f64) * (0.25 + o.low as f64))
            .sum();
        if score > best.0 {
            best = (score, c);
        }
    }
    let c = best.1;
    let first = hits.first().map(|o| o.t).unwrap_or(c);
    let mut b1 = c + ((first - c) / bar).round() * bar;
    while b1 < 0.0 {
        b1 += bar;
    }
    b1
}

/// Root-mean-square level of each bar of a stem: `bars[i]` covers bar `i + 1`.
pub fn bar_levels(mono: &[f32], sample_rate: u32, bar1_s: f64, bar_s: f64, bars: u32) -> Vec<f32> {
    let sr = sample_rate as f64;
    (0..bars)
        .map(|i| {
            let a = ((bar1_s + i as f64 * bar_s) * sr).max(0.0) as usize;
            let b = (((bar1_s + (i + 1) as f64 * bar_s) * sr) as usize).min(mono.len());
            if b <= a {
                return 0.0;
            }
            let e: f64 = mono[a..b].iter().map(|v| (*v as f64).powi(2)).sum();
            (e / (b - a) as f64).sqrt() as f32
        })
        .collect()
}

/// Which stems play in which bars, from per-bar levels.
#[derive(Debug, Clone)]
pub struct Activity {
    pub roles: Vec<Role>,
    /// `active[track][bar]`.
    pub active: Vec<Vec<bool>>,
}

impl Activity {
    pub fn from_levels(roles: Vec<Role>, levels: &[Vec<f32>]) -> Activity {
        let active = levels
            .iter()
            .map(|lv| {
                let mut s: Vec<f32> = lv.clone();
                s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                let p95 = s.get(((s.len() as f64 * 0.95) as usize).min(s.len().saturating_sub(1))).copied().unwrap_or(0.0);
                // Active: within ~20 dB of the stem's own loud level and above −50 dBFS.
                lv.iter().map(|&v| v > p95 * 0.1 && v > 0.003).collect()
            })
            .collect();
        Activity { roles, active }
    }

    fn bars(&self) -> usize {
        self.active.first().map(|a| a.len()).unwrap_or(0)
    }

    fn has(&self, role: Role, bars: std::ops::Range<usize>) -> bool {
        let bars = bars.start.min(self.bars())..bars.end.min(self.bars());
        self.roles.iter().zip(&self.active).any(|(r, a)| *r == role && a[bars.clone()].iter().filter(|x| **x).count() * 2 > bars.len())
    }

    /// One-line summary of a bar range for the assistant ("drums bass guitar lead_vocal").
    pub fn describe(&self, bars: std::ops::Range<usize>) -> String {
        // The song can have grown since this was measured (bars put in, an undo).
        let bars = bars.start.min(self.bars())..bars.end.min(self.bars());
        let mut v: Vec<String> = Vec::new();
        for (r, a) in self.roles.iter().zip(&self.active) {
            let on = a[bars.clone()].iter().filter(|x| **x).count();
            if on * 2 > bars.len() {
                v.push(format!("{r:?}").to_lowercase());
            }
        }
        if v.is_empty() { "silence".into() } else { v.join(" ") }
    }
}

/// Splits the song into sections at 4-bar phrase boundaries where the set of playing stems
/// changes, merges anything shorter than 8 bars into a neighbour, and names them by content.
pub fn sections(act: &Activity) -> Vec<Section> {
    let bars = act.bars();
    if bars == 0 {
        return Vec::new();
    }
    let phrase = 4usize;
    let blocks = bars.div_ceil(phrase);
    let sig = |blk: usize| -> Vec<bool> {
        let r = blk * phrase..((blk + 1) * phrase).min(bars);
        act.active.iter().map(|a| a[r.clone()].iter().filter(|x| **x).count() * 2 >= r.len()).collect()
    };
    let weight = |r: Role| match r {
        Role::LeadVocal | Role::Drums => 3,
        Role::Bass | Role::Guitar | Role::BackingVocal => 2,
        _ => 1,
    };
    let dist = |a: &[bool], b: &[bool]| -> u32 { a.iter().zip(b).zip(&act.roles).filter(|((x, y), _)| x != y).map(|(_, r)| weight(*r)).sum() };

    // Start a new segment when the playing set changes by at least 2 (weighted).
    let mut segs: Vec<(usize, usize)> = Vec::new(); // block ranges
    let mut start = 0;
    let mut cur = sig(0);
    for blk in 1..blocks {
        let s = sig(blk);
        if dist(&s, &cur) >= 2 {
            segs.push((start, blk));
            start = blk;
            cur = s;
        }
    }
    segs.push((start, blocks));

    // Merge segments shorter than 8 bars (2 blocks) into the more similar neighbour.
    loop {
        let Some(i) = segs.iter().position(|(a, b)| b - a < 2) else { break };
        if segs.len() == 1 {
            break;
        }
        let me = sig(segs[i].0);
        let left = if i > 0 { Some(dist(&me, &sig(segs[i - 1].0))) } else { None };
        let right = if i + 1 < segs.len() { Some(dist(&me, &sig(segs[i + 1].0))) } else { None };
        let into_left = match (left, right) {
            (Some(l), Some(r)) => l <= r,
            (Some(_), None) => true,
            _ => false,
        };
        if into_left {
            segs[i - 1].1 = segs[i].1;
        } else {
            segs[i + 1].0 = segs[i].0;
        }
        segs.remove(i);
    }

    let n = segs.len();
    let mut vocal_count = 0;
    let mut inst_count = 0;
    let mut out = Vec::new();
    let mut prev_bars: Option<std::ops::Range<usize>> = None;
    for (k, (a, b)) in segs.iter().enumerate() {
        let r = a * phrase..(b * phrase).min(bars);
        let vocal = act.has(Role::LeadVocal, r.clone());
        let name = if k == 0 && !vocal {
            "Intro".to_string()
        } else if k == n - 1 && !vocal && n > 1 {
            "Outro".to_string()
        } else if vocal {
            vocal_count += 1;
            format!("Vocal {vocal_count}")
        } else {
            inst_count += 1;
            format!("Instrumental {inst_count}")
        };
        let note = match &prev_bars {
            None => act.describe(r.clone()).replace('_', " "),
            Some(p) => change_note(act, p.clone(), r.clone()),
        };
        out.push(Section { name, start_bar: (r.start + 1) as f64, end_bar: (r.end + 1) as f64, note });
        prev_bars = Some(r);
    }
    out
}

fn change_note(act: &Activity, prev: std::ops::Range<usize>, cur: std::ops::Range<usize>) -> String {
    let mut ins = Vec::new();
    let mut outs = Vec::new();
    for (i, r) in act.roles.iter().enumerate() {
        let on = |rg: std::ops::Range<usize>| act.active[i][rg.clone()].iter().filter(|x| **x).count() * 2 > rg.len();
        let name = format!("{r:?}").to_lowercase().replace('_', " ");
        match (on(prev.clone()), on(cur.clone())) {
            (false, true) => ins.push(name),
            (true, false) => outs.push(name),
            _ => {}
        }
    }
    let mut parts = Vec::new();
    if !ins.is_empty() {
        parts.push(format!("{} in", ins.join(", ")));
    }
    if !outs.is_empty() {
        parts.push(format!("{} out", outs.join(", ")));
    }
    if parts.is_empty() { "same parts".into() } else { parts.join(" · ") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describing_bars_past_the_measured_end_does_not_panic() {
        let a = Activity { roles: vec![Role::Drums], active: vec![vec![true; 4]] };
        assert_eq!(a.describe(2..6), "drums");
        assert_eq!(a.describe(5..6), "silence");
    }

    /// A kick on every beat 1 and 3, a snare on 2 and 4, hats on eighths: `bars` bars at `bpm`
    /// starting at `offset` seconds.
    fn drums(bpm: f64, offset: f64, bars: usize, sr: u32) -> Vec<f32> {
        let beat = 60.0 / bpm;
        let len = ((offset + bars as f64 * 4.0 * beat + 1.0) * sr as f64) as usize;
        let mut x = vec![0.0f32; len];
        let mut hit = |t: f64, freq: f64, amp: f32, decay: f64| {
            let s0 = (t * sr as f64) as usize;
            for i in 0..(0.4 * sr as f64) as usize {
                if s0 + i >= x.len() {
                    break;
                }
                let tt = i as f64 / sr as f64;
                let noise = if freq > 1000.0 { (((s0 + i) as u64).wrapping_mul(2654435761) % 1000) as f64 / 500.0 - 1.0 } else { 0.0 };
                let tone = if freq > 1000.0 { noise } else { (2.0 * std::f64::consts::PI * freq * tt).sin() };
                x[s0 + i] += (tone * (-tt * decay).exp()) as f32 * amp;
            }
        };
        for b in 0..bars {
            for q in 0..8 {
                let t = offset + (b * 4) as f64 * beat + q as f64 * beat / 2.0;
                hit(t, 8000.0, 0.15, 60.0);
                if q == 0 || q == 4 {
                    hit(t, 55.0, 0.9, 25.0);
                }
                if q == 2 || q == 6 {
                    hit(t, 200.0, 0.6, 30.0);
                }
            }
        }
        x
    }

    #[test]
    fn fixed_grid_is_found_with_no_drift() {
        let sr = 48_000;
        let x = drums(121.0, 0.37, 24, sr);
        let hits = onsets(&x, sr);
        assert!(hits.len() > 150, "found {} hits", hits.len());
        let fit = fit_grid(&hits, 121.0);
        assert!(fit.on_grid > 0.95, "on grid {}", fit.on_grid);
        assert!(fit.drift_ms_per_min.abs() < 1.0, "drift {}", fit.drift_ms_per_min);
        let b1 = downbeat(&hits, &fit, 4);
        assert!((b1 - 0.37).abs() < 0.006, "bar 1 at {b1}");
    }

    #[test]
    fn slow_audio_shows_positive_drift() {
        let sr = 48_000;
        // Played at 120.9 against a 121 grid: the audio falls behind ~0.8 ms per bar.
        let x = drums(120.9, 0.2, 40, sr);
        let fit = fit_grid(&onsets(&x, sr), 121.0);
        assert!(fit.drift_ms_per_min > 10.0, "drift {}", fit.drift_ms_per_min);
        assert!((fit.measured_bpm - 120.9).abs() < 0.03, "measured {}", fit.measured_bpm);
    }

    #[test]
    fn sections_follow_parts_entering() {
        // 8 bars intro (drums+guitar), 16 bars with vocal, 8 bars instrumental.
        let mk = |ranges: &[(usize, usize)]| -> Vec<f32> { (0..32).map(|b| if ranges.iter().any(|(a, z)| b >= *a && b < *z) { 0.2 } else { 0.0 }).collect() };
        let act = Activity::from_levels(vec![Role::Drums, Role::Guitar, Role::LeadVocal], &[mk(&[(0, 32)]), mk(&[(0, 32)]), mk(&[(8, 24)])]);
        let s = sections(&act);
        let names: Vec<_> = s.iter().map(|x| (x.name.as_str(), x.start_bar, x.end_bar)).collect();
        assert_eq!(names, vec![("Intro", 1.0, 9.0), ("Vocal 1", 9.0, 25.0), ("Outro", 25.0, 33.0)]);
        assert_eq!(s[1].note, "leadvocal in");
    }
}


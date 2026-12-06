//! Grading a recorded take against the stem it replaces (BASELINE › Producer).
//!
//! - **Timing**: how sharply the sound changes in both ([`novelty`], spectral flux), and
//!   the shift at which the two line up best in each half bar ([`lag`]). A half bar that
//!   lines up no better than chance (the take against the reference from elsewhere in the
//!   song) is not timed: a part played as its own reading of the stem is not held to notes
//!   the stem lacks. A guitar's clean signal is used where it was kept: every pick attack
//!   shows in it, which an amp's distortion hides.
//! - **Notes** (an instrument): the pitch classes sounding in each beat of both; bars whose
//!   notes differ are marked as possible mistakes, never scored.
//! - **Pitch** (a voice): the sung note of both every 20 ms ([`pitch_track`], YIN), compared
//!   in cents where both sing, octaves apart counting as the same note.
//!
//! The answer is a [`Grade`] with marks at the bars that need another listen.

use aquafire_studio_model::grade::{Grade, Mark, MarkKind, Pitch, Timing};
use rustfft::{FftPlanner, num_complex::Complex};

const FRAME: usize = 1024;
const HOP: usize = 128;
/// The most marks one grade keeps: the heaviest.
const MAX_MARKS: usize = 40;

/// What to grade. `reference` and `take` are mono, at `sample_rate`, and both start at
/// `start_s` in the song.
pub struct Input<'a> {
    pub reference: &'a [f32],
    /// The take as it is heard, through its amp and effects: what its notes are read from.
    pub take: &'a [f32],
    /// The same take before its amp (a guitar's clean signal), if it was kept: its timing
    /// is read from this, where every pick attack shows.
    pub clean: Option<&'a [f32]>,
    pub sample_rate: u32,
    pub start_s: f64,
    /// Where bar 1 starts in the song, and how long a bar is.
    pub bar1_s: f64,
    pub bar_s: f64,
    pub beats_per_bar: u32,
    /// A voice: pitch is graded too, and the reference is to be sung as it is.
    pub voice: bool,
    /// Stretches of the song (seconds) left out of the score: critiques of that kind there
    /// were dismissed. They are still marked, for the caller to show as dismissed.
    pub ignore: &'a [(f64, f64, MarkKind)],
}

fn hann(n: usize) -> Vec<f32> {
    (0..n).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / n as f32).cos()).collect()
}

fn percentile(v: &[f32], p: f64) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    s[((s.len() as f64 * p) as usize).min(s.len() - 1)]
}

fn median(v: &mut [f32]) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[v.len() / 2]
}

/// How sharply the sound changes, every [`HOP`] samples: the rise of the log spectrum less
/// its slowly varying part (so a loud passage does not swamp a quiet one), with the level
/// of each frame. Frame `f` is centred `(f·HOP + FRAME/2)` samples in.
pub fn novelty(mono: &[f32]) -> (Vec<f32>, Vec<f32>) {
    if mono.len() < FRAME * 2 {
        return (Vec::new(), Vec::new());
    }
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(FRAME);
    let window = hann(FRAME);
    let bins = FRAME / 2 + 1;
    let frames = (mono.len() - FRAME) / HOP + 1;
    let (mut prev, mut cur) = (vec![0.0f32; bins], vec![0.0f32; bins]);
    let mut buf = vec![Complex::new(0.0f32, 0.0); FRAME];
    let (mut flux, mut level) = (Vec::with_capacity(frames), Vec::with_capacity(frames));
    for f in 0..frames {
        let off = f * HOP;
        let mut sq = 0.0f32;
        for i in 0..FRAME {
            let x = mono[off + i];
            sq += x * x;
            buf[i] = Complex::new(x * window[i], 0.0);
        }
        fft.process(&mut buf);
        let mut total = 0.0f32;
        for b in 0..bins {
            cur[b] = (1.0 + 100.0 * buf[b].norm()).ln();
            total += (cur[b] - prev[b]).max(0.0);
        }
        std::mem::swap(&mut prev, &mut cur);
        flux.push(if f == 0 { 0.0 } else { total });
        level.push((sq / FRAME as f32).sqrt());
    }
    let w = 64usize;
    let mut prefix = vec![0.0f64; flux.len() + 1];
    for (i, v) in flux.iter().enumerate() {
        prefix[i + 1] = prefix[i] + *v as f64;
    }
    let nov: Vec<f32> = (0..flux.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(w / 2), (i + w / 2).min(flux.len()));
            (flux[i] as f64 - (prefix[b] - prefix[a]) / (b - a) as f64).max(0.0) as f32
        })
        .collect();
    (nov, level)
}

/// Where the take sits against the reference in the frames `a..b` of their novelty: the lag
/// (in frames, + is the take behind) within `reach` frames at which the two line up best,
/// and how well they do there (0 to 1).
pub fn lag(reference: &[f32], take: &[f32], a: usize, b: usize, reach: usize) -> Option<(f32, f32)> {
    let b = b.min(reference.len()).min(take.len());
    if b <= a + 8 {
        return None;
    }
    let r = &reference[a..b];
    let rn = r.iter().map(|x| x * x).sum::<f32>();
    let at = |d: i64| -> f32 {
        let (mut dot, mut tn) = (0.0f32, 0.0f32);
        for (k, x) in r.iter().enumerate() {
            let j = (a + k) as i64 + d;
            let y = if j >= 0 && (j as usize) < take.len() { take[j as usize] } else { 0.0 };
            dot += x * y;
            tn += y * y;
        }
        if rn > 0.0 && tn > 0.0 { dot / (rn * tn).sqrt() } else { 0.0 }
    };
    let reach = reach as i64;
    let c: Vec<f32> = (-reach..=reach).map(at).collect();
    let k = (0..c.len()).max_by(|x, y| c[*x].total_cmp(&c[*y]))?;
    if c[k] <= 0.0 {
        return None;
    }
    // A best fit at the edge of the reach is no fit: the true one is out of reach.
    if k == 0 || k == c.len() - 1 {
        return None;
    }
    let den = c[k - 1] - 2.0 * c[k] + c[k + 1];
    let d = if den.abs() > 1e-9 { (0.5 * (c[k - 1] - c[k + 1]) / den).clamp(-0.5, 0.5) } else { 0.0 };
    Some((k as f32 - reach as f32 + d, c[k]))
}

const PITCH_HOP_S: f64 = 0.02;

/// The note sung or played in each 20 ms of `mono`, Hz, or 0 where there is none (silence,
/// breath, a consonant, more than one note). YIN on the audio thinned to about 12 kHz, over
/// 65 to 1100 Hz.
pub fn pitch_track(mono: &[f32], sample_rate: u32) -> Vec<f32> {
    let thin = (sample_rate as usize / 12_000).max(1);
    let x: Vec<f32> = mono.chunks_exact(thin).map(|c| c.iter().sum::<f32>() / thin as f32).collect();
    let sr = sample_rate as f64 / thin as f64;
    let w = (0.04 * sr) as usize;
    let (tau_min, tau_max) = (((sr / 1100.0) as usize).max(2), (sr / 65.0) as usize);
    let hop = (PITCH_HOP_S * sr) as usize;
    if x.len() < w + tau_max + 1 || hop == 0 {
        return Vec::new();
    }
    let frames = (x.len() - w - tau_max) / hop + 1;
    let level: Vec<f32> = (0..frames).map(|f| (x[f * hop..f * hop + w].iter().map(|v| v * v).sum::<f32>() / w as f32).sqrt()).collect();
    let floor = (percentile(&level, 0.95) * 0.006).max(1e-5);
    let mut d = vec![0.0f32; tau_max + 1];
    let mut out = vec![0.0f32; frames];
    for f in 0..frames {
        if level[f] < floor {
            continue;
        }
        let s = &x[f * hop..f * hop + w + tau_max];
        let mut sum = 0.0f32;
        let mut found = None;
        d[0] = 1.0;
        for tau in 1..=tau_max {
            let mut acc = 0.0f32;
            for j in 0..w {
                let e = s[j] - s[j + tau];
                acc += e * e;
            }
            sum += acc;
            d[tau] = if sum > 0.0 { acc * tau as f32 / sum } else { 1.0 };
        }
        // The first dip under the threshold, followed down to its bottom.
        let mut tau = tau_min;
        while tau < tau_max {
            if d[tau] < 0.15 {
                while tau + 1 < tau_max && d[tau + 1] < d[tau] {
                    tau += 1;
                }
                found = Some(tau);
                break;
            }
            tau += 1;
        }
        if let Some(t) = found {
            let (a, b, c) = (d[t - 1], d[t], d[t + 1]);
            let den = a - 2.0 * b + c;
            let off = if den.abs() > 1e-9 { (0.5 * (a - c) / den).clamp(-0.5, 0.5) } else { 0.0 };
            out[f] = (sr / (t as f64 + off as f64)) as f32;
        }
    }
    // A single frame an octave out between two that agree is a slip of the detector.
    for f in 1..frames.saturating_sub(1) {
        let (a, b, c) = (out[f - 1], out[f], out[f + 1]);
        if a > 0.0 && b > 0.0 && c > 0.0 && (a / c).log2().abs() < 0.08 && (b / a).log2().abs() > 0.4 {
            out[f] = (a + c) / 2.0;
        }
    }
    out
}

const CHROMA_FRAME: usize = 8192;
const CHROMA_HOP: usize = 2048;

/// The pitch classes sounding in each beat: 12 numbers a beat (C first), from the spectrum
/// between 80 Hz and 2.5 kHz. Beat `b` runs from `first_beat_s + b·beat_s` in the audio.
fn beat_chroma(mono: &[f32], sample_rate: u32, first_beat_s: f64, beat_s: f64, beats: usize) -> Vec<[f32; 12]> {
    let mut out = vec![[0.0f32; 12]; beats];
    if mono.len() < CHROMA_FRAME || beats == 0 {
        return out;
    }
    let sr = sample_rate as f64;
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(CHROMA_FRAME);
    let window = hann(CHROMA_FRAME);
    let class: Vec<Option<usize>> = (0..CHROMA_FRAME / 2)
        .map(|b| {
            let hz = b as f64 * sr / CHROMA_FRAME as f64;
            (80.0..=2500.0).contains(&hz).then(|| (((12.0 * (hz / 440.0).log2()).round() as i64 + 9).rem_euclid(12)) as usize)
        })
        .collect();
    let mut buf = vec![Complex::new(0.0f32, 0.0); CHROMA_FRAME];
    for f in 0..(mono.len() - CHROMA_FRAME) / CHROMA_HOP + 1 {
        let off = f * CHROMA_HOP;
        let mid = (off + CHROMA_FRAME / 2) as f64 / sr;
        let beat = ((mid - first_beat_s) / beat_s).floor();
        if beat < 0.0 || beat as usize >= beats {
            continue;
        }
        for i in 0..CHROMA_FRAME {
            buf[i] = Complex::new(mono[off + i] * window[i], 0.0);
        }
        fft.process(&mut buf);
        let c = &mut out[beat as usize];
        for (b, k) in class.iter().enumerate() {
            if let Some(k) = k {
                c[*k] += buf[b].norm_sqr();
            }
        }
    }
    out
}

/// How alike two beats' notes are: −1 to 1 (the correlation of their pitch classes).
fn alike(a: &[f32; 12], b: &[f32; 12]) -> f32 {
    let root = |v: &[f32; 12]| -> [f32; 12] {
        let mut o = [0.0; 12];
        let mean = v.iter().map(|x| x.sqrt()).sum::<f32>() / 12.0;
        for i in 0..12 {
            o[i] = v[i].sqrt() - mean;
        }
        o
    };
    let (a, b) = (root(a), root(b));
    let dot: f32 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
    let n = (a.iter().map(|x| x * x).sum::<f32>() * b.iter().map(|x| x * x).sum::<f32>()).sqrt();
    if n > 0.0 { dot / n } else { 0.0 }
}

/// A bar's worth of something wrong, before neighbours are joined into one mark.
struct Flag {
    bar: i64,
    kind: MarkKind,
    weight: f32,
    /// The figure the text gives (ms or cents), averaged when bars join.
    amount: f32,
}

fn bars_text(a: i64, b: i64) -> String {
    if a == b { format!("Bar {a}") } else { format!("Bars {a}–{b}") }
}

fn flag_text(kind: MarkKind, a: i64, b: i64, amount: f32) -> String {
    let bars = bars_text(a, b);
    match kind {
        MarkKind::Early => format!("{bars}: ahead of the reference, about {amount:.0} ms early."),
        MarkKind::Late => format!("{bars}: behind the reference, about {amount:.0} ms late."),
        MarkKind::Loose => format!("{bars}: uneven, in and out of step with the reference by up to {amount:.0} ms."),
        MarkKind::Missed => format!("{bars}: the reference plays here and the take does not."),
        MarkKind::Extra => format!("{bars}: played where the reference is silent."),
        MarkKind::Notes => format!("{bars}: the notes differ from the reference's. A different part, or a wrong note: listen."),
        MarkKind::Sharp => format!("{bars}: sharp, about {amount:.0} cents."),
        MarkKind::Flat => format!("{bars}: flat, about {amount:.0} cents."),
        MarkKind::Wavering => format!("{bars}: the pitch wanders, about {amount:.0} cents either side of the note."),
    }
}

/// Joins flags of one kind on neighbouring bars into marks, and keeps the heaviest.
fn marks_of(mut flags: Vec<Flag>, i: &Input) -> Vec<Mark> {
    flags.sort_by_key(|f| (f.kind as u8, f.bar));
    let mut out: Vec<Mark> = Vec::new();
    let mut k = 0;
    while k < flags.len() {
        let mut e = k;
        while e + 1 < flags.len() && flags[e + 1].kind == flags[k].kind && flags[e + 1].bar == flags[e].bar + 1 {
            e += 1;
        }
        let run = &flags[k..=e];
        let n = run.len() as f32;
        let (a, b) = (run[0].bar, run[run.len() - 1].bar);
        let t = |bar: i64| i.bar1_s + (bar - 1) as f64 * i.bar_s;
        out.push(Mark {
            t_s: t(a).max(i.start_s),
            end_s: t(b + 1),
            kind: run[0].kind,
            weight: run.iter().map(|f| f.weight).fold(0.0, f32::max).clamp(0.0, 1.0),
            text: flag_text(run[0].kind, a, b, run.iter().map(|f| f.amount).sum::<f32>() / n),
            dismissed: None,
        });
        k = e + 1;
    }
    out.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    out.truncate(MAX_MARKS);
    out.sort_by(|a, b| a.t_s.total_cmp(&b.t_s));
    out
}

/// Grades `i.take` against `i.reference`. `take` and `reference` of the returned grade are
/// left 0 for the caller to fill in.
pub fn grade(i: &Input) -> Grade {
    let sr = i.sample_rate;
    let n = i.reference.len().min(i.take.len());
    let (reference, take) = (&i.reference[..n], &i.take[..n]);
    let bar_of = |t: f64| ((i.start_s + t - i.bar1_s) / i.bar_s).floor() as i64 + 1;
    let mut flags: Vec<Flag> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    // Whether a time in the audio is left out of the score for figures of kind `k`.
    let ignored = |t: f64, k: MarkKind| i.ignore.iter().any(|(a, b, of)| of.family() == k.family() && i.start_s + t >= *a && i.start_s + t < *b);

    // Timing: where the take sits against the reference in each half bar and each bar.
    let timed = i.clean.map(|c| &c[..n.min(c.len())]).unwrap_or(take);
    let ((rn, _), (tn, _)) = (novelty(reference), novelty(timed));
    let fps = sr as f64 / HOP as f64;
    let reach = ((if i.voice { 0.12 } else { 0.08 }) * fps) as usize;
    let frame_of = |song_s: f64| (((song_s - i.start_s) * sr as f64 - FRAME as f64 / 2.0) / HOP as f64).round().max(0.0) as usize;
    let frames = rn.len().min(tn.len());
    let (first_bar, last_bar) = (bar_of(0.0), bar_of(n as f64 / sr as f64 - 1e-6));
    let whole: Vec<i64> = (first_bar..=last_bar).collect();
    let bar_start = |bar: i64| i.bar1_s + (bar - 1) as f64 * i.bar_s;
    let fit = |a: usize, b: usize| lag(&rn, &tn, a, b.min(frames), reach);
    // How well a stretch lines up by chance: the take against the reference with its
    // moments (8 ms pieces) put in another order, which is as busy and means nothing.
    let chance = |a: usize, b: usize| -> f32 {
        let b = b.min(frames);
        let pieces: Vec<&[f32]> = rn[a..b].chunks(3).collect();
        let mut order: Vec<usize> = (0..pieces.len()).collect();
        let mut seed = 0x9E37_79B9u32 ^ a as u32;
        for k in (1..order.len()).rev() {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            order.swap(k, (seed >> 8) as usize % (k + 1));
        }
        let mut r = vec![0.0f32; a];
        r.extend(order.into_iter().flat_map(|k| pieces[k].iter().copied()));
        lag(&r, &tn, a, r.len(), reach).map(|x| x.1).unwrap_or(0.0)
    };
    let halves: Vec<(i64, usize, usize)> = whole.iter().flat_map(|b| [(*b, frame_of(bar_start(*b)), frame_of(bar_start(*b) + i.bar_s / 2.0)), (*b, frame_of(bar_start(*b) + i.bar_s / 2.0), frame_of(bar_start(*b + 1)))]).filter(|h| h.2 <= frames && h.2 > h.1 + 8).collect();
    let by_chance = percentile(&halves.iter().map(|h| chance(h.1, h.2)).collect::<Vec<_>>(), 0.9).max(0.2);
    // (bar, ms the take is behind, whether a dismissed critique leaves it out of the score)
    let all: Vec<(i64, f32, bool)> = halves
        .iter()
        .filter_map(|&(bar, a, b)| {
            let (l, fits) = fit(a, b)?;
            (fits > by_chance).then(|| (bar, (l as f64 / fps * 1000.0) as f32, ignored((a + b) as f64 / 2.0 / fps, MarkKind::Loose)))
        })
        .collect();
    let offs: Vec<(i64, f32)> = all.iter().filter(|o| !o.2).map(|o| (o.0, o.1)).collect();
    let offset_ms = median(&mut offs.iter().map(|o| o.1).collect::<Vec<_>>());
    let spread_ms = median(&mut offs.iter().map(|o| (o.1 - offset_ms).abs()).collect::<Vec<_>>());
    let tight_pct = if offs.is_empty() { 0.0 } else { 100.0 * offs.iter().filter(|o| o.1.abs() <= 25.0).count() as f32 / offs.len() as f32 };
    // A voice gets more room: a sung note has no pick attack to time.
    let (free, zero) = if i.voice { (15.0, 100.0) } else { (10.0, 60.0) };
    let mut t_score = if offs.is_empty() { 0.0 } else { 100.0 * offs.iter().map(|o| (1.0 - (o.1.abs() - free) / (zero - free)).clamp(0.0, 1.0)).sum::<f32>() / offs.len() as f32 };
    if i.voice && !halves.is_empty() {
        t_score *= 0.75 + 0.25 * all.len() as f32 / halves.len() as f32;
    }
    let timing = Timing { score: t_score.round() as u8, offset_ms, spread_ms, tight_pct, measured: all.len() as u32, apart: (halves.len() - all.len()) as u32 };
    for bar in &whole {
        let (a, b) = (frame_of(bar_start(*bar)), frame_of(bar_start(*bar + 1)));
        if b > frames || b <= a + 8 {
            continue;
        }
        let Some((l, fits)) = fit(a, b) else { continue };
        let ms = (l as f64 / fps * 1000.0) as f32;
        let v: Vec<f32> = all.iter().filter(|o| o.0 == *bar).map(|o| o.1).collect();
        if fits > by_chance && ms.abs() >= 30.0 && v.iter().all(|x| x.signum() == ms.signum()) {
            flags.push(Flag { bar: *bar, kind: if ms > 0.0 { MarkKind::Late } else { MarkKind::Early }, weight: ms.abs() / 70.0, amount: ms.abs() });
        } else if v.len() == 2 && (v[0] - v[1]).abs() >= 50.0 {
            flags.push(Flag { bar: *bar, kind: MarkKind::Loose, weight: (v[0] - v[1]).abs() / 120.0, amount: v[0].abs().max(v[1].abs()) });
        }
    }
    // Too few to go by: a different part altogether, or the wrong reference.
    let unsure = offs.len() < 8 || offs.len() * 7 < halves.len();
    if unsure {
        notes.push("Too little of this is in step with the reference to judge its timing: a different part, or the wrong reference. The timing score means little.".into());
    } else {
        let side = if offset_ms.abs() < 5.0 { "sits on the reference".to_string() } else { format!("is {:.0} ms {} on the whole", offset_ms.abs(), if offset_ms > 0.0 { "behind the reference" } else { "ahead of the reference" }) };
        notes.push(format!("Timing {side}; it moves ±{spread_ms:.0} ms around that, and {tight_pct:.0}% of half bars are within 25 ms."));
    }

    // Bars the reference plays through and the take leaves empty.
    let level = |x: &[f32], bar: i64| -> f32 {
        let at = |b: i64| (((i.bar1_s + (b - 1) as f64 * i.bar_s - i.start_s) * sr as f64).max(0.0) as usize).min(x.len());
        let s = &x[at(bar)..at(bar + 1)];
        // The middle of its eight parts: a chord ringing over the bar line is not playing.
        let mut parts: Vec<f32> = s.chunks((s.len() / 8).max(1)).take(8).map(|c| (c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32).sqrt()).collect();
        median(&mut parts)
    };
    let (rl, tl): (Vec<f32>, Vec<f32>) = (whole.iter().map(|b| level(reference, *b)).collect(), whole.iter().map(|b| level(take, *b)).collect());
    let (r_loud, t_loud) = (percentile(&rl, 0.9), percentile(&tl, 0.9));
    let playing = |k: usize| (rl[k] > r_loud * 0.1, tl[k] > t_loud * 0.03);
    for (k, bar) in whole.iter().enumerate() {
        if playing(k) == (true, false) && t_loud > 0.0 {
            flags.push(Flag { bar: *bar, kind: MarkKind::Missed, weight: if i.voice { 0.6 } else { 0.3 }, amount: 0.0 });
        }
    }

    let mut pitch = None;
    let mut notes_alike = None;
    if i.voice {
        let (rp, tp) = (pitch_track(reference, sr), pitch_track(take, sr));
        let m = rp.len().min(tp.len());
        // Each sung frame of the take against the reference's nearest in pitch within 60 ms:
        // a note sung a little early or late is not a wrong note.
        let mut cents: Vec<(i64, f32, bool)> = Vec::new();
        let mut octs: Vec<f32> = Vec::new();
        let (mut ref_sung, mut both) = (0usize, 0usize);
        for f in 0..m {
            let near = |p: &[f32]| (f.saturating_sub(3)..(f + 4).min(m)).filter(|g| p[*g] > 0.0).map(|g| p[g]).collect::<Vec<f32>>();
            if rp[f] > 0.0 {
                ref_sung += 1;
                if !near(&tp).is_empty() {
                    both += 1;
                }
            }
            if tp[f] <= 0.0 {
                continue;
            }
            let c = near(&rp)
                .into_iter()
                .map(|r| {
                    let c = 1200.0 * (tp[f] / r).log2();
                    (c - 1200.0 * (c / 1200.0).round(), (c / 1200.0).round())
                })
                .min_by(|a, b| a.0.abs().total_cmp(&b.0.abs()));
            if let Some((c, o)) = c {
                let t = (f as f64 + 1.0) * PITCH_HOP_S;
                cents.push((bar_of(t), c, ignored(t, MarkKind::Flat)));
                octs.push(o);
            }
        }
        let every = cents;
        let cents: Vec<(i64, f32)> = every.iter().filter(|c| !c.2).map(|c| (c.0, c.1)).collect();
        let offset_cents = median(&mut cents.iter().map(|c| c.1).collect::<Vec<_>>());
        let in_tune_pct = if cents.is_empty() { 0.0 } else { 100.0 * cents.iter().filter(|c| c.1.abs() <= 35.0).count() as f32 / cents.len() as f32 };
        let sung = if ref_sung == 0 { 0.0 } else { both as f32 / ref_sung as f32 };
        let p_score = if cents.is_empty() { 0.0 } else { 100.0 * cents.iter().map(|c| (1.0 - (c.1.abs() - 15.0) / 85.0).clamp(0.0, 1.0)).sum::<f32>() / cents.len() as f32 * (0.7 + 0.3 * sung) };
        let octave = median(&mut octs) as i8;
        let mut bars: Vec<i64> = every.iter().map(|c| c.0).collect();
        bars.dedup();
        for bar in bars {
            let mut v: Vec<f32> = every.iter().filter(|c| c.0 == bar).map(|c| c.1).collect();
            if v.len() < 6 {
                continue;
            }
            let med = median(&mut v);
            let dev = v.iter().map(|x| (x - med).abs()).sum::<f32>() / v.len() as f32;
            if med.abs() >= 30.0 {
                flags.push(Flag { bar, kind: if med > 0.0 { MarkKind::Sharp } else { MarkKind::Flat }, weight: med.abs() / 100.0, amount: med.abs() });
            } else if dev >= 45.0 {
                flags.push(Flag { bar, kind: MarkKind::Wavering, weight: dev / 120.0, amount: dev });
            }
        }
        if cents.len() < 10 {
            notes.push("Too little singing in common with the reference to judge the pitch.".into());
        } else {
            let side = if offset_cents.abs() < 8.0 { "is centred on the reference".to_string() } else { format!("is {:.0} cents {} on the whole", offset_cents.abs(), if offset_cents > 0.0 { "sharp" } else { "flat" }) };
            notes.push(format!("Pitch {side}; {in_tune_pct:.0}% of the singing is within 35 cents."));
            if octave != 0 {
                notes.push(format!("Sung {} octave{} {} the reference (not counted against it).", octave.abs(), if octave.abs() == 1 { "" } else { "s" }, if octave > 0 { "above" } else { "below" }));
            }
            if sung < 0.8 {
                notes.push(format!("{:.0}% of what the reference sings is sung.", sung * 100.0));
            }
        }
        pitch = Some(Pitch { score: p_score.round() as u8, offset_cents, in_tune_pct, sung_pct: sung * 100.0, octave });
    } else {
        // The notes of each beat, where both play.
        let beat_s = i.bar_s / i.beats_per_bar.max(1) as f64;
        let beats = (last_bar - first_bar + 1).max(0) as usize * i.beats_per_bar.max(1) as usize;
        let first_beat = i.bar1_s + (first_bar - 1) as f64 * i.bar_s - i.start_s;
        let (rc, tc) = (beat_chroma(reference, sr, first_beat, beat_s, beats), beat_chroma(take, sr, first_beat, beat_s, beats));
        let energy = |c: &[f32; 12]| c.iter().sum::<f32>();
        let (r_floor, t_floor) = (percentile(&rc.iter().map(energy).collect::<Vec<_>>(), 0.9) * 0.01, percentile(&tc.iter().map(energy).collect::<Vec<_>>(), 0.9) * 0.01);
        let (mut same, mut compared) = (0usize, 0usize);
        for (k, bar) in whole.iter().enumerate() {
            let per = i.beats_per_bar.max(1) as usize;
            let v: Vec<f32> = (k * per..(k + 1) * per).filter(|b| energy(&rc[*b]) > r_floor && energy(&tc[*b]) > t_floor && r_floor > 0.0 && t_floor > 0.0).map(|b| alike(&rc[b], &tc[b])).collect();
            compared += v.len();
            same += v.iter().filter(|x| **x >= 0.5).count();
            if v.len() * 2 >= per && !v.is_empty() {
                let mean = v.iter().sum::<f32>() / v.len() as f32;
                if mean < 0.25 {
                    flags.push(Flag { bar: *bar, kind: MarkKind::Notes, weight: (0.5 - mean).clamp(0.2, 0.8), amount: 0.0 });
                }
            }
        }
        if compared >= 8 {
            let pct = (100.0 * same as f32 / compared as f32).round() as u8;
            notes_alike = Some(pct);
            notes.push(format!("The notes match the reference's on {pct}% of beats; the rest may be your own part or a slip (marked, not scored)."));
        }
    }

    let marks = marks_of(flags, i);
    // The worst place of each sort, in words.
    let mut worst: Vec<&Mark> = marks.iter().filter(|m| m.kind != MarkKind::Notes && m.kind != MarkKind::Missed).collect();
    worst.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    for m in worst.iter().take(3) {
        notes.push(format!("Work on {}{}", m.text[..1].to_lowercase(), &m.text[1..]));
    }
    let empty = marks.iter().filter(|m| m.kind == MarkKind::Missed).count();
    if empty > 0 {
        notes.push(format!("{empty} stretch{} where the reference plays and the take is silent.", if empty == 1 { "" } else { "es" }));
    }
    let score = match &pitch {
        Some(p) => ((timing.score as f32 + p.score as f32) / 2.0).round() as u8,
        None => timing.score,
    };
    Grade { take: 0, reference: 0, score, timing, pitch, notes_alike, notes, marks }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    /// Plucked notes: each a decaying tone with a few harmonics, at (seconds, Hz).
    fn plucks(notes: &[(f64, f32)], len_s: f64) -> Vec<f32> {
        let mut out = vec![0.0f32; (len_s * SR as f64) as usize];
        for &(t, hz) in notes {
            let a = (t * SR as f64) as usize;
            for k in 0..(0.22 * SR as f64) as usize {
                let Some(o) = out.get_mut(a + k) else { break };
                let x = k as f32 / SR as f32;
                let env = (x * 400.0).min(1.0) * (-x * 9.0).exp();
                *o += 0.4 * env * (1..=4).map(|h| (2.0 * std::f32::consts::PI * hz * h as f32 * x).sin() / h as f32).sum::<f32>();
            }
        }
        out
    }

    /// A sung line: steady notes joined end to end, at (seconds, length, Hz).
    fn sung(notes: &[(f64, f64, f32)], len_s: f64) -> Vec<f32> {
        let mut out = vec![0.0f32; (len_s * SR as f64) as usize];
        for &(t, len, hz) in notes {
            let a = (t * SR as f64) as usize;
            let n = (len * SR as f64) as usize;
            for k in 0..n {
                let Some(o) = out.get_mut(a + k) else { break };
                let x = k as f32 / SR as f32;
                let env = (x * 60.0).min(1.0) * ((n - k) as f32 / SR as f32 * 60.0).min(1.0);
                *o += 0.3 * env * (1..=5).map(|h| (2.0 * std::f32::consts::PI * hz * h as f32 * x).sin() / (h * h) as f32).sum::<f32>();
            }
        }
        out
    }

    fn input<'a>(reference: &'a [f32], take: &'a [f32], voice: bool) -> Input<'a> {
        Input { reference, take, sample_rate: SR, start_s: 0.0, bar1_s: 0.0, bar_s: 2.0, beats_per_bar: 4, voice, clean: None, ignore: &[] }
    }

    /// Eighth notes at 120 for `bars` bars, each bar on its own chord root.
    fn riff(bars: usize, shift: impl Fn(usize, usize) -> f64) -> Vec<(f64, f32)> {
        let roots = [110.0, 146.83, 164.81, 130.81];
        (0..bars).flat_map(|b| (0..8).map(move |k| (b, k))).map(|(b, k)| (0.1 + b as f64 * 2.0 + k as f64 * 0.25 + shift(b, k), roots[b % 4])).collect()
    }

    #[test]
    fn a_take_played_with_the_reference_scores_high_and_has_no_marks() {
        let r = plucks(&riff(8, |_, _| 0.0), 16.5);
        let g = grade(&input(&r, &r, false));
        assert!(g.timing.measured >= 14, "{:?}", g.timing);
        assert!(g.score >= 98 && g.timing.offset_ms.abs() < 1.0 && g.timing.tight_pct > 99.0, "{:?}", g.timing);
        assert!(g.marks.is_empty(), "{:?}", g.marks);
        assert_eq!(g.notes_alike, Some(100));
    }

    #[test]
    fn a_late_take_is_measured_late_and_a_dragged_bar_is_marked() {
        let r = plucks(&riff(8, |_, _| 0.0), 16.5);
        // 12 ms behind throughout; bar 6 drags 40 ms.
        let t = plucks(&riff(8, |b, _| if b == 5 { 0.040 } else { 0.012 }), 16.5);
        let g = grade(&input(&r, &t, false));
        assert!((g.timing.offset_ms - 12.0).abs() < 3.0, "{:?}", g.timing);
        assert!(g.score < 95 && g.score > 60, "{}", g.score);
        let late: Vec<&Mark> = g.marks.iter().filter(|m| m.kind == MarkKind::Late).collect();
        assert_eq!(late.len(), 1, "{:?}", g.marks);
        assert!((late[0].t_s - 10.0).abs() < 1e-6 && (late[0].end_s - 12.0).abs() < 1e-6 && late[0].text.starts_with("Bar 6:"), "{:?}", late[0]);
        assert!(g.notes.iter().any(|n| n.contains("behind the reference")), "{:?}", g.notes);
    }

    #[test]
    fn a_tighter_take_scores_higher_than_a_looser_one() {
        let r = plucks(&riff(8, |_, _| 0.0), 16.5);
        // Each half bar sits somewhere else: timing is read half bar by half bar.
        let wobble = |ms: f64| move |b: usize, k: usize| ms / 1000.0 * (((b * 2 + k / 4) * 7 % 5) as f64 - 2.0) / 2.0;
        let tight = grade(&input(&r, &plucks(&riff(8, wobble(8.0)), 16.5), false));
        let loose = grade(&input(&r, &plucks(&riff(8, wobble(45.0)), 16.5), false));
        assert!(tight.score > loose.score + 15, "{} {}", tight.score, loose.score);
        assert!(loose.timing.spread_ms > tight.timing.spread_ms);
    }

    #[test]
    fn notes_the_reference_lacks_are_not_held_against_a_take() {
        let r = plucks(&riff(8, |_, _| 0.0), 16.5);
        // The same riff with a sixteenth added after every other note: an own reading of it.
        let mut own = riff(8, |_, _| 0.0);
        own.extend(riff(8, |_, _| 0.125).into_iter().step_by(2));
        let g = grade(&input(&r, &plucks(&own, 16.5), false));
        assert!(g.score >= 95, "{:?}", g.timing);
        assert!(!g.marks.iter().any(|m| m.kind.is_timing()), "{:?}", g.marks);
    }

    #[test]
    fn a_bar_on_the_wrong_chord_and_a_bar_left_out_are_marked_but_not_scored() {
        let r = plucks(&riff(8, |_, _| 0.0), 16.5);
        // Bar 3 a tritone away from the reference's E; bar 7 not played.
        let t: Vec<(f64, f32)> = riff(8, |_, _| 0.0).into_iter().filter(|n| !(12.0..14.0).contains(&n.0)).map(|(t, hz)| if (4.0..6.0).contains(&t) { (t, 116.54) } else { (t, hz) }).collect();
        let g = grade(&input(&r, &plucks(&t, 16.5), false));
        let of = |k: MarkKind| g.marks.iter().filter(|m| m.kind == k).map(|m| m.text.clone()).collect::<Vec<_>>();
        assert_eq!(of(MarkKind::Notes).len(), 1, "{:?}", g.marks);
        assert!(of(MarkKind::Notes)[0].starts_with("Bar 3:"), "{:?}", g.marks);
        assert!(of(MarkKind::Missed).iter().any(|t| t.starts_with("Bar 7:")), "{:?}", g.marks);
        assert!(g.score >= 95, "{}", g.score);
        assert!(g.notes_alike.is_some_and(|n| n < 95));
    }

    #[test]
    fn a_pitch_is_tracked_to_within_a_few_cents() {
        let x = sung(&[(0.2, 1.0, 220.0), (1.4, 1.0, 329.63)], 2.6);
        let p = pitch_track(&x, SR);
        let at = |t: f64| p[(t / PITCH_HOP_S) as usize];
        assert!((1200.0 * (at(0.7) / 220.0).log2()).abs() < 5.0, "{}", at(0.7));
        assert!((1200.0 * (at(1.9) / 329.63).log2()).abs() < 5.0, "{}", at(1.9));
        assert_eq!(at(0.05), 0.0);
    }

    fn melody(cents: impl Fn(usize) -> f32, octave: f32) -> Vec<(f64, f64, f32)> {
        let hz = [220.0, 246.94, 261.63, 293.66, 329.63, 293.66, 261.63, 246.94];
        (0..16).map(|k| (0.2 + k as f64 * 0.5, 0.42, hz[k % 8] * octave * 2f32.powf(cents(k) / 1200.0))).collect()
    }

    #[test]
    fn a_voice_in_tune_scores_high_an_octave_down_too() {
        let r = sung(&melody(|_| 0.0, 1.0), 8.6);
        let g = grade(&input(&r, &sung(&melody(|_| 0.0, 0.5), 8.6), true));
        let p = g.pitch.unwrap();
        assert!(p.score >= 95 && p.offset_cents.abs() < 6.0 && p.in_tune_pct > 95.0, "{p:?}");
        assert_eq!(p.octave, -1);
        assert!(g.notes_alike.is_none());
        assert!(!g.marks.iter().any(|m| matches!(m.kind, MarkKind::Sharp | MarkKind::Flat | MarkKind::Wavering)), "{:?}", g.marks);
    }

    #[test]
    fn a_flat_voice_is_measured_flat_and_its_worst_bar_is_marked() {
        let r = sung(&melody(|_| 0.0, 1.0), 8.6);
        // 20 cents flat throughout; the notes of bar 3 (4 to 6 s) 60 cents flat.
        let t = sung(&melody(|k| if (8..12).contains(&k) { -60.0 } else { -20.0 }, 1.0), 8.6);
        let g = grade(&input(&r, &t, true));
        let p = g.pitch.unwrap();
        assert!((p.offset_cents + 20.0).abs() < 8.0, "{p:?}");
        assert!(p.score < 90, "{p:?}");
        let flat: Vec<&Mark> = g.marks.iter().filter(|m| m.kind == MarkKind::Flat).collect();
        assert_eq!(flat.len(), 1, "{:?}", g.marks);
        assert!(flat[0].text.starts_with("Bar 3: flat"), "{:?}", flat[0]);
        let in_tune = grade(&input(&r, &r, true));
        assert!(in_tune.score > g.score + 5 && in_tune.pitch.unwrap().score > p.score + 10, "{} {}", in_tune.score, g.score);
    }

    #[test]
    fn a_dismissed_stretch_is_left_out_of_the_score_and_still_marked() {
        let r = plucks(&riff(8, |_, _| 0.0), 16.5);
        let t = plucks(&riff(8, |b, _| if b == 5 { 0.045 } else { 0.0 }), 16.5);
        let before = grade(&input(&r, &t, false));
        let after = grade(&Input { ignore: &[(10.0, 12.0, MarkKind::Late)], ..input(&r, &t, false) });
        assert!(before.score < 95 && after.score >= 98, "{} {}", before.score, after.score);
        assert_eq!(after.marks.iter().filter(|m| m.kind == MarkKind::Late).count(), 1);
    }
}

//! Measures a rendered drum kit against a drum recording of the same part, so the kit's mix can
//! be brought to the recording's sound by numbers instead of by description: the level of each
//! drum on its hits, how the hit is shaped and decays, its spectrum on the hit and in the tail,
//! where it sits left to right, and for the whole kit the loudness, peaks, density, spectrum
//! and width. Every figure is the kit against the recording.

use rustfft::{FftPlanner, num_complex::Complex};

/// Band centres in Hz (two thirds of an octave apart).
pub const BANDS: [f32; 14] = [40.0, 63.0, 100.0, 160.0, 250.0, 400.0, 630.0, 1000.0, 1600.0, 2500.0, 4000.0, 6300.0, 10000.0, 16000.0];

/// The time slices of a hit, in ms from its start.
pub const SLICES: [(f32, f32); 5] = [(0.0, 3.0), (3.0, 20.0), (20.0, 60.0), (60.0, 120.0), (120.0, 230.0)];

/// The kinds of drum that are measured, with their notes.
pub const DRUMS: [(&str, &[u8]); 8] = [
    ("kick", &[24, 25, 26, 35, 36]),
    ("snare", &[37, 38, 40]),
    ("rack toms", &[45, 47, 48, 50]),
    ("floor tom", &[41, 43]),
    ("closed hat", &[42, 44]),
    ("open hat", &[46]),
    ("ride", &[51, 53, 59]),
    ("crash", &[49, 52, 55, 57]),
];

fn drum_of(key: u8) -> Option<usize> {
    DRUMS.iter().position(|(_, keys)| keys.contains(&key))
}

fn is_cymbal(d: usize) -> bool {
    d >= 4
}

fn db(power: f64) -> f32 {
    (10.0 * (power + 1e-14).log10()) as f32
}

/// A stereo signal.
#[derive(Clone, Copy)]
pub struct Stereo<'a> {
    pub l: &'a [f32],
    pub r: &'a [f32],
}

impl Stereo<'_> {
    fn len(&self) -> usize {
        self.l.len().min(self.r.len())
    }
    fn mono(&self, a: usize, b: usize) -> Vec<f32> {
        let b = b.min(self.len());
        (a.min(b)..b).map(|i| 0.5 * (self.l[i] + self.r[i])).collect()
    }
}

fn power(x: &[f32]) -> f64 {
    if x.is_empty() {
        return 0.0;
    }
    x.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>() / x.len() as f64
}

/// Power per band of `x` (Hann window, zero-padded), as a mean over the window.
fn bands(x: &[f32], sr: f32, planner: &mut FftPlanner<f32>) -> [f64; BANDS.len()] {
    let mut out = [0.0; BANDS.len()];
    if x.len() < 16 {
        return out;
    }
    let n = x.len().next_power_of_two().max(4096);
    let mut buf: Vec<Complex<f32>> = (0..n)
        .map(|i| {
            if i < x.len() {
                let w = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / x.len() as f32).cos();
                Complex::new(x[i] * w, 0.0)
            } else {
                Complex::new(0.0, 0.0)
            }
        })
        .collect();
    planner.plan_fft_forward(n).process(&mut buf);
    let step = (BANDS[1] / BANDS[0]).sqrt();
    // Hann's power loss, and the two halves of the spectrum.
    let scale = 2.0 / (0.375 * x.len() as f64 * x.len() as f64);
    for (k, c) in buf.iter().enumerate().take(n / 2).skip(1) {
        let f = k as f32 * sr / n as f32;
        if let Some(b) = BANDS.iter().position(|c| f >= c / step && f < c * step) {
            out[b] += c.norm_sqr() as f64 * scale * (x.len() as f64 / n as f64);
        }
    }
    out
}

fn median(v: &mut [f32]) -> Option<f32> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    Some(v[v.len() / 2])
}

/// Where the hit near `at` starts in `x`: the first sample within 25 ms either side that
/// reaches 30% of the loudest one there.
fn onset(sig: &Stereo, at: usize, sr: f32) -> usize {
    let w = (0.025 * sr) as usize;
    let (a, b) = (at.saturating_sub(w), (at + w).min(sig.len()));
    let m = sig.mono(a, b);
    let peak = m.iter().fold(0.0f32, |p, v| p.max(v.abs()));
    a + m.iter().position(|v| v.abs() >= 0.3 * peak).unwrap_or(w.min(m.len()))
}

/// What one hit measures.
struct Hit {
    level: f32,
    peak: f32,
    slices: [f32; SLICES.len()],
    hit: [f64; BANDS.len()],
    tail: [f64; BANDS.len()],
    balance: f32,
    before: f32,
    onset: usize,
}

fn measure(sig: &Stereo, at: usize, sr: f32, window_s: f32, planner: &mut FftPlanner<f32>) -> Hit {
    let o = onset(sig, at, sr);
    let ms = |x: f32| o + (x * 0.001 * sr) as usize;
    let end = o + (window_s * sr) as usize;
    let mut slices = [f32::NAN; SLICES.len()];
    for (i, (a, b)) in SLICES.iter().enumerate() {
        if ms(*b) <= end + 8 {
            slices[i] = db(power(&sig.mono(ms(*a), ms(*b))));
        }
    }
    let first = sig.mono(o, ms(50.0).min(end));
    let pre = (0.002 * sr) as usize;
    let b = ms(80.0).min(end).min(sig.len());
    let a = o.min(b);
    Hit {
        level: db(power(&first)),
        peak: db(first.iter().fold(0.0f32, |p, v| p.max(v.abs())).powi(2) as f64),
        slices,
        hit: bands(&sig.mono(o.saturating_sub(pre), ms(50.0).min(end)), sr, planner),
        tail: bands(&sig.mono(ms(50.0), end), sr, planner),
        balance: db(power(&sig.r[a..b])) - db(power(&sig.l[a..b])),
        before: db(power(&sig.mono(o.saturating_sub((0.03 * sr) as usize), o.saturating_sub((0.005 * sr) as usize)))),
        onset: o,
    }
}

/// One drum, the kit against the recording (dB, kit minus recording, unless said).
#[derive(Debug, Clone, Default)]
pub struct Drum {
    pub name: &'static str,
    /// Hits of this drum in the part, and how many were clean enough to measure.
    pub hits: usize,
    pub clean: usize,
    /// How long after a clean hit nothing else plays, in ms.
    pub window_ms: f32,
    /// Cymbals play over the measured hits: trust only the lows and mids.
    pub under_cymbals: bool,
    /// Level over the hit's first 50 ms, and its peak.
    pub level: f32,
    pub peak: f32,
    /// The recording's own level on the hit (dBFS), to see what is loud and what is quiet.
    pub rec_level: f32,
    /// Level in each time slice ([`SLICES`]); NaN where the window is too short.
    pub slices: [f32; SLICES.len()],
    /// What is left ringing just before the hit (30 to 5 ms before it), against the hit's own
    /// level: recording, kit. Lower is drier and punchier.
    pub rec_before: f32,
    pub kit_before: f32,
    /// The recording's own shape: each slice against its first 3 ms.
    pub rec_shape: [f32; SLICES.len()],
    pub kit_shape: [f32; SLICES.len()],
    /// Spectrum on the hit and in the tail, per band.
    pub hit: [f32; BANDS.len()],
    pub tail: [f32; BANDS.len()],
    /// Right against left, each (dB; + is to the right).
    pub rec_balance: f32,
    pub kit_balance: f32,
    /// The kit's hit against the recording's, ms (+ is late).
    pub late_ms: f32,
    /// How much the level of this drum's hits varies (standard deviation over every hit, dB).
    pub rec_spread: f32,
    pub kit_spread: f32,
}

/// The whole kit against the recording.
#[derive(Debug, Clone, Default)]
pub struct Whole {
    /// Average loudness and highest peak (dBFS), recording then kit.
    pub rms: [f32; 2],
    pub peak: [f32; 2],
    /// Levels of 50 ms pieces: the quiet tenth, the middle, the loud tenth (dBFS).
    pub pieces: [[f32; 3]; 2],
    /// Sides against middle (dB): the whole band, and under 250 Hz.
    pub width: [f32; 2],
    pub width_low: [f32; 2],
    /// Long-term spectrum, kit minus recording, per band.
    pub spectrum: [f32; BANDS.len()],
    /// Loudness of each section, kit minus recording.
    pub sections: Vec<(String, f32, f32)>,
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    pub whole: Whole,
    pub drums: Vec<Drum>,
}

/// Measures `kit` against `rec` (both at `sample_rate`, the same song time at the same sample).
/// `notes` are the kit's notes as played (seconds, key); `sections` are (name, from, to) in
/// seconds; `span` limits the whole-kit figures and the hits used (seconds).
pub fn compare(rec: Stereo, kit: Stereo, sample_rate: u32, notes: &[(f64, u8)], sections: &[(String, f64, f64)], span: (f64, f64)) -> Report {
    let sr = sample_rate as f32;
    let n = rec.len().min(kit.len());
    let fr = |t: f64| ((t.max(0.0) * sample_rate as f64) as usize).min(n);
    let (a, b) = (fr(span.0), fr(span.1));
    let mut planner = FftPlanner::new();
    let mut whole = Whole::default();
    for (i, s) in [rec, kit].iter().enumerate() {
        let m = s.mono(a, b);
        whole.rms[i] = db(power(&m));
        whole.peak[i] = db((a..b).fold(0.0f32, |p, k| p.max(s.l[k].abs()).max(s.r[k].abs())).powi(2) as f64);
        let piece = (0.05 * sr) as usize;
        let mut lv: Vec<f32> = m.chunks(piece.max(1)).map(|c| db(power(c))).collect();
        lv.sort_by(|x, y| x.total_cmp(y));
        if !lv.is_empty() {
            let at = |q: f32| lv[((lv.len() - 1) as f32 * q) as usize];
            whole.pieces[i] = [at(0.1), at(0.5), at(0.9)];
        }
        let side: Vec<f32> = (a..b).map(|k| 0.5 * (s.l[k] - s.r[k])).collect();
        whole.width[i] = db(power(&side)) - db(power(&m));
        // Under 250 Hz: a one-pole low-pass, twice.
        let low = |x: &[f32]| {
            let k = 1.0 - (-2.0 * std::f32::consts::PI * 250.0 / sr).exp();
            let (mut y1, mut y2) = (0.0f32, 0.0f32);
            x.iter()
                .map(|v| {
                    y1 += k * (v - y1);
                    y2 += k * (y1 - y2);
                    y2
                })
                .collect::<Vec<f32>>()
        };
        whole.width_low[i] = db(power(&low(&side))) - db(power(&low(&m)));
    }
    // Long-term spectrum: the mean of one-second windows.
    let mut spec = [[0.0f64; BANDS.len()]; 2];
    let hop = sample_rate as usize;
    let mut k = a;
    while k + hop <= b {
        for (i, s) in [rec, kit].iter().enumerate() {
            let x = bands(&s.mono(k, k + hop), sr, &mut planner);
            for j in 0..BANDS.len() {
                spec[i][j] += x[j];
            }
        }
        k += hop;
    }
    for j in 0..BANDS.len() {
        whole.spectrum[j] = db(spec[1][j]) - db(spec[0][j]);
    }
    for (name, from, to) in sections {
        let (x, y) = (fr(from.max(span.0)), fr(to.min(span.1)));
        if y > x + hop {
            let r = db(power(&rec.mono(x, y)));
            whole.sections.push((name.clone(), r, db(power(&kit.mono(x, y))) - r));
        }
    }

    let mut drums = Vec::new();
    for (d, (name, _)) in DRUMS.iter().enumerate() {
        let mine: Vec<f64> = notes.iter().filter(|(t, k)| drum_of(*k) == Some(d) && *t >= span.0 && *t < span.1).map(|(t, _)| *t).collect();
        if mine.is_empty() {
            continue;
        }
        // Clean hits: nothing else from 60 ms before to the window's end. The longest window
        // that still leaves six hits; failing that, hits with only cymbals over them.
        let clean = |w: f64, cymbals_ok: bool| -> Vec<f64> {
            mine.iter()
                .copied()
                .filter(|t| {
                    !notes.iter().any(|(u, k)| {
                        let other = drum_of(*k);
                        let near = *u > t - 0.06 && *u < t + w;
                        let same = other == Some(d) && (*u - t).abs() < 1e-4;
                        // Another hit of the same drum inside the window spoils it too.
                        near && !same && !(cymbals_ok && other.is_some_and(is_cymbal) && !is_cymbal(d))
                    })
                })
                .collect()
        };
        // Enough hits to trust first (twenty), then the longest window, then no cymbals over.
        let mut pick: Option<(Vec<f64>, f64, bool)> = None;
        'find: for need in [20, 6] {
            for w in [0.23, 0.15, 0.1, 0.06] {
                for cym in [false, true] {
                    let c = clean(w, cym);
                    if c.len() >= need {
                        pick = Some((c, w, cym));
                        break 'find;
                    }
                }
            }
        }
        let (times, w, cym) = pick.unwrap_or_else(|| {
            let c = clean(0.06, true);
            if c.len() >= 2 { (c, 0.06, true) } else { (Vec::new(), 0.06, true) }
        });
        let mut out = Drum { name, hits: mine.len(), clean: times.len(), window_ms: (w * 1000.0) as f32, under_cymbals: cym && !is_cymbal(d), ..Default::default() };
        // Spread over every hit of the drum.
        let mut every = [Vec::new(), Vec::new()];
        for t in &mine {
            for (i, s) in [rec, kit].iter().enumerate() {
                let o = onset(s, fr(*t), sr);
                every[i].push(db(power(&s.mono(o, o + (0.03 * sr) as usize))));
            }
        }
        let sd = |v: &[f32]| {
            let m = v.iter().sum::<f32>() / v.len().max(1) as f32;
            (v.iter().map(|x| (x - m) * (x - m)).sum::<f32>() / v.len().max(1) as f32).sqrt()
        };
        out.rec_spread = sd(&every[0]);
        out.kit_spread = sd(&every[1]);
        if !times.is_empty() {
            let take: Vec<f64> = times.iter().copied().take(60).collect();
            let hr: Vec<Hit> = take.iter().map(|t| measure(&rec, fr(*t), sr, w as f32, &mut planner)).collect();
            let hk: Vec<Hit> = take.iter().map(|t| measure(&kit, fr(*t), sr, w as f32, &mut planner)).collect();
            let med = |f: &dyn Fn(&Hit, &Hit) -> f32| median(&mut hr.iter().zip(&hk).map(|(r, k)| f(r, k)).filter(|x| x.is_finite()).collect::<Vec<f32>>()).unwrap_or(f32::NAN);
            out.level = med(&|r, k| k.level - r.level);
            out.peak = med(&|r, k| k.peak - r.peak);
            out.rec_level = med(&|r, _| r.level);
            for i in 0..SLICES.len() {
                out.slices[i] = med(&|r, k| k.slices[i] - r.slices[i]);
                out.rec_shape[i] = med(&|r, _| r.slices[i] - r.slices[0]);
                out.kit_shape[i] = med(&|_, k| k.slices[i] - k.slices[0]);
            }
            for j in 0..BANDS.len() {
                let sum = |h: &[Hit], tail: bool| h.iter().map(|x| if tail { x.tail[j] } else { x.hit[j] }).sum::<f64>();
                out.hit[j] = db(sum(&hk, false)) - db(sum(&hr, false));
                out.tail[j] = db(sum(&hk, true)) - db(sum(&hr, true));
            }
            out.rec_before = med(&|r, _| r.before - r.level);
            out.kit_before = med(&|_, k| k.before - k.level);
            out.rec_balance = med(&|r, _| r.balance);
            out.kit_balance = med(&|_, k| k.balance);
            out.late_ms = med(&|r, k| (k.onset as f32 - r.onset as f32) * 1000.0 / sr);
        }
        drums.push(out);
    }
    Report { whole, drums }
}

fn hz(f: f32) -> String {
    if f >= 1000.0 { format!("{}k", f / 1000.0) } else { format!("{f}") }
}

fn row(v: &[f32]) -> String {
    v.iter().map(|x| if x.is_finite() { format!("{x:+6.1}") } else { "     ·".into() }).collect::<Vec<_>>().join("")
}

impl Report {
    /// The report as text. Every dB figure is the kit minus the recording unless it says so:
    /// + means the kit has more.
    pub fn text(&self) -> String {
        let w = &self.whole;
        let mut o = String::new();
        o += "WHOLE KIT (recording, kit)\n";
        o += &format!("  loudness {:.1} / {:.1} dBFS (kit {:+.1})   peak {:.1} / {:.1}   peak over loudness {:.1} / {:.1} dB\n", w.rms[0], w.rms[1], w.rms[1] - w.rms[0], w.peak[0], w.peak[1], w.peak[0] - w.rms[0], w.peak[1] - w.rms[1]);
        o += &format!(
            "  50 ms pieces, quiet tenth / middle / loud tenth: {:.1} {:.1} {:.1}  /  {:.1} {:.1} {:.1}   (loud minus quiet: {:.1} / {:.1} dB; smaller = denser, fuller)\n",
            w.pieces[0][0], w.pieces[0][1], w.pieces[0][2], w.pieces[1][0], w.pieces[1][1], w.pieces[1][2], w.pieces[0][2] - w.pieces[0][0], w.pieces[1][2] - w.pieces[1][0]
        );
        o += &format!("  width (sides against middle): {:.1} / {:.1} dB; under 250 Hz {:.1} / {:.1}\n", w.width[0], w.width[1], w.width_low[0], w.width_low[1]);
        o += &format!("  bands Hz      {}\n", BANDS.iter().map(|f| format!("{:>6}", hz(*f))).collect::<String>());
        o += &format!("  spectrum      {}\n", row(&w.spectrum));
        if !w.sections.is_empty() {
            o += "  sections (recording dBFS, kit against it): ";
            o += &w.sections.iter().map(|(n, r, d)| format!("{n} {r:.1} {d:+.1}")).collect::<Vec<_>>().join(" · ");
            o += "\n";
        }
        o += &format!("\nEACH DRUM (kit minus recording, dB). Time slices ms: {}\n", SLICES.iter().map(|(a, b)| format!("{a:.0}-{b:.0}")).collect::<Vec<_>>().join(", "));
        for d in &self.drums {
            if d.clean == 0 {
                o += &format!("{}: {} hits, none clean enough to measure alone. Hit-to-hit spread {:.1} (recording) / {:.1} (kit) dB\n", d.name, d.hits, d.rec_spread, d.kit_spread);
                continue;
            }
            o += &format!(
                "{}: {} hits, {} measured ({:.0} ms clear{})\n",
                d.name,
                d.hits,
                d.clean.min(60),
                d.window_ms,
                if d.under_cymbals { "; cymbals play over them, trust it below 2 kHz" } else { "" }
            );
            o += &format!("  level {:+.1}   peak {:+.1}   (recording's hit {:.1} dBFS)   kit is {:+.1} ms late   right-left {:+.1} (recording) / {:+.1} (kit)   hit-to-hit spread {:.1} / {:.1}\n", d.level, d.peak, d.rec_level, d.late_ms, d.rec_balance, d.kit_balance, d.rec_spread, d.kit_spread);
            o += &format!("  just before the hit, against the hit: {:+.1} (recording) / {:+.1} (kit)   (lower = drier, more punch)\n", d.rec_before, d.kit_before);
            o += &format!("  slices        {}\n", row(&d.slices));
            o += &format!("  shape rec     {}   (each slice against the first 3 ms)\n", row(&d.rec_shape));
            o += &format!("  shape kit     {}\n", row(&d.kit_shape));
            o += &format!("  hit spectrum  {}\n", row(&d.hit));
            if d.window_ms > 60.0 {
                o += &format!("  tail spectrum {}\n", row(&d.tail));
            }
        }
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A decaying burst of a sine at `hz`, `gain` loud.
    fn hits(n: usize, sr: f32, at: &[f64], hz: f32, gain: f32, decay_s: f32) -> Vec<f32> {
        let mut x = vec![0.0f32; n];
        for t in at {
            let a = (*t * sr as f64) as usize;
            for i in 0..(0.4 * sr) as usize {
                if a + i < n {
                    let s = i as f32 / sr;
                    x[a + i] += gain * (-s / decay_s).exp() * (2.0 * std::f32::consts::PI * hz * s).sin();
                }
            }
        }
        x
    }

    #[test]
    fn a_quieter_duller_shorter_kit_measures_so() {
        let sr = 48_000.0;
        let at: Vec<f64> = (0..12).map(|i| 0.5 + i as f64 * 0.6).collect();
        let n = (8.5 * sr) as usize;
        let rec = hits(n, sr, &at, 200.0, 0.5, 0.08);
        let same = compare(Stereo { l: &rec, r: &rec }, Stereo { l: &rec, r: &rec }, 48_000, &at.iter().map(|t| (*t, 38u8)).collect::<Vec<_>>(), &[], (0.0, 8.5));
        let d = &same.drums[0];
        assert_eq!((d.name, d.hits), ("snare", 12));
        assert!(d.clean >= 6 && d.level.abs() < 0.01 && d.late_ms.abs() < 0.01, "{d:?}");

        // Half as loud, with a faster decay.
        let kit = hits(n, sr, &at, 200.0, 0.25, 0.03);
        let r = compare(Stereo { l: &rec, r: &rec }, Stereo { l: &kit, r: &kit }, 48_000, &at.iter().map(|t| (*t, 38u8)).collect::<Vec<_>>(), &[], (0.0, 8.5));
        let d = &r.drums[0];
        assert!(d.level < -6.0 && d.level > -12.0, "level {}", d.level);
        assert!(d.slices[3] < d.slices[1] - 6.0, "it dies away sooner: {:?}", d.slices);
        assert!(r.whole.rms[1] < r.whole.rms[0] - 6.0);
        // The 250 Hz band (200 Hz falls in it) carries the difference.
        let b = BANDS.iter().position(|f| *f == 250.0).unwrap();
        assert!(d.hit[b] < -5.0, "{:?}", d.hit);
        assert!(r.text().contains("snare: 12 hits"));
    }
}

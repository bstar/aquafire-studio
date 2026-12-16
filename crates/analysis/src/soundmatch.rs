//! A track against a recording of the same part (a sung take against the vocal stem it
//! replaces): how loud, how even, how bright and how clean each is, measured only where
//! both sound, so the numbers say what to change to make one sit like the other.

use rustfft::{FftPlanner, num_complex::Complex};

/// Band centres, Hz, half an octave apart.
pub const BANDS: [f32; 16] = [90.0, 125.0, 180.0, 250.0, 350.0, 500.0, 710.0, 1000.0, 1400.0, 2000.0, 2800.0, 4000.0, 5600.0, 8000.0, 11000.0, 16000.0];
const FRAME: usize = 4096;
const HOP: usize = 2048;

/// One sound over the part of the span where both sound.
#[derive(Debug, Clone, PartialEq)]
pub struct Sound {
    /// Mean level, dBFS.
    pub level_db: f32,
    /// Highest sample over the mean level.
    pub crest_db: f32,
    /// How far its loud moments are over its quiet ones (95th minus 10th percentile of
    /// 43 ms pieces): what a compressor brings down.
    pub range_db: f32,
    /// Each band's level against the whole sound's.
    pub tone: [f32; BANDS.len()],
    /// The 5 to 10 kHz band in its loudest moments (95th percentile) against the mean
    /// level: how hard the "s" sounds are.
    pub ess_db: f32,
    /// Its level where the other is silent and it is at its quietest, against its mean
    /// level: room, hiss and hum. `None` with no such moment.
    pub floor_db: Option<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub recording: Sound,
    pub track: Sound,
    /// Seconds measured (where both sound).
    pub seconds: f32,
}

fn db(p: f64) -> f32 {
    (10.0 * p.max(1e-14).log10()) as f32
}

struct Frames {
    /// Power per frame.
    all: Vec<f64>,
    bands: Vec<[f64; BANDS.len()]>,
    ess: Vec<f64>,
}

fn frames(x: &[f32], sr: f32) -> Frames {
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(FRAME);
    let window: Vec<f32> = (0..FRAME).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / FRAME as f32).cos()).collect();
    let step = (BANDS[1] / BANDS[0]).sqrt();
    let scale = 2.0 / (0.375 * FRAME as f64 * FRAME as f64);
    let mut out = Frames { all: Vec::new(), bands: Vec::new(), ess: Vec::new() };
    let mut buf = vec![Complex::new(0.0f32, 0.0); FRAME];
    let mut at = 0;
    while at + FRAME <= x.len() {
        for i in 0..FRAME {
            buf[i] = Complex::new(x[at + i] * window[i], 0.0);
        }
        fft.process(&mut buf);
        let (mut all, mut bands, mut ess) = (0.0f64, [0.0f64; BANDS.len()], 0.0f64);
        for (k, c) in buf.iter().enumerate().take(FRAME / 2).skip(1) {
            let (f, p) = (k as f32 * sr / FRAME as f32, c.norm_sqr() as f64 * scale);
            all += p;
            if let Some(b) = BANDS.iter().position(|c| f >= c / step && f < c * step) {
                bands[b] += p;
            }
            if (5000.0..10_000.0).contains(&f) {
                ess += p;
            }
        }
        out.all.push(all);
        out.bands.push(bands);
        out.ess.push(ess);
        at += HOP;
    }
    out
}

fn percentile(v: &[f64], p: f32) -> f64 {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    if v.is_empty() { 0.0 } else { v[((v.len() - 1) as f32 * p) as usize] }
}

fn sound(x: &[f32], f: &Frames, on: &[bool], other_silent: &[bool]) -> Sound {
    let n = on.iter().filter(|b| **b).count().max(1) as f64;
    let pick = |v: &[f64]| -> Vec<f64> { v.iter().zip(on).filter(|(_, o)| **o).map(|(v, _)| *v).collect() };
    let levels = pick(&f.all);
    let mean = levels.iter().sum::<f64>() / n;
    let mut tone = [0.0f32; BANDS.len()];
    for (b, t) in tone.iter_mut().enumerate() {
        *t = db(f.bands.iter().zip(on).filter(|(_, o)| **o).map(|(v, _)| v[b]).sum::<f64>() / n) - db(mean);
    }
    let peak = on.iter().enumerate().filter(|(_, o)| **o).flat_map(|(i, _)| x[i * HOP..(i * HOP + FRAME).min(x.len())].iter()).fold(0.0f32, |m, v| m.max(v.abs()));
    let quiet: Vec<f64> = f.all.iter().zip(other_silent).filter(|(_, s)| **s).map(|(v, _)| *v).collect();
    Sound {
        level_db: db(mean),
        crest_db: 20.0 * peak.max(1e-7).log10() - db(mean),
        range_db: db(percentile(&levels, 0.95)) - db(percentile(&levels, 0.10)),
        tone,
        ess_db: db(percentile(&pick(&f.ess), 0.95)) - db(mean),
        floor_db: (quiet.len() >= 20).then(|| db(percentile(&quiet, 0.2)) - db(mean)),
    }
}

/// Measures `track` against `recording` (both mono, in time with each other) over `span`
/// seconds. `None` when they never sound together there.
pub fn compare(recording: &[f32], track: &[f32], sample_rate: u32, span: (f64, f64)) -> Option<Report> {
    let sr = sample_rate as f32;
    let cut = |x: &[f32]| -> Vec<f32> {
        let (a, b) = (((span.0 * sr as f64) as usize).min(x.len()), ((span.1 * sr as f64) as usize).min(x.len()));
        x[a..b.max(a)].to_vec()
    };
    let (r, t) = (cut(recording), cut(track));
    let (fr, ft) = (frames(&r, sr), frames(&t, sr));
    let n = fr.all.len().min(ft.all.len());
    if n < 20 {
        return None;
    }
    // Sounding: within 30 dB of its own loud moments. Silent: 55 dB under them.
    let (top_r, top_t) = (percentile(&fr.all[..n], 0.95), percentile(&ft.all[..n], 0.95));
    let on: Vec<bool> = (0..n).map(|i| fr.all[i] > top_r * 1e-3 && ft.all[i] > top_t * 1e-3).collect();
    let seconds = on.iter().filter(|b| **b).count() as f32 * HOP as f32 / sr;
    if seconds < 1.0 {
        return None;
    }
    // Only inside the stretch the other one sounds in at all: before a take starts there
    // is nothing to call its floor.
    let inside = |f: &Frames, top: f64| -> (usize, usize) {
        let first = (0..n).find(|i| f.all[*i] > top * 1e-3).unwrap_or(0);
        let last = (0..n).rev().find(|i| f.all[*i] > top * 1e-3).unwrap_or(n - 1);
        (first, last)
    };
    let (rs, ts) = (inside(&fr, top_r), inside(&ft, top_t));
    let r_silent: Vec<bool> = (0..n).map(|i| fr.all[i] < top_r * 10f64.powf(-5.5) && i > ts.0 && i < ts.1).collect();
    let t_silent: Vec<bool> = (0..n).map(|i| ft.all[i] < top_t * 10f64.powf(-5.5) && i > rs.0 && i < rs.1).collect();
    Some(Report { recording: sound(&r, &fr, &on, &t_silent), track: sound(&t, &ft, &on, &r_silent), seconds })
}

fn hz(f: f32) -> String {
    if f >= 1000.0 { format!("{}k", f / 1000.0) } else { format!("{f}") }
}

impl Report {
    /// The report as text; `name` is the track's, `rec` the recording's.
    pub fn text(&self, name: &str, rec: &str) -> String {
        let (r, t) = (&self.recording, &self.track);
        let row = |v: &[f32]| v.iter().map(|x| format!("{x:+6.1}")).collect::<Vec<_>>().join("");
        let diff: Vec<f32> = t.tone.iter().zip(&r.tone).map(|(a, b)| a - b).collect();
        let floor = |s: &Sound| s.floor_db.map_or("no quiet moment to measure".to_string(), |d| format!("{d:+.1} dB"));
        format!(
            "Measured over {:.0} s where both sound.\n\
             Level: {name} {:+.1} dBFS, {rec} {:+.1} dBFS ({:+.1} dB).\n\
             Loud over quiet moments (what a compressor brings down): {name} {:.1} dB, {rec} {:.1} dB.\n\
             Peak over level: {name} {:.1} dB, {rec} {:.1} dB.\n\
             \"S\" sounds (5-10 kHz in its loudest moments, against its level): {name} {:+.1} dB, {rec} {:+.1} dB.\n\
             Floor while the other is silent (room, hiss; against its level): {name} {}, {rec} {}.\n\
             Tone, each band against the sound's own level, dB:\n\
             Hz        {}\n\
             {:<9} {}\n\
             {:<9} {}\n\
             difference{} (+ means {name} has more there: an EQ change of the opposite sign matches it)",
            self.seconds,
            t.level_db,
            r.level_db,
            t.level_db - r.level_db,
            t.range_db,
            r.range_db,
            t.crest_db,
            r.crest_db,
            t.ess_db,
            r.ess_db,
            floor(t),
            floor(r),
            BANDS.iter().map(|f| format!("{:>6}", hz(*f))).collect::<Vec<_>>().join(""),
            name.chars().take(9).collect::<String>(),
            row(&t.tone),
            rec.chars().take(9).collect::<String>(),
            row(&r.tone),
            row(&diff),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_duller_louder_copy_measures_as_duller_and_louder() {
        let sr = 48_000;
        // Two tones, 300 Hz and 6 kHz, in bursts with gaps.
        let make = |low: f32, high: f32| -> Vec<f32> {
            (0..sr * 6).map(|i| {
                let t = i as f32 / sr as f32;
                let on = if (t % 1.0) < 0.7 { 1.0 } else { 0.0 };
                on * (low * (std::f32::consts::TAU * 300.0 * t).sin() + high * (std::f32::consts::TAU * 6000.0 * t).sin())
            }).collect()
        };
        let (rec, track) = (make(0.2, 0.1), make(0.4, 0.05));
        let r = compare(&rec, &track, sr as u32, (0.0, 6.0)).unwrap();
        let (low, high) = (BANDS.iter().position(|f| *f == 250.0).unwrap(), BANDS.iter().position(|f| *f == 5600.0).unwrap());
        // 6 dB more low, 6 dB less high; against each one's own level the gap is 12 dB.
        let gap = (r.track.tone[high] - r.track.tone[low]) - (r.recording.tone[high] - r.recording.tone[low]);
        assert!((gap + 12.0).abs() < 0.5, "{gap}");
        assert!((r.track.level_db - r.recording.level_db - 5.1).abs() < 0.5, "{r:?}");
        assert!((r.seconds - 4.2).abs() < 0.6 && r.track.ess_db < r.recording.ess_db);
        assert!(r.text("Vox", "Stem").contains("difference"));
        // Nothing in common: nothing to say.
        assert!(compare(&rec, &vec![0.0; rec.len()], sr as u32, (0.0, 6.0)).is_none());
    }
}

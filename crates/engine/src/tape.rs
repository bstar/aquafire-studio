//! A track's tape machine as the engine runs it: the model's knobs turned into the hosted
//! plugin's settings ([`aquafire_studio_plugins::tape`]), run over a whole piece of audio and
//! brought back to the level that went in.

use aquafire_studio_model::Tape;
use aquafire_studio_plugins::tape::Tape as Machine;

/// The plugin's settings for `t`: (control, value from 0 to 1 across the control's range).
pub fn settings(t: &Tape) -> Vec<(&'static str, f32)> {
    // Tape speed runs 1 to 50 ips on a curve with 15 at its middle.
    let speed = (((t.speed_ips - 1.0) / 49.0).max(0.0)).powf(0.5f32.ln() / (14.0f32 / 49.0).ln());
    // Warmth is the top end lost between tape and head: the gap between them, the tape's
    // thickness and the width of the head's own gap, together.
    let w = t.warmth;
    vec![
        ("tape_on_off", 1.0),
        ("tape_drive", t.drive),
        ("tape_saturation", t.saturation),
        ("tape_bias", t.bias),
        // The fourth-order solver: the plugin's most accurate at a speed that suits whole tracks.
        ("tape_mode", 0.4),
        ("loss_on_off", 1.0),
        ("tape_speed", speed),
        ("tape_spacing", 0.34 * w),
        ("tape_thickness", 0.3 * w),
        ("playhead_gap", 0.16 * w),
        ("wow_flutter_on_off", if t.wow > 0.0 || t.flutter > 0.0 { 1.0 } else { 0.0 }),
        ("wow_depth", 0.6 * t.wow),
        ("flutter_depth", 0.6 * t.flutter),
        ("dry_wet", t.mix),
        ("input_gain", 30.0 / 36.0),
        ("output_gain", 0.5),
        ("tone_on_off", 0.0),
        ("compression_on_off", 0.0),
        ("input_filters_on_off", 0.0),
        ("chew_on_off", 0.0),
        ("degrade_on_off", 0.0),
    ]
}

/// Tape hiss added to `left` and `right`: noise with the bright tilt of a machine's playback,
/// at one level from start to end whatever the track does (loud or silent, and whatever the
/// Level knob says). The same noise every time, so a track renders the same twice.
pub fn add_hiss(t: &Tape, sample_rate: u32, left: &mut [f32], right: &mut [f32]) {
    let Some(db) = t.hiss_db() else { return };
    let sr = sample_rate.max(1) as f32;
    let pole = |hz: f32| (-std::f32::consts::TAU * hz / sr).exp();
    let (hp, lp, low) = (pole(1_200.0), pole(14_000.0), pole(250.0));
    for (seed, ch) in [(0x9E37_79B9_7F4A_7C15u64, left), (0xD1B5_4A32_D192_ED03u64, right)] {
        let mut s = seed;
        let mut white = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 40) as f32 / (1u64 << 23) as f32 - 1.0
        };
        // Shaped noise at an RMS of about 1, then set to the level asked for.
        let (mut a, mut b, mut c) = (0.0f32, 0.0f32, 0.0f32);
        let mut noise = Vec::with_capacity(ch.len());
        let mut sum = 0.0f64;
        for _ in 0..ch.len() {
            let w = white();
            a = hp * a + (1.0 - hp) * w; // below 1.2 kHz
            b = lp * b + (1.0 - lp) * (w - a); // what is above it, rounded off at the very top
            c = low * c + (1.0 - low) * white(); // a low murmur
            let n = b + 0.35 * (a - c) + 1.6 * c;
            sum += n as f64 * n as f64;
            noise.push(n);
        }
        let rms = (sum / noise.len().max(1) as f64).sqrt().max(1e-9) as f32;
        let g = 10f32.powf(db / 20.0) / rms;
        for (x, n) in ch.iter_mut().zip(noise) {
            *x += n * g;
        }
    }
}

/// Tape hiss made as the audio plays: the same sound as [`add_hiss`], a block at a time.
pub struct Hiss {
    seeds: [u64; 2],
    state: [[f32; 3]; 2],
    poles: [f32; 3],
    /// What brings the shaped noise to an RMS of 1.
    norm: f32,
}

impl Hiss {
    /// Not for the audio thread: it measures its own loudness first.
    pub fn new(sample_rate: u32) -> Hiss {
        let sr = sample_rate.max(1) as f32;
        let pole = |hz: f32| (-std::f32::consts::TAU * hz / sr).exp();
        let mut h = Hiss { seeds: [0x9E37_79B9_7F4A_7C15, 0xD1B5_4A32_D192_ED03], state: [[0.0; 3]; 2], poles: [pole(1_200.0), pole(14_000.0), pole(250.0)], norm: 1.0 };
        let n = sample_rate.max(1) as usize * 2;
        let sum: f64 = (0..n).map(|_| h.next(0) as f64).map(|v| v * v).sum();
        h.norm = 1.0 / (sum / n as f64).sqrt().max(1e-9) as f32;
        h
    }

    #[inline]
    fn next(&mut self, ch: usize) -> f32 {
        let s = &mut self.seeds[ch];
        let mut white = || {
            *s ^= *s << 13;
            *s ^= *s >> 7;
            *s ^= *s << 17;
            (*s >> 40) as f32 / (1u64 << 23) as f32 - 1.0
        };
        let [hp, lp, low] = self.poles;
        let (w, w2) = (white(), white());
        let [a, b, c] = &mut self.state[ch];
        *a = hp * *a + (1.0 - hp) * w;
        *b = lp * *b + (1.0 - lp) * (w - *a);
        *c = low * *c + (1.0 - low) * w2;
        *b + 0.35 * (*a - *c) + 1.6 * *c
    }

    /// Adds hiss at `level` (linear) to a block. Realtime-safe.
    pub fn add(&mut self, level: f32, left: &mut [f32], right: &mut [f32]) {
        let g = level * self.norm;
        for x in left {
            *x += self.next(0) * g;
        }
        for x in right {
            *x += self.next(1) * g;
        }
    }
}

fn power(l: &[f32], r: &[f32]) -> f64 {
    l.iter().chain(r).map(|v| *v as f64 * *v as f64).sum::<f64>()
}

/// `left` and `right` through the machine, in place, at the loudness they came in with (then
/// the Level knob). On an error the audio is as it was.
pub fn run(t: &Tape, sample_rate: u32, left: &mut [f32], right: &mut [f32]) -> Result<(), String> {
    let mut m = Machine::load(sample_rate)?;
    for (k, v) in settings(t) {
        m.set(k, v);
    }
    let before = power(left, right);
    let (mut l, mut r) = (left.to_vec(), right.to_vec());
    if !m.process(&mut l, &mut r) {
        return Err("the tape machine stopped".into());
    }
    let after = power(&l, &r);
    let matched = if before > 1e-9 && after > 1e-9 { (before / after).sqrt().clamp(0.1, 10.0) as f32 } else { 1.0 };
    let g = matched * 10f32.powf(t.level_db / 20.0);
    for (o, i) in left.iter_mut().zip(&l) {
        *o = i * g;
    }
    for (o, i) in right.iter_mut().zip(&r) {
        *o = i * g;
    }
    add_hiss(t, sample_rate, left, right);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, amp: f32, secs: f32) -> Vec<f32> {
        (0..(48_000.0 * secs) as usize).map(|i| (i as f32 * hz * std::f32::consts::TAU / 48_000.0).sin() * amp).collect()
    }
    #[test]
    fn hiss_is_as_loud_as_its_knob_says_brighter_than_white_and_the_same_every_time() {
        let t = Tape { on: true, hiss: 0.5, ..Default::default() };
        let (mut l, mut r) = (vec![0.0f32; 96_000], vec![0.0f32; 96_000]);
        add_hiss(&t, 48_000, &mut l, &mut r);
        let db = 20.0 * rms(&l).log10();
        assert!((db - t.hiss_db().unwrap()).abs() < 0.5, "hiss at {db} dB");
        assert!(l != r, "each side has its own noise");
        // More above 4 kHz than below 500 Hz: a hiss, not a rumble.
        assert!(tone(&l, 6_000.0) + tone(&l, 8_000.0) > tone(&l, 200.0) + tone(&l, 300.0));
        let mut again = vec![0.0f32; 96_000];
        add_hiss(&t, 48_000, &mut again, &mut vec![0.0f32; 96_000]);
        assert_eq!(l, again);
        // The same hiss under a loud track as under silence.
        let loud: Vec<f32> = (0..96_000).map(|i| 0.8 * (i as f32 * 0.05).sin()).collect();
        let mut over = loud.clone();
        add_hiss(&t, 48_000, &mut over, &mut loud.clone());
        assert!(over.iter().zip(&loud).zip(&l).all(|((o, x), h)| (o - x - h).abs() < 1e-6));
        let mut none = vec![0.0f32; 1_000];
        add_hiss(&Tape { on: true, ..Default::default() }, 48_000, &mut none, &mut vec![0.0f32; 1_000]);
        assert!(none.iter().all(|v| *v == 0.0));
    }

    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt()
    }
    fn tone(v: &[f32], hz: f32) -> f32 {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, s) in v.iter().enumerate() {
            let p = (i as f64) * hz as f64 * std::f64::consts::TAU / 48_000.0;
            re += *s as f64 * p.cos();
            im += *s as f64 * p.sin();
        }
        (2.0 * (re * re + im * im).sqrt() / v.len() as f64) as f32
    }
    fn taped(t: &Tape, src: &[f32]) -> Option<Vec<f32>> {
        if !aquafire_studio_plugins::tape::installed() {
            eprintln!("skipped: the tape plugin is not on LV2_PATH");
            return None;
        }
        let (mut l, mut r) = (src.to_vec(), src.to_vec());
        run(t, 48_000, &mut l, &mut r).unwrap();
        assert_eq!(l, r, "the same on both sides in, the same out");
        Some(l)
    }

    #[test]
    fn tape_adds_harmonics_and_keeps_the_level() {
        let src = sine(220.0, 0.5, 2.0);
        let on = Tape { on: true, ..Tape::default() };
        let Some(out) = taped(&on, &src) else { return };
        assert!((rms(&out) / rms(&src) - 1.0).abs() < 0.02, "level matched: {} of {}", rms(&out), rms(&src));
        let third = |v: &[f32]| tone(&v[48_000..], 660.0) / tone(&v[48_000..], 220.0);
        assert!(third(&src) < 1e-4 && third(&out) > 0.005, "third harmonic {}", third(&out));
        // Harder onto the tape: more of it.
        let hot = taped(&Tape { drive: 0.9, saturation: 0.8, ..on.clone() }, &src).unwrap();
        assert!(third(&hot) > third(&out) * 2.0, "{} against {}", third(&hot), third(&out));
        // The Level knob is plain gain after the match.
        let up = taped(&Tape { level_db: 6.0, ..on.clone() }, &src).unwrap();
        assert!((rms(&up) / rms(&out) - 1.995).abs() < 0.02);
    }

    #[test]
    fn warmth_takes_the_top_away_and_the_sound_stays_in_time() {
        let mut src = sine(8000.0, 0.05, 1.0);
        for (s, low) in src.iter_mut().zip(sine(200.0, 0.05, 1.0)) {
            *s += low;
        }
        let ratio = |v: &[f32]| tone(&v[24_000..], 8000.0) / tone(&v[24_000..], 200.0);
        let Some(bright) = taped(&Tape { on: true, warmth: 0.0, speed_ips: 30.0, ..Tape::default() }, &src) else { return };
        let warm = taped(&Tape { on: true, warmth: 1.0, speed_ips: 7.5, ..Tape::default() }, &src).unwrap();
        assert!(ratio(&bright) > 0.7, "a fast, clean machine keeps the top: {}", ratio(&bright));
        assert!(ratio(&warm) < ratio(&bright) * 0.3, "{} against {}", ratio(&warm), ratio(&bright));
        // A click comes out where it went in.
        let mut click = vec![0.0f32; 48_000];
        click[24_000] = 0.5;
        let out = taped(&Tape { on: true, warmth: 0.0, ..Tape::default() }, &click).unwrap();
        let at = out.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0 as i64;
        assert!((at - 24_000).abs() <= 2, "the click is at {at}");
    }
}

//! A harmony voice made from a sung line.
//!
//! The line's pitch is followed ([`track_pitch`]), each note is given the note a number of
//! scale steps away in the song's key ([`ratios`]), and the line is sung again at that pitch
//! ([`shift`]). The shift moves the voice's pitch pulses closer together or further apart
//! and leaves each pulse as it was, so the voice keeps its own character instead of turning
//! small or large. What is not sung on a pitch (breaths, consonants) is left as it is.

/// The pitch is followed in steps of this many seconds.
pub const HOP_S: f64 = 0.01;
/// Lowest and highest sung pitch followed, Hz.
const LOW_HZ: f32 = 70.0;
const HIGH_HZ: f32 = 900.0;

/// A song's key: its first note (0 = C … 11 = B) and whether it is minor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub tonic: u8,
    pub minor: bool,
}

const NAMES: [&str; 12] = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];
const MAJOR: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];
const MINOR: [i32; 7] = [0, 2, 3, 5, 7, 8, 10];

impl Key {
    /// "E minor", "Em", "F# major", "Bb", "a min".
    pub fn parse(s: &str) -> Option<Key> {
        let s = s.trim();
        let mut chars = s.chars();
        let letter = match chars.next()?.to_ascii_uppercase() {
            'C' => 0,
            'D' => 2,
            'E' => 4,
            'F' => 5,
            'G' => 7,
            'A' => 9,
            'B' => 11,
            _ => return None,
        };
        let rest: String = chars.collect();
        let (shift, rest) = match rest.chars().next() {
            Some('#') | Some('♯') => (1, &rest[rest.chars().next().unwrap().len_utf8()..]),
            Some('b') | Some('♭') if !rest.to_lowercase().starts_with("b m") => (-1, &rest[rest.chars().next().unwrap().len_utf8()..]),
            _ => (0, rest.as_str()),
        };
        let minor = match rest.trim().to_lowercase().as_str() {
            "" | "maj" | "major" => false,
            "m" | "min" | "minor" => true,
            _ => return None,
        };
        Some(Key { tonic: (letter + shift + 12) as u8 % 12, minor })
    }

    pub fn name(&self) -> String {
        format!("{} {}", NAMES[self.tonic as usize % 12], if self.minor { "minor" } else { "major" })
    }

    /// The scale's `i`th note as a MIDI note number; `i` 0 is the key's first note in the
    /// octave of MIDI 0, and it goes on up and down from there.
    fn note(&self, i: i32) -> f32 {
        let scale = if self.minor { &MINOR } else { &MAJOR };
        (self.tonic as i32 + 12 * i.div_euclid(7) + scale[i.rem_euclid(7) as usize]) as f32
    }

    /// The scale note nearest to MIDI pitch `m`, as an index for [`Key::note`].
    fn nearest(&self, m: f32) -> i32 {
        let guess = ((m - self.tonic as f32) / 12.0 * 7.0).round() as i32;
        (guess - 2..=guess + 2).min_by(|a, b| (self.note(*a) - m).abs().total_cmp(&(self.note(*b) - m).abs())).unwrap_or(guess)
    }
}

fn midi(hz: f32) -> f32 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

/// The pitch of a sung line every [`HOP_S`], Hz; 0 where nothing is sung on a pitch.
pub fn track_pitch(x: &[f32], sample_rate: u32) -> Vec<f32> {
    // Followed at about 24 kHz: plenty for a voice's pitch and four times less work.
    let dec = (sample_rate / 22_050).max(1) as usize;
    let y: Vec<f32> = x.chunks(dec).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect();
    let sr = sample_rate as f32 / dec as f32;
    let hop = (HOP_S * sample_rate as f64) as usize;
    let frames = x.len() / hop.max(1);
    let (lo, hi) = ((sr / HIGH_HZ) as usize, (sr / LOW_HZ) as usize);
    let win = (sr * 0.03) as usize;
    let mut out = vec![0.0f32; frames];
    let mut d = vec![0.0f32; hi + 2];
    for (i, o) in out.iter_mut().enumerate() {
        let centre = (i * hop + hop / 2) / dec;
        let Some(start) = centre.checked_sub((win + hi) / 2) else { continue };
        if start + win + hi + 1 >= y.len() {
            break;
        }
        let seg = &y[start..start + win + hi + 1];
        let power: f32 = seg[..win].iter().map(|v| v * v).sum::<f32>() / win as f32;
        if power < 1e-10 {
            continue;
        }
        // How unlike itself the sound is a lag later, each lag against the mean so far.
        let mut sum = 0.0f32;
        d[0] = 1.0;
        for lag in 1..=hi + 1 {
            let diff: f32 = seg[..win].iter().zip(&seg[lag..lag + win]).map(|(a, b)| (a - b) * (a - b)).sum();
            sum += diff;
            d[lag] = if sum > 0.0 { diff * lag as f32 / sum } else { 1.0 };
        }
        // The first clear dip, followed down to its bottom; else the deepest, when it is deep.
        let mut pick = None;
        let mut lag = lo.max(2);
        while lag <= hi {
            if d[lag] < 0.15 {
                while lag < hi && d[lag + 1] < d[lag] {
                    lag += 1;
                }
                pick = Some(lag);
                break;
            }
            lag += 1;
        }
        let pick = pick.or_else(|| (lo.max(2)..=hi).min_by(|a, b| d[*a].total_cmp(&d[*b])).filter(|l| d[*l] < 0.3));
        if let Some(l) = pick {
            let (a, b, c) = (d[l - 1], d[l], d[l + 1]);
            let bend = a - 2.0 * b + c;
            let fine = if bend.abs() > 1e-9 { (0.5 * (a - c) / bend).clamp(-1.0, 1.0) } else { 0.0 };
            *o = sr / (l as f32 + fine);
        }
    }
    // One frame an octave off, or a pitch for a frame or two, is not a note.
    let raw = out.clone();
    for i in 2..frames.saturating_sub(2) {
        let mut near: Vec<f32> = raw[i - 2..=i + 2].iter().copied().filter(|v| *v > 0.0).collect();
        if raw[i] > 0.0 && near.len() >= 3 {
            near.sort_by(f32::total_cmp);
            let mid = near[near.len() / 2];
            if (raw[i] / mid).log2().abs() > 0.4 {
                out[i] = mid;
            }
        }
    }
    let mut i = 0;
    while i < frames {
        let run = out[i..].iter().take_while(|v| (**v > 0.0) == (out[i] > 0.0)).count();
        if out[i] > 0.0 && run < 4 {
            out[i..i + run].fill(0.0);
        }
        i += run.max(1);
    }
    out
}

/// The key a sung line is most likely in, from how long it stays on each note; `None` with
/// too little singing to tell.
pub fn estimate_key(f0: &[f32]) -> Option<Key> {
    let mut used = [0.0f32; 12];
    let mut sung = 0;
    for hz in f0.iter().filter(|v| **v > 0.0) {
        let m = midi(*hz);
        // A note sung in tune counts for more than a slide between two.
        let off = (m - m.round()).abs();
        used[(m.round() as i32).rem_euclid(12) as usize] += 1.0 - off;
        sung += 1;
    }
    if (sung as f64) * HOP_S < 3.0 {
        return None;
    }
    Some(best_key(&used))
}

/// The key whose usual use of the twelve notes (C first) is most like `used`.
fn best_key(used: &[f32; 12]) -> Key {
    // How much each note of the scale is used in a major and a minor key (Krumhansl).
    const MAJ: [f32; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
    const MIN: [f32; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
    let fit = |profile: &[f32; 12], tonic: usize| -> f32 {
        let (ma, mb) = (used.iter().sum::<f32>() / 12.0, profile.iter().sum::<f32>() / 12.0);
        let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
        for i in 0..12 {
            let (a, b) = (used[(i + tonic) % 12] - ma, profile[i] - mb);
            ab += a * b;
            aa += a * a;
            bb += b * b;
        }
        ab / (aa * bb).sqrt().max(1e-9)
    };
    (0..24)
        .map(|k| Key { tonic: (k % 12) as u8, minor: k >= 12 })
        .max_by(|a, b| fit(if a.minor { &MIN } else { &MAJ }, a.tonic as usize).total_cmp(&fit(if b.minor { &MIN } else { &MAJ }, b.tonic as usize)))
        .unwrap_or(Key { tonic: 0, minor: false })
}

/// The key of music (a mix of the song's pitched instruments), from how much of each note
/// is in it; `None` for less than a few seconds or silence.
pub fn key_of_music(x: &[f32], sample_rate: u32) -> Option<Key> {
    let c = chroma(x, sample_rate);
    if c.frames.len() < 15 {
        return None;
    }
    let mut used = [0.0f32; 12];
    c.frames.iter().for_each(|f| used.iter_mut().zip(f).for_each(|(u, v)| *u += v));
    (used.iter().sum::<f32>() > 0.0).then(|| best_key(&used))
}

/// How strongly each of the twelve notes (C first) sounds in some music, moment by moment.
pub struct Chroma {
    pub hop_s: f64,
    pub frames: Vec<[f32; 12]>,
}

impl Chroma {
    /// The notes sounding between two times, strongest 1; `None` with no music there.
    pub fn over(&self, from_s: f64, to_s: f64) -> Option<[f32; 12]> {
        let (a, b) = ((from_s / self.hop_s) as usize, ((to_s / self.hop_s).ceil() as usize + 1).min(self.frames.len()));
        let mut sum = [0.0f32; 12];
        self.frames.get(a..b)?.iter().for_each(|f| sum.iter_mut().zip(f).for_each(|(u, v)| *u += v));
        let top = sum.iter().copied().fold(0.0, f32::max);
        (top > 0.0).then(|| sum.map(|v| v / top))
    }
}

/// The notes in `x` (C2 to B5), in stretches of about a third of a second, half overlapped.
pub fn chroma(x: &[f32], sample_rate: u32) -> Chroma {
    let dec = (sample_rate / 11_025).max(1) as usize;
    let y: Vec<f32> = x.chunks(dec).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect();
    let sr = sample_rate as f32 / dec as f32;
    const N: usize = 4096;
    let window: Vec<f32> = (0..N).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos()).collect();
    let turn: Vec<f32> = (36..84).map(|m| 2.0 * (std::f32::consts::TAU * 440.0 * 2f32.powf((m as f32 - 69.0) / 12.0) / sr).cos()).collect();
    let frames = y
        .windows(N)
        .step_by(N / 2)
        .map(|seg| {
            let mut used = [0.0f32; 12];
            for (k, c) in turn.iter().enumerate() {
                let (mut s1, mut s2) = (0.0f32, 0.0f32);
                for (v, w) in seg.iter().zip(&window) {
                    let s0 = v * w + c * s1 - s2;
                    (s2, s1) = (s1, s0);
                }
                used[k % 12] += (s1 * s1 + s2 * s2 - c * s1 * s2).max(0.0).sqrt();
            }
            used
        })
        .collect();
    Chroma { hop_s: (N / 2) as f64 / sr as f64, frames }
}

/// Which harmony to sing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Interval {
    /// Scale steps away in a key: 2 is a third above, −2 a third below, 4 a fifth above,
    /// 7 an octave above.
    Steps(i32, Key),
    /// Always this many semitones away, whatever the key.
    Semitones(f32),
}

/// How much higher (above 1) or lower the harmony is than the line, for each pitch frame.
pub fn ratios(f0: &[f32], interval: Interval) -> Vec<f32> {
    ratios_each(f0, |_| interval)
}

/// [`ratios`] with the interval of each pitch frame given by `each`.
pub fn ratios_each(f0: &[f32], each: impl Fn(usize) -> Interval) -> Vec<f32> {
    let mut held: Option<i32> = None;
    let mut last = 1.0f32;
    f0.iter()
        .enumerate()
        .map(|(frame, hz)| {
            if *hz <= 0.0 {
                held = None;
                return last;
            }
            last = match each(frame) {
                Interval::Semitones(st) => 2f32.powf(st / 12.0),
                Interval::Steps(steps, key) => {
                    let m = midi(*hz);
                    // A note wavers: it stays the note it was until it is clearly another.
                    let at = match held {
                        Some(i) if (key.note(i) - m).abs() < 0.7 => i,
                        _ => key.nearest(m),
                    };
                    held = Some(at);
                    2f32.powf((key.note(at + steps) - key.note(at)) / 12.0)
                }
            };
            last
        })
        .collect()
}

/// What [`tune_ratios`] did with the sung frames.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Tuned {
    /// Shares of the singing (0 to 1): moved to the reference's note there, moved to the
    /// nearest note of the key or of the reference's own notes (it sang nothing near), and
    /// left as it was.
    pub followed: f32,
    pub keyed: f32,
    pub left: f32,
    /// How far off the notes were on average, cents.
    pub off_cents: f32,
}

/// The middle of the note around each frame, MIDI pitch (NaN where nothing is sung): what
/// the pitch rests on with its vibrato and scoops taken out.
fn centres(f0: &[f32]) -> Vec<f32> {
    let m: Vec<f32> = f0.iter().map(|hz| if *hz > 0.0 { midi(*hz) } else { f32::NAN }).collect();
    (0..m.len())
        .map(|i| {
            if m[i].is_nan() {
                return f32::NAN;
            }
            // The same note only: a frame of the next note does not pull it over.
            let mut near: Vec<f32> = m[i.saturating_sub(8)..(i + 9).min(m.len())].iter().copied().filter(|v| (v - m[i]).abs() < 1.5).collect();
            near.sort_by(f32::total_cmp);
            near[near.len() / 2]
        })
        .collect()
}

/// Pitch correction: how much to move each frame of a sung line so its notes sit where the
/// `reference` (the same part sung in tune, roughly in time with it; any octave) has them.
/// The whole line is settled at once: each sung note takes the reference's note near it in
/// time and pitch (a wrong note up to three semitones off is its note too, and the
/// reference is slid to where the two agree, a singer being a moment behind), else a note
/// of the scale (`key`'s, or the one the reference sings), and holds it: a waver is not
/// another note. Each note is moved as a whole, so the singer's vibrato stays, and a scoop
/// or a fall moves with the note it belongs to. `amount` 0 to 1: how much of the way.
pub fn tune_ratios(f0: &[f32], reference: &[f32], key: Option<Key>, amount: f32) -> (Vec<f32>, Tuned) {
    let (line, guide) = (centres(f0), centres(reference));
    let n = line.len();
    // The reference's notes: how far its tuning sits from concert pitch, then each frame's
    // semitone where it rests on one for a moment. Its slides between notes are no note.
    let sung_there: Vec<f32> = guide.iter().copied().filter(|v| !v.is_nan()).collect();
    let (sin, cos) = sung_there.iter().fold((0.0f32, 0.0f32), |(s, c), v| (s + (std::f32::consts::TAU * v).sin(), c + (std::f32::consts::TAU * v).cos()));
    let off = if sung_there.is_empty() { 0.0 } else { sin.atan2(cos) / std::f32::consts::TAU };
    // A held note wavers: it stays the note until the pitch is clearly on another one
    // (most of a semitone away), and a note takes 80 ms to be one. A pitch between two
    // notes is the one of them that `fits` (the scale's), when one does.
    let rests = |fits: &dyn Fn(i32) -> bool| -> Vec<f32> {
        let mut held: Option<f32> = None;
        let mut notes: Vec<f32> = guide
            .iter()
            .map(|v| {
                if v.is_nan() {
                    held = None;
                    return f32::NAN;
                }
                let (under, over) = ((v - off).floor(), (v - off).floor() + 1.0);
                let near = match (fits(under as i32), fits(over as i32)) {
                    (true, false) if v - off - under <= 0.7 => under + off,
                    (false, true) if over - (v - off) <= 0.7 => over + off,
                    _ => (v - off).round() + off,
                };
                let now = match held {
                    // Held, unless it is no note of the scale and one is as near.
                    Some(h) if (v - h).abs() < 0.7 && (h == near || fits((h - off).round() as i32) || !fits((near - off).round() as i32)) => h,
                    _ if (v - near).abs() <= 0.35 || fits((near - off).round() as i32) && (v - near).abs() <= 0.7 => near,
                    _ => return f32::NAN,
                };
                held = Some(now);
                now
            })
            .collect();
        let mut a = 0;
        while a < notes.len() {
            let b = (a..notes.len()).find(|i| notes[*i].is_nan() != notes[a].is_nan() || (!notes[a].is_nan() && notes[*i] != notes[a])).unwrap_or(notes.len());
            if !notes[a].is_nan() && b - a < 8 {
                notes[a..b].fill(f32::NAN);
            }
            a = b;
        }
        notes
    };
    let scale_of = |notes: &[f32]| -> (usize, Vec<i32>) {
        let mut used = [0usize; 12];
        notes.iter().filter(|v| !v.is_nan()).for_each(|v| used[((v - off).round() as i32).rem_euclid(12) as usize] += 1);
        let all: usize = used.iter().sum();
        (all, (0..12).filter(|c| used[*c as usize] * 25 > all).collect())
    };
    // First the notes it is plainly on, for the scale it sings; then again with that scale
    // settling the pitches that lie between two notes.
    let (_, first) = scale_of(&rests(&|_| false));
    let notes = rests(&|k| match key {
        Some(key) => (key.note(key.nearest(k as f32)) - k as f32).abs() < 0.01,
        None => first.contains(&k.rem_euclid(12)),
    });
    let (all, scale) = scale_of(&notes);
    // Semitones to move each sung frame, and where it came from (1 reference, 2 key, 0 none).
    let mut by = vec![0.0f32; n];
    let mut how = vec![0u8; n];
    // The notes there are to sing: the key's, else the ones the reference sings.
    let in_scale = |k: i32| match key {
        Some(key) => (key.note(key.nearest(k as f32)) - k as f32).abs() < 0.01,
        None => scale.contains(&k.rem_euclid(12)),
    };
    let off = if all == 0 { 0.0 } else { off };
    if all > 0 || key.is_some() {
        // How strongly the reference sings each of the twelve notes at each frame: fully
        // where it holds the note, less a little before and after (nobody sings a line
        // twice in the same time).
        // A singer following a part is a moment behind it (and a recording later still):
        // the reference is slid by up to 0.2 s to where the two lines agree most.
        let agree = |lag: i32| -> usize {
            (0..n).filter(|i| {
                let j = *i as i32 - lag;
                j >= 0 && (j as usize) < notes.len() && !line[*i].is_nan() && !notes[j as usize].is_nan() && {
                    let d = line[*i] - notes[j as usize];
                    (d - 12.0 * (d / 12.0).round()).abs() < 0.6
                }
            }).count()
        };
        let lag = (-20..=20).max_by_key(|l| (agree(*l), -l.abs())).unwrap_or(0);
        let mut there = vec![[0.0f32; 12]; n];
        // A note the reference holds counts in full; one it only touches in a run of
        // quick notes counts for little, so a singer holding a note through the run keeps it.
        let mut long = vec![0usize; notes.len()];
        let mut a = 0;
        while a < notes.len() {
            let b = (a..notes.len()).find(|i| notes[*i].is_nan() != notes[a].is_nan() || (!notes[a].is_nan() && notes[*i] != notes[a])).unwrap_or(notes.len());
            long[a..b].fill(b - a);
            a = b;
        }
        for (j, v) in notes.iter().enumerate().filter(|(_, v)| !v.is_nan()) {
            let c = ((v - off).round() as i32).rem_euclid(12) as usize;
            let held = (0.3 + 0.7 * (long[j] as f32 - 12.0) / 13.0).clamp(0.3, 1.0);
            let j = (j as i32 + lag).clamp(0, n as i32 - 1) as usize;
            for i in j.saturating_sub(15)..(j + 16).min(n) {
                let far = i.abs_diff(j) as f32;
                let w = held * if far <= 3.0 { 1.0 } else { 1.0 - 0.6 * (far - 3.0) / 12.0 };
                there[i][c] = there[i][c].max(w);
            }
        }
        // One note for every sung frame, chosen for the whole line at once: near where it
        // is sung, the reference's note where it has one (a wrong note is its note too,
        // up to a whole step and a little), a note of the scale before one outside it,
        // and held: a waver or a scoop is not another note.
        const REACH: i32 = 3;
        let (bonus, step_cost) = (40.0f32, 30.0f32);
        const WIDE: usize = 2 * REACH as usize + 2;
        let sung: Vec<usize> = (0..n).filter(|i| !line[*i].is_nan()).collect();
        let low = |i: usize| (line[i] - off).floor() as i32 - REACH;
        let cost = |i: usize, k: i32| {
            let d = k as f32 + off - line[i];
            // A reference note outside the scale is as likely a pitch caught between two
            // notes of a run as a note: it counts for less.
            let fits = in_scale(k);
            7.0 * (d * d).min(9.0) - bonus * there[i][k.rem_euclid(12) as usize] * if fits { 1.0 } else { 0.3 } + if fits { 0.0 } else { 8.0 }
        };
        let mut best = vec![[f32::INFINITY; WIDE]; sung.len()];
        let mut from = vec![[0u8; WIDE]; sung.len()];
        for (t, &i) in sung.iter().enumerate() {
            for s in 0..WIDE {
                let k = low(i) + s as i32;
                let mut least = (0.0f32, 0u8);
                if t > 0 {
                    let before = sung[t - 1];
                    // After a breath the note is free; in a line, another note costs, and
                    // costs most while the singer holds theirs: a held note is one note,
                    // whatever the reference does under it.
                    let turn = (line[(i + 4).min(n - 1)] - line[i.saturating_sub(4)]).abs();
                    let step = if i - before >= 8 {
                        0.0
                    } else if turn.is_nan() || turn > 0.8 {
                        step_cost / 3.0
                    } else if turn > 0.4 {
                        step_cost
                    } else {
                        5.0 * step_cost
                    };
                    least = (f32::INFINITY, 0);
                    for q in 0..WIDE {
                        let c = best[t - 1][q] + if low(before) + q as i32 == k { 0.0 } else { step };
                        if c < least.0 {
                            least = (c, q as u8);
                        }
                    }
                }
                best[t][s] = least.0 + cost(i, k);
                from[t][s] = least.1;
            }
        }
        if let Some(last) = sung.len().checked_sub(1) {
            let mut s = (0..WIDE).min_by(|a, b| best[last][*a].total_cmp(&best[last][*b])).unwrap();
            for t in (0..=last).rev() {
                let i = sung[t];
                let k = low(i) + s as i32;
                by[i] = k as f32 + off - line[i];
                how[i] = if there[i][k.rem_euclid(12) as usize] > 0.0 { 1 } else { 2 };
                s = from[t][s] as usize;
            }
        }
        // A big move is for a note that is held: on a short one it is heard as a glitch,
        // not as the right note. A note under 0.2 s that would go more than a semitone
        // and a bit goes to the nearest note of the scale instead (or stays).
        let mut a = 0;
        while a < n {
            if line[a].is_nan() {
                a += 1;
                continue;
            }
            let k = (line[a] + by[a] - off).round();
            let b = (a..n).find(|i| line[*i].is_nan() || (line[*i] + by[*i] - off).round() != k).unwrap_or(n);
            let mut far: Vec<f32> = by[a..b].to_vec();
            far.sort_by(f32::total_cmp);
            if b - a < 20 && far[far.len() / 2].abs() > 1.3 {
                let mut at: Vec<f32> = line[a..b].to_vec();
                at.sort_by(f32::total_cmp);
                let mid = at[at.len() / 2] - off;
                let near = [mid.round() as i32, mid.floor() as i32, mid.ceil() as i32].into_iter().filter(|k| in_scale(*k)).min_by(|x, y| (*x as f32 - mid).abs().total_cmp(&(*y as f32 - mid).abs())).unwrap_or(mid.round() as i32);
                for i in a..b {
                    by[i] = near as f32 + off - line[i];
                    how[i] = 2;
                }
            }
            a = b;
        }
        // A scoop up into a note or a fall off it is not a row of notes: where the pitch
        // is on its way somewhere it moves with the nearest held part of the same breath,
        // so it still leads into the note, now the right one.
        let moving: Vec<bool> = (0..n)
            .map(|i| {
                let (a, b) = (i.saturating_sub(4), (i + 4).min(n - 1));
                !line[i].is_nan() && !line[a].is_nan() && !line[b].is_nan() && (line[b] - line[a]).abs() > 0.8
            })
            .collect();
        let mut a = 0;
        while a < n {
            if line[a].is_nan() {
                a += 1;
                continue;
            }
            let b = (a..n).find(|i| line[*i].is_nan()).unwrap_or(n);
            let held: Vec<usize> = (a..b).filter(|i| !moving[*i]).collect();
            for i in (a..b).filter(|i| moving[*i]) {
                if let Some(near) = held.iter().min_by_key(|h| h.abs_diff(i)) {
                    by[i] = by[*near];
                    how[i] = how[*near];
                }
            }
            a = b;
        }
    }
    let sung = how.len() - line.iter().filter(|v| v.is_nan()).count();
    let share = |k: u8| how.iter().zip(&line).filter(|(h, l)| !l.is_nan() && **h == k).count() as f32 / sung.max(1) as f32;
    let moved: Vec<f32> = by.iter().zip(&how).filter(|(_, h)| **h != 0).map(|(b, _)| b.abs()).collect();
    let report = Tuned { followed: share(1), keyed: share(2), left: share(0), off_cents: 100.0 * moved.iter().sum::<f32>() / moved.len().max(1) as f32 };
    ease(&mut by, &line);
    let mut last = 1.0f32;
    let ratios = (0..n)
        .map(|i| {
            if !line[i].is_nan() {
                last = 2f32.powf(by[i] * amount.clamp(0.0, 1.0) / 12.0);
            }
            last
        })
        .collect();
    (ratios, report)
}

/// Eases the move of each sung frame from note to note instead of jumping, forwards and
/// backwards so it is not late.
fn ease(by: &mut [f32], line: &[f32]) {
    let n = by.len();
    let ease = 1.0 - (-HOP_S as f32 / 0.025).exp();
    for pass in 0..2 {
        let mut now: Option<f32> = None;
        let order: Box<dyn Iterator<Item = usize>> = if pass == 0 { Box::new(0..n) } else { Box::new((0..n).rev()) };
        for i in order {
            if line[i].is_nan() {
                now = None;
                continue;
            }
            let v = now.map_or(by[i], |v| v + (by[i] - v) * ease);
            by[i] = v;
            now = Some(v);
        }
    }
}

/// A harmony as another singer would sing it, for each pitch frame how much higher or
/// lower than the line. It starts from `each` frame's scale steps in `key` (2 a third
/// above), and for every held note takes the next step out instead (a fourth for a third)
/// when that is the note the `music`'s chord has and the first is not, staying on the
/// note it already sings when it can. Its notes are sung in tune: where the line is off
/// its note, the harmony is not.
pub fn voice_ratios(f0: &[f32], key: Key, each: impl Fn(usize) -> i32, music: Option<&Chroma>) -> Vec<f32> {
    let line = centres(f0);
    let n = line.len();
    // The scale note each frame is on; a note wavers, so it stays until clearly another.
    let mut held: Option<i32> = None;
    let on: Vec<Option<i32>> = line
        .iter()
        .map(|m| {
            held = (!m.is_nan()).then(|| match held {
                Some(i) if (key.note(i) - m).abs() < 0.7 => i,
                _ => key.nearest(*m),
            });
            held
        })
        .collect();
    let mut by = vec![0.0f32; n];
    let (mut a, mut sang, mut quiet): (usize, Option<i32>, usize) = (0, None, 0);
    while a < n {
        let Some(at) = on[a] else {
            quiet += 1;
            if quiet > 30 {
                sang = None;
            }
            a += 1;
            continue;
        };
        quiet = 0;
        let steps = each(a);
        let b = (a..n).find(|i| on[*i] != Some(at) || each(*i) != steps).unwrap_or(n);
        let out = steps + steps.signum();
        let mut pick = steps;
        if steps % 7 != 0 {
            let chord = music.filter(|_| b - a >= 12).and_then(|c| c.over(a as f64 * HOP_S, b as f64 * HOP_S));
            let score = |k: i32| {
                let heard = chord.map_or(if k == steps { 1.0 } else { 0.0 }, |c| c[(key.note(at + k) as i32).rem_euclid(12) as usize] + if k == steps { 0.0 } else { -0.15 });
                heard * if sang == Some(at + k) { 1.4 } else { 1.0 }
            };
            match chord {
                Some(_) if score(out) > 1.5 * score(steps) => pick = out,
                // A passing note: stay where it is if that is one of the two.
                None if sang == Some(at + out) => pick = out,
                _ => {}
            }
        }
        sang = Some(at + pick);
        for i in a..b {
            by[i] = key.note(at + pick) - key.note(at) + (key.note(at) - line[i]).clamp(-0.5, 0.5);
        }
        a = b;
    }
    ease(&mut by, &line);
    let mut last = 1.0f32;
    (0..n)
        .map(|i| {
            if !line[i].is_nan() {
                last = 2f32.powf(by[i] / 12.0);
            }
            last
        })
        .collect()
}

/// A second singer is never quite with the first: the pitch drifts a few cents, slowly.
pub fn drift(ratios: &mut [f32]) {
    for (i, r) in ratios.iter_mut().enumerate() {
        let t = i as f32 * HOP_S as f32 * std::f32::consts::TAU;
        *r *= 2f32.powf((6.0 * (0.13 * t + 0.7).sin() + 4.0 * (0.31 * t + 2.1).sin()) / 1200.0);
    }
}

/// And comes in a moment after, never by quite the same amount: `x` 11 to 29 ms late.
pub fn late(x: &[f32], sample_rate: u32) -> Vec<f32> {
    let sr = sample_rate as f32;
    (0..x.len())
        .map(|i| {
            let t = i as f32 / sr * std::f32::consts::TAU;
            let at = i as f32 - sr * (0.020 + 0.006 * (0.09 * t + 1.0).sin() + 0.003 * (0.23 * t).sin());
            if at < 0.0 {
                return 0.0;
            }
            let (k, f) = (at as usize, at.fract());
            x[k] * (1.0 - f) + x.get(k + 1).copied().unwrap_or(0.0) * f
        })
        .collect()
}

/// The line sung `ratios` higher or lower. `f0` and `ratios` are per [`HOP_S`]. The output
/// is as long as `x` and in time with it.
pub fn shift(x: &[f32], sample_rate: u32, f0: &[f32], ratios: &[f32]) -> Vec<f32> {
    shift_voice(x, sample_rate, f0, ratios, 1.0)
}

/// One sung note of a tuned line: its frames (`from` up to `to`), the pitch it was sung on
/// and the pitch it plays on, MIDI (60.5: halfway between C4 and C#4).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SungNote {
    pub from: usize,
    pub to: usize,
    pub sung: f32,
    pub plays: f32,
}

fn median(v: &mut [f32]) -> f32 {
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

/// The notes a line plays once `ratios` have moved it: each stretch sung in one breath is
/// cut where it goes to another semitone, and what is too short to be a note (a scoop, a
/// fall) belongs to the note it leads into.
pub fn sung_notes(f0: &[f32], ratios: &[f32]) -> Vec<SungNote> {
    const SHORT: usize = 6;
    let line = centres(f0);
    let n = line.len();
    let plays: Vec<f32> = (0..n).map(|i| line[i] + 12.0 * ratios.get(i).copied().unwrap_or(1.0).max(1e-3).log2()).collect();
    let mut out = Vec::new();
    let mut a = 0;
    while a < n {
        if line[a].is_nan() {
            a += 1;
            continue;
        }
        let b = (a..n).find(|i| line[*i].is_nan()).unwrap_or(n);
        // Runs on one semitone, then the short ones given to a neighbour (the next first).
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for i in a..b {
            match runs.last_mut() {
                Some(r) if plays[r.0].round() == plays[i].round() => r.1 = i + 1,
                _ => runs.push((i, i + 1)),
            }
        }
        while runs.len() > 1 {
            let Some(k) = (0..runs.len()).filter(|k| runs[*k].1 - runs[*k].0 < SHORT).min_by_key(|k| runs[*k].1 - runs[*k].0) else { break };
            if k + 1 < runs.len() {
                runs[k + 1].0 = runs[k].0;
            } else {
                runs[k - 1].1 = runs[k].1;
            }
            runs.remove(k);
        }
        // Neighbours that ended up on the same semitone are one note.
        let pitch = |r: &(usize, usize), of: &[f32]| median(&mut of[r.0..r.1].to_vec());
        let mut notes: Vec<SungNote> = Vec::new();
        for r in &runs {
            let note = SungNote { from: r.0, to: r.1, sung: pitch(r, &line), plays: pitch(r, &plays) };
            match notes.last_mut() {
                Some(last) if last.plays.round() == note.plays.round() => {
                    last.to = note.to;
                    let whole = (last.from, last.to);
                    last.sung = pitch(&whole, &line);
                    last.plays = pitch(&whole, &plays);
                }
                _ => notes.push(note),
            }
        }
        out.extend(notes);
        a = b;
    }
    out
}

/// Notes put where they are wanted by hand, over what [`tune_ratios`] decided: for each
/// pin (frames `from` up to `to`, and a MIDI pitch) the sung frames there are moved as one
/// so the middle of what is sung lands on that pitch. Vibrato and slides inside stay.
pub fn pin_notes(f0: &[f32], ratios: &mut [f32], pins: &[(usize, usize, f32)]) {
    let line = centres(f0);
    let n = line.len().min(ratios.len());
    let mut edges = Vec::new();
    for (from, to, pitch) in pins {
        let (from, to) = ((*from).min(n), (*to).min(n));
        let mut sung: Vec<f32> = line[from..to].iter().copied().filter(|v| !v.is_nan()).collect();
        if sung.is_empty() || !pitch.is_finite() {
            continue;
        }
        let by = (pitch - median(&mut sung)).clamp(-12.0, 12.0);
        ratios[from..to].fill(2f32.powf(by / 12.0));
        edges.extend([from, to]);
    }
    // Into and out of a pinned note inside a breath: eased over a few frames, not a jump.
    let was = ratios.to_vec();
    for e in edges {
        if e < 2 || e + 2 > n || line[e - 1].is_nan() || line[e].is_nan() {
            continue;
        }
        for i in e - 2..e + 2 {
            let around = &was[i.saturating_sub(2)..(i + 3).min(n)];
            ratios[i] = 2f32.powf(around.iter().map(|r| r.log2()).sum::<f32>() / around.len() as f32);
        }
    }
}

/// Pitch correction's shifter: `x` with each sung frame's pitch moved by `ratios`, in time
/// with it. The sound itself is played a little faster or slower, and when that has run a
/// pitch period ahead or behind, one period is skipped or repeated where the wave lines up
/// with itself, under a crossfade. So what is not sung (breaths, consonants, the room) comes
/// out sample for sample as it went in, and a sung note is its own wave with a join every
/// so many periods, not a wave rebuilt pulse by pulse. For small moves (a few semitones);
/// the voice's colour moves with the pitch, which a semitone does not show.
pub fn retune(x: &[f32], sample_rate: u32, f0: &[f32], ratios: &[f32]) -> Vec<f32> {
    let n = x.len();
    let sr = sample_rate as f32;
    let hop = ((HOP_S * sample_rate as f64) as usize).max(1);
    let frame = |pos: f64| ((pos.max(0.0) as usize) / hop).min(f0.len().saturating_sub(1));
    let read = |at: f64| -> f32 {
        if at < 0.0 || at as usize >= n {
            return 0.0;
        }
        let (i, f) = (at as usize, at.fract() as f32);
        if f == 0.0 { x[i] } else { x[i] * (1.0 - f) + x.get(i + 1).copied().unwrap_or(0.0) * f }
    };
    let mut out = vec![0.0f32; n];
    if f0.is_empty() {
        out.copy_from_slice(x);
        return out;
    }
    // Where the output is read from, and during a join the place it is leaving and how far
    // through the join it is.
    let mut at = 0.0f64;
    let mut leaving: Option<(f64, usize, usize)> = None;
    // No join is tried again before this output sample (after one that found no place).
    let mut wait = 0usize;
    for (i, o) in out.iter_mut().enumerate() {
        let fr = frame(at);
        let hz = f0[fr];
        let ratio = if hz > 0.0 { ratios.get(fr).copied().unwrap_or(1.0).clamp(0.5, 2.0) as f64 } else { 1.0 };
        *o = match &mut leaving {
            Some((old, k, len)) => {
                let w = 0.5 - 0.5 * (std::f32::consts::PI * *k as f32 / *len as f32).cos();
                let v = read(*old) * (1.0 - w) + read(at) * w;
                *old += ratio;
                *k += 1;
                if *k >= *len {
                    leaving = None;
                }
                v
            }
            None => read(at),
        };
        at += ratio;
        let ahead = at - (i + 1) as f64;
        if leaving.is_some() || i < wait {
            continue;
        }
        if hz > 0.0 {
            let period = (sr / hz) as f64;
            if ahead.abs() > 0.6 * period {
                // One period back (when ahead) or on: the lag near it where the wave is
                // most like itself over the next period.
                let (lo, hi) = ((0.85 * period) as usize, (1.15 * period) as usize + 1);
                let len = period as usize;
                let base = at as usize;
                let sign: i64 = if ahead > 0.0 { -1 } else { 1 };
                let mut best = (0.0f32, 0usize);
                for lag in lo.max(1)..=hi {
                    let other = base as i64 + sign * lag as i64;
                    if other < 0 || other as usize + len >= n || base + len >= n {
                        continue;
                    }
                    let (a, b) = (&x[base..base + len], &x[other as usize..other as usize + len]);
                    let (mut ab, mut aa, mut bb) = (0.0f32, 1e-12f32, 1e-12f32);
                    for (p, q) in a.iter().zip(b) {
                        ab += p * q;
                        aa += p * p;
                        bb += q * q;
                    }
                    let like = ab / (aa * bb).sqrt();
                    if like > best.0 {
                        best = (like, lag);
                    }
                }
                // A poor match (the pitch was heard wrong, or the note is turning) waits
                // for a better place, unless it has run too far to wait.
                if best.0 > 0.7 || (best.1 > 0 && ahead.abs() > 2.0 * period) {
                    leaving = Some((at, 0, len.max(8)));
                    at += sign as f64 * best.1 as f64;
                } else {
                    wait = i + len / 2;
                }
            }
        } else if ahead.abs() > 1.0 {
            // Nothing sung: glide back into step with the input so the time lost or gained
            // in the note is given back (noise shows no join).
            let len = (sr * 0.01) as usize;
            leaving = Some((at, 0, len));
            at = (i + 1) as f64;
        }
    }
    out
}

/// [`shift`] with the voice itself made smaller (`formant` above 1: a lighter, younger
/// voice) or bigger (below 1), so it is not the same singer twice.
pub fn shift_voice(x: &[f32], sample_rate: u32, f0: &[f32], ratios: &[f32], formant: f32) -> Vec<f32> {
    let n = x.len();
    let sr = sample_rate as f32;
    let hop = ((HOP_S * sample_rate as f64) as usize).max(1);
    let frame = |pos: usize| (pos / hop).min(f0.len().saturating_sub(1));
    // Without a pitch the sound is cut into pieces this long.
    let plain = sr * 0.005;
    // A mark on each pulse of the voice: where it is, how long the pulse lasts, sung or not.
    let mut marks: Vec<(usize, f32, bool)> = Vec::new();
    let (mut pos, mut sung) = (0usize, false);
    while pos < n && !f0.is_empty() {
        let hz = f0[frame(pos)];
        let (at, period, voiced) = if hz > 0.0 {
            let p = sr / hz;
            let (a, b) = if sung { (pos + (0.8 * p) as usize, pos + (1.2 * p) as usize) } else { (pos + 1, pos + p as usize) };
            let (a, b) = (a.min(n - 1), (b + 1).min(n));
            let peak = (a..b).max_by(|i, j| x[*i].total_cmp(&x[*j])).unwrap_or(a);
            (peak.max(pos + 1), p, true)
        } else {
            (pos + plain as usize, plain, false)
        };
        if at >= n {
            break;
        }
        marks.push((at, period, voiced));
        (pos, sung) = (at, voiced);
    }
    let mut out = vec![0.0f32; n];
    if marks.is_empty() {
        return out;
    }
    let (mut t, mut j) = (marks[0].0 as f64, 0usize);
    while (t as usize) < n {
        while j + 1 < marks.len() && (marks[j + 1].0 as f64 - t).abs() <= (marks[j].0 as f64 - t).abs() {
            j += 1;
        }
        let (at, period, voiced) = marks[j];
        let ratio = if voiced { ratios.get(frame(at)).copied().unwrap_or(1.0).clamp(0.4, 2.5) } else { 1.0 };
        // More pulses a second would be louder: each is turned down to keep the power.
        let gain = 1.0 / ratio.sqrt();
        // Each pulse played faster rings higher: the voice's own colour moves, not its note.
        let fast = if voiced { formant.clamp(0.7, 1.4) } else { 1.0 };
        let half = (period / fast).ceil() as isize;
        let centre = t.round() as isize;
        for k in -half..=half {
            let from = at as f32 + k as f32 * fast;
            let dst = centre + k;
            if from >= 0.0 && (from as usize) + 1 < n && dst >= 0 && (dst as usize) < n {
                let (i, f) = (from as usize, from.fract());
                let w = 0.5 + 0.5 * (std::f32::consts::PI * k as f32 * fast / period).cos();
                out[dst as usize] += (x[i] * (1.0 - f) + x[i + 1] * f) * w.max(0.0) * gain * fast.sqrt();
            }
        }
        t += (period / ratio) as f64;
        if j + 1 == marks.len() && t > marks[j].0 as f64 + period as f64 {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A voice-like tone: a pitch with overtones that fall away.
    fn voice(notes: &[(f32, f32)], sr: u32) -> Vec<f32> {
        let mut out = Vec::new();
        let mut phase = 0.0f32;
        for (hz, secs) in notes {
            for _ in 0..(secs * sr as f32) as usize {
                phase += hz / sr as f32;
                out.push((1..=8).map(|h| (std::f32::consts::TAU * phase * h as f32).sin() / h as f32).sum::<f32>() * 0.2);
            }
        }
        out
    }

    fn sung(f0: &[f32]) -> f32 {
        let mut v: Vec<f32> = f0.iter().copied().filter(|v| *v > 0.0).collect();
        v.sort_by(f32::total_cmp);
        v[v.len() / 2]
    }

    #[test]
    fn keys_are_read_and_named() {
        assert_eq!(Key::parse("E minor"), Some(Key { tonic: 4, minor: true }));
        assert_eq!(Key::parse("f# major"), Some(Key { tonic: 6, minor: false }));
        assert_eq!(Key::parse("Bb"), Some(Key { tonic: 10, minor: false }));
        assert_eq!(Key::parse("Am"), Some(Key { tonic: 9, minor: true }));
        assert_eq!(Key::parse("B minor"), Some(Key { tonic: 11, minor: true }));
        assert_eq!(Key::parse("H"), None);
        assert_eq!(Key { tonic: 4, minor: true }.name(), "E minor");
    }

    #[test]
    fn a_pitch_is_followed_and_silence_has_none() {
        let mut x = voice(&[(220.0, 0.5)], 48_000);
        x.extend(std::iter::repeat_n(0.0, 24_000));
        let f0 = track_pitch(&x, 48_000);
        assert!((sung(&f0[..45]) - 220.0).abs() < 1.5, "{}", sung(&f0[..45]));
        assert!(f0[60..].iter().all(|v| *v == 0.0));
    }

    #[test]
    fn a_fixed_harmony_is_that_many_semitones_up_and_as_long() {
        let x = voice(&[(220.0, 1.0)], 48_000);
        let f0 = track_pitch(&x, 48_000);
        let y = shift(&x, 48_000, &f0, &ratios(&f0, Interval::Semitones(4.0)));
        assert_eq!(y.len(), x.len());
        let got = sung(&track_pitch(&y, 48_000));
        assert!((got - 277.18).abs() < 3.0, "{got}");
        let rms = |v: &[f32]| (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt();
        let (a, b) = (rms(&x[9600..38_400]), rms(&y[9600..38_400]));
        assert!((b / a - 1.0).abs() < 0.35, "level {a} → {b}");
    }

    #[test]
    fn a_third_above_follows_the_key() {
        // In A major: A's third is C# (four semitones), B's is D (three).
        let key = Key { tonic: 9, minor: false };
        let x = voice(&[(220.0, 0.6), (246.94, 0.6)], 48_000);
        let f0 = track_pitch(&x, 48_000);
        let y = shift(&x, 48_000, &f0, &ratios(&f0, Interval::Steps(2, key)));
        let out = track_pitch(&y, 48_000);
        assert!((sung(&out[10..50]) - 277.18).abs() < 3.0, "{}", sung(&out[10..50]));
        assert!((sung(&out[70..110]) - 293.66).abs() < 3.0, "{}", sung(&out[70..110]));
        // A third below A is F#.
        let down = ratios(&f0, Interval::Steps(-2, key));
        assert!((down[20] - 2f32.powf(-3.0 / 12.0)).abs() < 1e-4);
    }

    #[test]
    fn a_tuned_line_is_cut_into_its_notes_and_a_note_can_be_pinned() {
        // Half a second on A3, a short scoop, half a second on C4, a rest, then B3.
        let hz = |m: f32| 440.0 * 2f32.powf((m - 69.0) / 12.0);
        let mut f0 = vec![hz(57.1); 50];
        f0.extend((0..4).map(|i| hz(58.0 + i as f32 * 0.4)));
        f0.extend(vec![hz(60.2); 50]);
        f0.extend(vec![0.0; 20]);
        f0.extend(vec![hz(59.0); 40]);
        let mut ratios = vec![1.0f32; f0.len()];
        let notes = sung_notes(&f0, &ratios);
        assert_eq!(notes.len(), 3, "{notes:?}");
        assert_eq!((notes[0].from, notes[1].to, notes[2].from), (0, 104, 124));
        assert!((notes[0].sung - 57.1).abs() < 0.05 && (notes[1].plays - 60.2).abs() < 0.05, "{notes:?}");
        // The second note pinned to B3: it plays there, its neighbours stay.
        pin_notes(&f0, &mut ratios, &[(notes[1].from, notes[1].to, 59.0)]);
        let after = sung_notes(&f0, &ratios);
        assert!((after.iter().find(|n| n.to == 104).unwrap().plays - 59.0).abs() < 0.05, "{after:?}");
        assert!((after[0].plays - 57.1).abs() < 0.05 && (after.last().unwrap().plays - 59.0).abs() < 0.05, "{after:?}");
        assert!(ratios[..40].iter().chain(&ratios[110..]).all(|r| *r == 1.0));
    }

    #[test]
    fn retuning_moves_the_sung_pitch_and_leaves_the_rest_as_it_was() {
        let sr = 48_000;
        // Noise (a breath), then a note, then noise again.
        let mut seed = 1u32;
        let mut noise = |k: usize| -> Vec<f32> {
            (0..k)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 8) as f32 / (1u32 << 24) as f32 * 0.02 - 0.01
                })
                .collect()
        };
        let mut x = noise(24_000);
        x.extend(voice(&[(220.0, 1.0)], sr));
        x.extend(noise(24_000));
        let f0 = track_pitch(&x, sr);
        // Nothing to move: the sound comes back as it is.
        assert!(retune(&x, sr, &f0, &vec![1.0; f0.len()]) == x);
        // A semitone up: the note is a semitone up, the breath before it untouched.
        let up = retune(&x, sr, &f0, &vec![2f32.powf(1.0 / 12.0); f0.len()]);
        assert_eq!(up.len(), x.len());
        assert!(up[..20_000] == x[..20_000]);
        let got = sung(&track_pitch(&up, sr));
        assert!((got / 220.0 - 2f32.powf(1.0 / 12.0)).abs() < 0.005, "sung at {got}");
        // And as loud, with no clicks: no sample far above the note's own peak.
        let peak = |v: &[f32]| v.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak(&up[30_000..66_000]) < 1.1 * peak(&x[30_000..66_000]));
    }

    #[test]
    fn a_flat_line_is_tuned_to_a_reference_in_another_octave() {
        // 40 cents under A, with a reference singing A an octave up, a little late.
        let flat = 220.0 * 2f32.powf(-0.4 / 12.0);
        let x = voice(&[(flat, 1.0)], 48_000);
        let mut guide = vec![0.0f32; 4800];
        guide.extend(voice(&[(440.0, 0.9)], 48_000));
        let (f0, r0) = (track_pitch(&x, 48_000), track_pitch(&guide, 48_000));
        let (ratios, report) = tune_ratios(&f0, &r0, None, 1.0);
        assert!(report.followed > 0.95 && (report.off_cents - 40.0).abs() < 5.0, "{report:?}");
        let y = shift(&x, 48_000, &f0, &ratios);
        let got = sung(&track_pitch(&y, 48_000));
        assert!((got - 220.0).abs() < 1.0, "{got}");
        // Half way; and with no reference, the key's nearest note, or nothing without a key.
        let (half, _) = tune_ratios(&f0, &r0, None, 0.5);
        assert!((half[50] - 2f32.powf(0.2 / 12.0)).abs() < 2e-3);
        let (keyed, report) = tune_ratios(&f0, &[], Some(Key { tonic: 9, minor: false }), 1.0);
        assert!(report.keyed > 0.95 && (keyed[50] - 2f32.powf(0.4 / 12.0)).abs() < 2e-3, "{report:?}");
        let (left, report) = tune_ratios(&f0, &[], None, 1.0);
        assert!(report.left > 0.95 && left.iter().all(|r| *r == 1.0));
        // A wrong note, a whole step under what the reference holds there, goes to it too.
        let x = voice(&[(196.0, 1.0)], 48_000);
        let f0 = track_pitch(&x, 48_000);
        let (ratios, report) = tune_ratios(&f0, &track_pitch(&voice(&[(440.0, 1.0)], 48_000), 48_000), None, 1.0);
        assert!(report.followed > 0.95 && (ratios[50] - 220.0 / 196.0).abs() < 4e-3, "{report:?} {}", ratios[50]);
    }

    #[test]
    fn a_harmony_voice_takes_the_chords_note_and_sings_in_tune() {
        let key = Key { tonic: 0, minor: false };
        // G sung 30 cents flat (G3 = 196 Hz), then E. A third above G is B, a fourth is C.
        let flat = 196.0 * 2f32.powf(-0.3 / 12.0);
        let x = voice(&[(flat, 0.6), (164.81, 0.6)], 48_000);
        let f0 = track_pitch(&x, 48_000);
        let above = |r: f32| 12.0 * (r * if r > 1.2 { flat } else { 1.0 } / 196.0).log2();
        // With no music: the third, in tune (B is 4 semitones over G).
        let plain = voice_ratios(&f0, key, |_| 2, None);
        assert!((above(plain[30]) - 4.0).abs() < 0.08, "{}", above(plain[30]));
        // Over a C chord (C E G) the voice takes C over the G, and G over the E.
        let chord: Vec<f32> = (0..48_000 * 2).map(|i| [130.81f32, 164.81, 196.0, 261.63].iter().map(|hz| (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin()).sum::<f32>() * 0.1).collect();
        let music = chroma(&chord, 48_000);
        let voiced = voice_ratios(&f0, key, |_| 2, Some(&music));
        assert!((above(voiced[30]) - 5.0).abs() < 0.08, "{}", above(voiced[30]));
        assert!((12.0 * voiced[90].log2() - 3.0).abs() < 0.08, "{}", 12.0 * voiced[90].log2());
        // Another voice: the note is the same with the colour moved, and it comes in late.
        let y = shift_voice(&x, 48_000, &f0, &voiced, 1.08);
        let got = sung(&track_pitch(&y[..24_000], 48_000));
        assert!((got - 261.63).abs() < 2.0, "{got}");
        let after = late(&x, 48_000);
        assert!(after[..500].iter().all(|v| *v == 0.0) && after[48_000..].iter().any(|v| v.abs() > 0.05));
    }

    #[test]
    fn the_key_is_heard_from_the_line() {
        // Up and down A minor's chord, resting on A.
        let hz = |m: f32| 440.0 * 2f32.powf((m - 69.0) / 12.0);
        let line = [(57.0, 1.0), (60.0, 0.5), (64.0, 0.7), (62.0, 0.3), (60.0, 0.5), (59.0, 0.3), (57.0, 1.2), (55.0, 0.3), (57.0, 0.8)];
        let x = voice(&line.map(|(m, s)| (hz(m), s)), 48_000);
        assert_eq!(estimate_key(&track_pitch(&x, 48_000)), Some(Key { tonic: 9, minor: true }));
        assert_eq!(estimate_key(&[220.0; 50]), None, "half a second is too little");
    }
}

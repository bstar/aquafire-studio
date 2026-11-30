//! Kit view's Focus: one drum, looping, on the same hits every time, to hear what a change
//! to its mics does.
//!
//! DrumGizmo picks its samples at random, so two hits of a live kit never compare. A
//! [`Clip`] is the kit's raw mic channels rendered once for a short fixed phrase per part.
//! [`Play`] loops a part's phrase through two mixes fed the same samples, "before" and
//! "now", and plays either, or the difference between them alone. [`analyse`] runs the same
//! two mixes offline and says what changed, by how much, and whether it can be heard.

use crate::instrument::Mix;
use serde::Serialize;
use aquafire_studio_plugins::drumgizmo::{MAX_BLOCK, MIX_GAIN};
use aquafire_studio_plugins::drummix::{Control, DrumMix, MICS, PARTS, mic_part};
use aquafire_studio_plugins::{Event, Instrument, Kit};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// A change of at least this much somewhere is clear to hear; under [`SLIGHT_DB`] it is not
/// heard at all.
pub const CLEAR_DB: f32 = 3.0;
pub const SLIGHT_DB: f32 = 1.5;
/// A mic this far under the rest of its drum's sound is barely heard.
pub const FAINT_DB: f32 = -20.0;
/// Silence between two phrases while rendering (thrown away), so one does not ring into the next.
const GAP_S: f64 = 1.0;

/// Where a part's phrase is in a [`Clip`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Span {
    pub start: usize,
    pub len: usize,
    /// Its hits, in frames from `start`.
    pub hits: Vec<usize>,
}

/// The notes to render for a kit's focus phrases.
#[derive(Debug, Clone, PartialEq)]
pub struct Phrases {
    /// (frame, key, velocity), in frame order, with gaps between the phrases.
    notes: Vec<(u64, u8, u8)>,
    /// Each rendered phrase: (first frame, length, hits from its start).
    takes: Vec<(usize, usize, Vec<usize>)>,
    pub frames: usize,
}

impl Phrases {
    /// What tells one kit's phrases from another's.
    pub fn key(&self, kit: &std::path::Path, sample_rate: u32) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (kit, sample_rate, &self.notes).hash(&mut h);
        h.finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Drum {
    Kick,
    Snare,
    Tom1,
    Tom2,
    FTom1,
    FTom2,
    Hat,
    Ride,
    Crash,
}

fn drum_of(instrument: &str) -> Option<Drum> {
    let n = instrument.to_lowercase();
    Some(if n.contains("kdrum") || n.contains("kick") || n.starts_with("bd") {
        Drum::Kick
    } else if n.contains("snare") {
        Drum::Snare
    } else if n.contains("ftom") || n.contains("floor") {
        if n.contains('2') { Drum::FTom2 } else { Drum::FTom1 }
    } else if n.contains("tom") {
        if n.contains('2') { Drum::Tom2 } else { Drum::Tom1 }
    } else if n.contains("hat") {
        Drum::Hat
    } else if n.contains("ride") {
        Drum::Ride
    } else if n.contains("crash") && !n.contains("stop") {
        Drum::Crash
    } else {
        return None;
    })
}

/// The phrases for `kit`: each drum played by the note the song uses most for it (`used`
/// counts a note's hits in the song), so Focus plays the sounds the song plays.
pub fn phrases(kit: &Kit, used: &dyn Fn(u8) -> usize, sample_rate: u32) -> Phrases {
    let note = |d: Drum| -> Option<u8> {
        let mut best: Option<(usize, i32, u8)> = None;
        for (n, name) in &kit.map {
            if drum_of(name) != Some(d) {
                continue;
            }
            let l = name.to_lowercase();
            // With no hits in the song: the plain sound of the drum.
            let plain = if l.contains("closed") { 2 } else if l.contains("rest") || l.contains("bell") || l.contains("pedal") || l.contains("open") { 0 } else { 1 };
            if best.is_none_or(|(c, p, _)| (used(*n), plain) > (c, p)) {
                best = Some((used(*n), plain, *n));
            }
        }
        best.map(|b| b.2)
    };
    use Drum::*;
    // (seconds, drum, velocity) and each phrase's length in seconds, at 120 bpm.
    let roll: Vec<(f64, Drum, u8)> = (0..8).map(|k| (1.5 + k as f64 * 0.0625, Snare, 62 + k * 7)).collect();
    let kick = vec![(0.0, Kick, 60), (0.5, Kick, 90), (1.0, Kick, 110), (1.5, Kick, 127)];
    let snare = [vec![(0.0, Snare, 75), (0.5, Snare, 105), (1.0, Snare, 127)], roll].concat();
    let toms = vec![(0.0, Tom1, 112), (0.25, Tom1, 120), (0.5, Tom2, 112), (0.75, Tom2, 120), (1.0, FTom1, 112), (1.25, FTom1, 120), (1.5, FTom2, 112), (1.75, FTom2, 124)];
    let mut cymbals: Vec<(f64, Drum, u8)> = (0..8).map(|k| (k as f64 * 0.25, Hat, if k % 2 == 0 { 108 } else { 78 })).collect();
    cymbals.extend((0..4).map(|k| (2.0 + k as f64 * 0.25, Ride, if k % 2 == 0 { 105 } else { 80 })));
    cymbals.push((3.0, Crash, 118));
    let mut groove: Vec<(f64, Drum, u8)> = vec![(0.0, Crash, 112)];
    for bar in [0.0, 2.0] {
        groove.extend([(bar, Kick, 118), (bar + 0.5, Snare, 120), (bar + 1.0, Kick, 115), (bar + 1.25, Kick, 105), (bar + 1.5, Snare, 122)]);
        let hats = if bar == 0.0 { 8 } else { 6 };
        groove.extend((0..hats).map(|k| (bar + k as f64 * 0.25, Hat, if k % 2 == 0 { 105 } else { 80 })));
    }
    groove.extend([(3.5, Tom1, 115), (3.625, Tom2, 115), (3.75, FTom1, 118), (3.875, FTom2, 122)]);
    let all: [(Vec<(f64, Drum, u8)>, f64); 5] = [(kick, 2.4), (snare, 2.8), (toms, 3.4), (cymbals, 4.6), (groove, 4.6)];
    let sr = sample_rate as f64;
    let mut out = Phrases { notes: Vec::new(), takes: Vec::new(), frames: 0 };
    let mut at = 0.0f64;
    for (hits, len) in all {
        let start = (at * sr) as usize;
        let mut mine = Vec::new();
        let mut hits: Vec<_> = hits.into_iter().filter_map(|(t, d, v)| note(d).map(|n| (t, n, v))).collect();
        hits.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (t, n, v) in hits {
            let f = (t * sr) as usize;
            out.notes.push(((start + f) as u64, n, v));
            if mine.last() != Some(&f) {
                mine.push(f);
            }
        }
        out.takes.push((start, (len * sr) as usize, mine));
        at += len + GAP_S;
    }
    out.frames = (at * sr) as usize;
    out
}

/// A kit's raw mic channels for its focus phrases.
#[derive(Debug)]
pub struct Clip {
    pub sample_rate: u32,
    /// The kit's mic channels, in output order.
    pub channels: Vec<String>,
    /// One buffer per channel: the phrases one after another.
    pub raw: Vec<Vec<f32>>,
    /// Each of [`PARTS`]' phrase (the overheads and the room share the whole-kit groove).
    pub spans: [Span; 6],
}

impl Clip {
    /// Renders `ph` with `kit` (DrumGizmo's offline mode). Slow: for a thread of its own.
    pub fn render(kit: &Kit, sample_rate: u32, ph: &Phrases) -> Result<Clip, String> {
        let (channels, raw) = Clip::render_raw(kit, sample_rate, ph)?;
        Ok(Clip::from_raw(sample_rate, channels, &raw, ph))
    }

    /// The kit's channel names and its raw mics over all of `ph`, gaps and all.
    pub fn render_raw(kit: &Kit, sample_rate: u32, ph: &Phrases) -> Result<(Vec<String>, Vec<Vec<f32>>), String> {
        let mut dg = aquafire_studio_plugins::DrumGizmo::load(kit, sample_rate, MAX_BLOCK, true, std::time::Duration::from_secs(600))?;
        dg.keep_raw();
        let (mut l, mut r) = (vec![0.0f32; MAX_BLOCK], vec![0.0f32; MAX_BLOCK]);
        let mut events = Vec::new();
        let (mut i, mut k) = (0usize, 0usize);
        while i < ph.frames {
            let c = MAX_BLOCK.min(ph.frames - i);
            events.clear();
            while k < ph.notes.len() && ph.notes[k].0 < (i + c) as u64 {
                let (f, key, vel) = ph.notes[k];
                events.push(Event::drum((f - i as u64) as u32, key, vel));
                k += 1;
            }
            dg.run(&events, &mut l[..c], &mut r[..c]);
            i += c;
        }
        let channels = dg.channels().to_vec();
        Ok((channels, dg.take_raw()))
    }

    /// Cuts the phrases out of a render of `ph` (the gaps between them are left out).
    pub fn from_raw(sample_rate: u32, channels: Vec<String>, rendered: &[Vec<f32>], ph: &Phrases) -> Clip {
        let fade = (sample_rate as usize / 50).max(1);
        let mut raw = vec![Vec::new(); rendered.len()];
        let mut spans: [Span; 6] = Default::default();
        for (p, (start, len, hits)) in ph.takes.iter().enumerate() {
            let at = raw.first().map_or(0, |c: &Vec<f32>| c.len());
            for (out, src) in raw.iter_mut().zip(rendered) {
                let end = (start + len).min(src.len());
                let piece = &src[(*start).min(end)..end];
                out.extend_from_slice(piece);
                out.resize(at + len, 0.0);
                // A loop must not click where it wraps: the end fades out, the start in.
                for j in 0..fade.min(*len) {
                    out[at + len - 1 - j] *= j as f32 / fade as f32;
                }
                for j in 0..(fade / 8).min(*len) {
                    out[at + j] *= j as f32 / (fade / 8) as f32;
                }
            }
            let span = Span { start: at, len: *len, hits: hits.clone() };
            if p == 4 {
                spans[5] = span.clone();
            }
            if p < 6 {
                spans[p] = span;
            }
        }
        Clip { sample_rate, channels, raw, spans }
    }

    /// The part a mic channel belongs to, by channel index.
    pub fn part_of(&self, mic: usize) -> usize {
        self.channels.get(mic).map_or(0, |c| mic_part(c))
    }
}

/// What Focus plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Listen {
    /// The mix as it was when Focus started (or at the last Mark).
    Before,
    /// The mix now.
    #[default]
    Now,
    /// Only what the change adds or takes away: now minus before.
    Difference,
}

impl Listen {
    pub fn find(name: &str) -> Option<Listen> {
        match name.trim().to_lowercase().as_str() {
            "before" | "a" => Some(Listen::Before),
            "now" | "b" | "after" => Some(Listen::Now),
            "difference" | "diff" | "difference only" => Some(Listen::Difference),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Listen::Before => "before",
            Listen::Now => "now",
            Listen::Difference => "difference",
        }
    }
}

struct Dsp {
    a: DrumMix,
    b: DrumMix,
    raw_a: Vec<Vec<f32>>,
    raw_b: Vec<Vec<f32>>,
    out: [Vec<f32>; 4],
    pos: usize,
    /// How much of before and now is playing, and now's loudness match, each sliding to
    /// where it should be over a few milliseconds.
    w: [f32; 3],
    /// The level it plays at, sliding likewise.
    lv: f32,
}

/// A part's phrase looping through the before and now mixes, on the audio thread.
pub struct Play {
    pub clip: Arc<Clip>,
    pub part: usize,
    a: Arc<Control>,
    b: Arc<Control>,
    listen: AtomicU8,
    /// Now's gain so it is as loud as before (1 when not matching), as f32 bits.
    matched: AtomicU32,
    /// The drum track's own level, as f32 bits.
    level: AtomicU32,
    /// How far into the phrase it is, in frames (for the screen).
    at: AtomicU32,
    dsp: Mutex<Dsp>,
}

impl std::fmt::Debug for Play {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Play").field("part", &self.part).finish()
    }
}

fn mixer(clip: &Clip, mix: &Mix) -> (DrumMix, Arc<Control>) {
    let c = Control::new();
    c.set_all(*mix);
    (DrumMix::new(&clip.channels, clip.sample_rate as f32, c.clone()), c)
}

impl Play {
    pub fn new(clip: Arc<Clip>, part: usize, before: &Mix, now: &Mix, level: f32) -> Arc<Play> {
        let (mut ma, a) = mixer(&clip, before);
        let (mut mb, b) = mixer(&clip, now);
        let n = clip.channels.len();
        let mut raw_a = vec![vec![0.0f32; MAX_BLOCK]; n];
        let mut raw_b = raw_a.clone();
        let mut out: [Vec<f32>; 4] = std::array::from_fn(|_| vec![0.0f32; MAX_BLOCK]);
        // One silent block now, so the mixes make their buffers here and not on the audio thread.
        {
            let [la, ra, lb, rb] = &mut out;
            ma.run(&mut raw_a, la, ra, MIX_GAIN);
            mb.run(&mut raw_b, lb, rb, MIX_GAIN);
        }
        Arc::new(Play {
            clip,
            part: part.min(5),
            a,
            b,
            listen: AtomicU8::new(Listen::Now as u8),
            matched: AtomicU32::new(1.0f32.to_bits()),
            level: AtomicU32::new(level.to_bits()),
            at: AtomicU32::new(0),
            dsp: Mutex::new(Dsp { a: ma, b: mb, raw_a, raw_b, out, pos: 0, w: [0.0, 0.0, 1.0], lv: level }),
        })
    }

    /// The two mixes: heard on the next block.
    pub fn set(&self, before: &Mix, now: &Mix) {
        self.a.set_all(*before);
        self.b.set_all(*now);
    }

    pub fn listen(&self, to: Listen) {
        self.listen.store(to as u8, Ordering::Relaxed);
    }

    /// Now's gain to be as loud as before (1 = as it is).
    pub fn set_match(&self, gain: f32) {
        self.matched.store(gain.clamp(0.05, 20.0).to_bits(), Ordering::Relaxed);
    }

    pub fn set_level(&self, gain: f32) {
        self.level.store(gain.to_bits(), Ordering::Relaxed);
    }

    /// How far through its phrase the loop is, 0–1.
    pub fn progress(&self) -> f32 {
        self.at.load(Ordering::Relaxed) as f32 / self.clip.spans[self.part].len.max(1) as f32
    }

    /// Adds the next `left.len()` frames of the loop into `left`/`right`. For the audio
    /// thread: it never waits (a block where something else holds the mixes is skipped).
    pub fn run(&self, left: &mut [f32], right: &mut [f32]) {
        let Ok(mut guard) = self.dsp.try_lock() else { return };
        let d = &mut *guard;
        let span = &self.clip.spans[self.part];
        if span.len == 0 {
            return;
        }
        let level = f32::from_bits(self.level.load(Ordering::Relaxed));
        let gain = f32::from_bits(self.matched.load(Ordering::Relaxed));
        let want = match self.listen.load(Ordering::Relaxed) {
            0 => [1.0, 0.0, gain],
            2 => [-1.0, 1.0, 1.0],
            _ => [0.0, 1.0, gain],
        };
        // A flip is a crossfade of 5 ms.
        let step = 1.0 / (0.005 * self.clip.sample_rate as f32);
        let n = left.len().min(right.len());
        let mut done = 0;
        while done < n {
            let c = (n - done).min(MAX_BLOCK);
            for (ch, src) in self.clip.raw.iter().enumerate() {
                let mut filled = 0;
                let mut p = d.pos;
                while filled < c {
                    let k = (c - filled).min(span.len - p);
                    let piece = &src[span.start + p..span.start + p + k];
                    d.raw_a[ch][filled..filled + k].copy_from_slice(piece);
                    d.raw_b[ch][filled..filled + k].copy_from_slice(piece);
                    filled += k;
                    p = (p + k) % span.len;
                }
            }
            d.pos = (d.pos + c) % span.len;
            let [la, ra, lb, rb] = &mut d.out;
            d.a.run(&mut d.raw_a, &mut la[..c], &mut ra[..c], MIX_GAIN);
            d.b.run(&mut d.raw_b, &mut lb[..c], &mut rb[..c], MIX_GAIN);
            for i in 0..c {
                for (w, t) in d.w.iter_mut().zip(want) {
                    *w += (t - *w).clamp(-step, step);
                }
                d.lv += (level - d.lv) * 0.002;
                let [wa, wb, g] = d.w;
                left[done + i] += (la[i] * wa + lb[i] * wb * g) * d.lv;
                right[done + i] += (ra[i] * wa + rb[i] * wb * g) * d.lv;
            }
            done += c;
        }
        self.at.store(d.pos as u32, Ordering::Relaxed);
    }
}

/// One of the report's ten bands.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Band {
    pub lo_hz: f32,
    pub hi_hz: f32,
    pub before_db: f32,
    pub now_db: f32,
}

/// What a change did to a part's phrase, measured.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    pub part: String,
    /// The mic Focus is on, if it is on one.
    pub mic: Option<String>,
    /// Nothing differs between before and now.
    pub same: bool,
    /// Now's loudness against before's, dB.
    pub loudness_db: f32,
    /// The difference alone against before, dB (−120: none).
    pub difference_db: f32,
    /// The hits' first milliseconds, now against before, dB.
    pub attack_db: f32,
    /// What rings on after 150 ms, now against before, dB.
    pub tail_db: f32,
    /// How wide it sits between the speakers (sides against middle), now against before, dB.
    pub width_db: f32,
    pub bands: Vec<Band>,
    /// The biggest band changes in words: "+7 dB at 45–90 Hz".
    pub biggest: Vec<String>,
    /// "clear", "slight" or "none" (can't be heard).
    pub verdict: &'static str,
    /// Why it can't be heard (or only slightly), when that is known.
    pub reason: Option<String>,
    /// The whole of it in one line, for the screen.
    pub line: String,
}

impl Report {
    /// Writes `line` from the numbers.
    fn write_line(&mut self) {
        let mut parts = self.biggest.clone();
        if self.attack_db.abs() >= 1.0 {
            parts.push(format!("attack {} dB", signed(self.attack_db)));
        }
        if self.tail_db.abs() >= 1.0 {
            parts.push(format!("ring {} dB", signed(self.tail_db)));
        }
        if self.width_db.abs() >= 1.0 {
            parts.push(format!("{} by {} dB", if self.width_db > 0.0 { "wider" } else { "narrower" }, signed(self.width_db.abs()).trim_start_matches('+')));
        }
        if self.loudness_db.abs() >= 0.5 {
            parts.push(format!("{} dB {}", signed(self.loudness_db.abs()).trim_start_matches('+'), if self.loudness_db > 0.0 { "louder" } else { "quieter" }));
        }
        let mut line = match self.verdict {
            "clear" => "Clear",
            "slight" => "Slight",
            _ => "Can't be heard",
        }
        .to_string();
        if self.verdict != "none" && !parts.is_empty() {
            line += &format!(": {}", parts.join(", "));
        } else if self.verdict == "none" && !self.same {
            line += " (under 1.5 dB everywhere)";
        }
        if let Some(r) = &self.reason {
            line += &format!(": {r}");
        }
        self.line = line;
    }
}

/// `mix` with only `part`'s own mics heard.
pub fn only(clip: &Clip, part: usize, mix: &Mix) -> Mix {
    let mut m = *mix;
    for (i, mic) in m.mics.iter_mut().enumerate() {
        if clip.part_of(i) != part {
            mic[1] = 0.0;
        }
    }
    m
}

/// `mix` with only the one mic heard.
pub fn only_mic(mic: usize, mix: &Mix) -> Mix {
    let mut m = *mix;
    for (i, x) in m.mics.iter_mut().enumerate() {
        if i != mic {
            x[1] = 0.0;
        }
    }
    m
}

/// What to measure: the mix now, and (for a report) the mix before and what Focus is on.
#[derive(Clone)]
pub struct Job {
    pub track: u32,
    pub clip: Arc<Clip>,
    /// The mix now as the song has it (for each mic's share).
    pub mix: Mix,
    /// Focus: (before, now) as Focus plays them, its part and its mic.
    pub focus: Option<(Mix, Mix, usize, Option<usize>)>,
    /// Focus plays only the part's own mics.
    pub solo: bool,
    pub key: u64,
}

pub struct Analysis {
    pub track: u32,
    pub key: u64,
    /// Each mic's level against the whole sound of its part's phrase, dB (−120: silent).
    pub shares: [f32; MICS],
    pub report: Option<Report>,
    /// Now's gain to be as loud as before.
    pub match_gain: f32,
    /// Only the part's own mics play: the gain that brings them up to the whole kit's
    /// loudness on that phrase, so quiet mics (the room) can be heard at all. 1 otherwise.
    pub lift: f32,
}

/// A part's phrase through `mix`: left, right and each mic's energy. The loop's second pass,
/// so compressors and tails are as they are while it loops.
pub fn mix_span(clip: &Clip, part: usize, mix: &Mix) -> (Vec<f32>, Vec<f32>, Vec<f64>) {
    let span = &clip.spans[part.min(5)];
    let (mut m, _c) = mixer(clip, mix);
    let (mut l, mut r) = (vec![0.0f32; span.len], vec![0.0f32; span.len]);
    let mut raw = vec![vec![0.0f32; MAX_BLOCK]; clip.channels.len()];
    for pass in 0..2 {
        if pass == 1 {
            m.meter();
        }
        let mut i = 0;
        while i < span.len {
            let c = MAX_BLOCK.min(span.len - i);
            for (buf, src) in raw.iter_mut().zip(&clip.raw) {
                buf[..c].copy_from_slice(&src[span.start + i..span.start + i + c]);
            }
            m.run(&mut raw, &mut l[i..i + c], &mut r[i..i + c], MIX_GAIN);
            i += c;
        }
    }
    let meter = m.take_meter();
    (l, r, meter)
}

fn db10(x: f64) -> f32 {
    (10.0 * x.max(1e-12).log10()) as f32
}

fn energy(l: &[f32], r: &[f32]) -> f64 {
    l.iter().chain(r).map(|x| (*x as f64) * (*x as f64)).sum::<f64>() / (2 * l.len().max(1)) as f64
}

/// The report's band edges, Hz.
pub const EDGES: [f32; 11] = [22.0, 45.0, 90.0, 180.0, 355.0, 710.0, 1400.0, 2800.0, 5600.0, 11200.0, 20000.0];

fn bands(l: &[f32], r: &[f32], sr: f32) -> [f64; 10] {
    use rustfft::num_complex::Complex;
    let n = l.len().next_power_of_two().max(1024);
    let fft = rustfft::FftPlanner::<f32>::new().plan_fft_forward(n);
    let mut out = [0.0f64; 10];
    for ch in [l, r] {
        let mut buf: Vec<Complex<f32>> = ch.iter().map(|x| Complex::new(*x, 0.0)).collect();
        buf.resize(n, Complex::new(0.0, 0.0));
        fft.process(&mut buf);
        for (k, c) in buf.iter().enumerate().take(n / 2).skip(1) {
            let hz = k as f32 * sr / n as f32;
            if hz < EDGES[0] || hz >= EDGES[10] {
                continue;
            }
            let b = EDGES.iter().rposition(|e| hz >= *e).unwrap_or(0).min(9);
            out[b] += c.norm_sqr() as f64;
        }
    }
    out.map(|e| e / (n as f64 * l.len().max(1) as f64))
}

fn hz_words(lo: f32, hi: f32) -> String {
    let w = |h: f32| if h >= 1000.0 { format!("{}", (h / 100.0).round() / 10.0) } else { format!("{h:.0}") };
    if lo >= 1000.0 { format!("{}–{} kHz", w(lo), w(hi)) } else if hi >= 1000.0 { format!("{} Hz–{} kHz", w(lo), w(hi)) } else { format!("{}–{} Hz", w(lo), w(hi)) }
}

fn signed(db: f32) -> String {
    let r = db.round();
    if r.abs() < 10.0 && (db * 2.0).round() / 2.0 != r { format!("{:+.1}", (db * 2.0).round() / 2.0) } else { format!("{r:+.0}") }.replace('-', "−")
}

/// The energy of the hits' first milliseconds and of what rings after them.
fn attack_tail(l: &[f32], r: &[f32], hits: &[usize], sr: f32) -> (f64, f64) {
    let ms = |x: f32| (x * sr / 1000.0) as usize;
    let (mut attack, mut tail) = (0.0f64, 0.0f64);
    let sq = |a: usize, b: usize| -> f64 { (a.min(l.len())..b.min(l.len())).map(|i| (l[i] as f64).powi(2) + (r[i] as f64).powi(2)).sum() };
    for (k, &h) in hits.iter().enumerate() {
        let next = hits.get(k + 1).copied().unwrap_or(l.len());
        let end = (h + ms(40.0)).min(next).min(l.len());
        // The hit's peak, wherever the mics' distances put it.
        let peak = (h.min(end)..end).max_by(|a, b| (l[*a].abs() + r[*a].abs()).total_cmp(&(l[*b].abs() + r[*b].abs()))).unwrap_or(h);
        attack += sq(peak.saturating_sub(ms(2.0)), peak + ms(3.0));
        if next > h + ms(250.0) {
            tail += sq(h + ms(150.0), next);
        }
    }
    (attack, tail)
}

/// Before against now over a part's phrase. `mic` is the mic Focus is on; `share` its level
/// against the rest of the phrase's sound (dB).
pub fn report(clip: &Clip, part: usize, mic: Option<usize>, before: &Mix, now: &Mix, share: Option<f32>) -> (Report, f32) {
    let part = part.min(5);
    let sr = clip.sample_rate as f32;
    let (la, ra, _) = mix_span(clip, part, before);
    let (lb, rb, _) = mix_span(clip, part, now);
    let (ea, eb) = (energy(&la, &ra), energy(&lb, &rb));
    let ld: Vec<f32> = la.iter().zip(&lb).map(|(a, b)| b - a).collect();
    let rd: Vec<f32> = ra.iter().zip(&rb).map(|(a, b)| b - a).collect();
    let ed = energy(&ld, &rd);
    let silent = ea < 1e-11 && eb < 1e-11;
    let loudness_db = if silent { 0.0 } else { db10(eb) - db10(ea) };
    let difference_db = if ed <= ea * 1e-12 || silent { -120.0 } else { (db10(ed) - db10(ea)).clamp(-120.0, 60.0) };
    let (ba, bb) = (bands(&la, &ra, sr), bands(&lb, &rb, sr));
    let top = ba.iter().chain(&bb).fold(0.0f64, |m, e| m.max(*e));
    let hits = &clip.spans[part].hits;
    let (aa, ta) = attack_tail(&la, &ra, hits, sr);
    let (ab, tb) = attack_tail(&lb, &rb, hits, sr);
    // A band or a tail far under the rest is not heard, whatever it does.
    let heard = |a: f64, b: f64, of: f64| a.max(b) > of * 1e-3;
    let rel = |a: f64, b: f64| (db10(b) - db10(a)).clamp(-60.0, 60.0);
    let attack_db = if heard(aa, ab, aa.max(ab)) && !silent { rel(aa, ab) } else { 0.0 };
    let whole = (ea.max(eb)) * 2.0 * la.len() as f64;
    let tail_db = if heard(ta, tb, whole * 0.01) && !silent { rel(ta, tb) } else { 0.0 };
    // Sides against middle: the stereo picture, which no band shows.
    let wide = |l: &[f32], r: &[f32]| {
        let (mut m, mut sd) = (0.0f64, 0.0f64);
        for (a, b) in l.iter().zip(r) {
            m += ((a + b) as f64).powi(2);
            sd += ((a - b) as f64).powi(2);
        }
        (m, sd)
    };
    let ((ma, sa), (mb, sb)) = (wide(&la, &ra), wide(&lb, &rb));
    let width_db = if silent || ma <= 0.0 || mb <= 0.0 || sa.max(sb) < ma.max(mb) * 1e-3 { 0.0 } else { (db10(sb / mb) - db10(sa / ma)).clamp(-30.0, 30.0) };
    let band_list: Vec<Band> = (0..10).map(|i| Band { lo_hz: EDGES[i], hi_hz: EDGES[i + 1], before_db: db10(ba[i]).max(-120.0), now_db: db10(bb[i]).max(-120.0) }).collect();
    let mut moved: Vec<(usize, f32)> = (0..10).filter(|i| heard(ba[*i], bb[*i], top) && !silent).map(|i| (i, rel(ba[i], bb[i]))).collect();
    moved.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
    let biggest: Vec<String> = moved.iter().take(3).filter(|(_, d)| d.abs() >= 0.5).map(|(i, d)| format!("{} dB at {}", signed(*d), hz_words(EDGES[*i], EDGES[i + 1]))).collect();
    let most = moved.first().map_or(0.0, |m| m.1.abs()).max(loudness_db.abs()).max(attack_db.abs()).max(tail_db.abs()).max(width_db.abs());
    let same = before == now || difference_db <= -110.0;
    let verdict = if same || most < SLIGHT_DB { "none" } else if most < CLEAR_DB { "slight" } else { "clear" };
    let name = PARTS[part];
    let mic_name = mic.and_then(|i| clip.channels.get(i)).cloned();
    let reason = if same && before == now {
        Some("nothing has changed since Before".to_string())
    } else if verdict == "clear" {
        None
    } else {
        let level = |p: usize| now.parts[p][0];
        let mine = mic.map(|i| clip.part_of(i)).unwrap_or(part);
        let quiet = mic.is_some_and(|i| clip.raw.get(i).is_none_or(|c| {
            let s = &clip.spans[part];
            c[s.start..s.start + s.len].iter().all(|x| x.abs() < 1e-5)
        }));
        if quiet {
            Some(format!("this mic picks up nothing of the {}", name.to_lowercase()))
        } else if mic.is_some_and(|i| now.mics[i][1] < 0.5) {
            Some("this mic is switched off".to_string())
        } else if level(mine) <= -12.0 {
            Some(format!("the {} part is at {} dB", PARTS[mine], signed(level(mine))))
        } else if let Some(s) = share.filter(|s| *s < FAINT_DB) {
            Some(if mine >= 4 { format!("this mic is {:.0} dB under the rest of the kit", -s) } else { format!("this mic is {:.0} dB under the rest of the {} sound", -s, name.to_lowercase()) })
        } else if same {
            Some("before and now come out the same".to_string())
        } else {
            None
        }
    };
    let match_gain = if silent || eb < 1e-11 { 1.0 } else { ((ea / eb).sqrt() as f32).clamp(0.05, 20.0) };
    let mut rep = Report { part: name.to_string(), mic: mic_name, same, loudness_db, difference_db, attack_db, tail_db, width_db, bands: band_list, biggest, verdict, reason, line: String::new() };
    rep.write_line();
    (rep, match_gain)
}

/// Each mic's level against the whole sound of its part's phrase, dB.
pub fn shares(clip: &Clip, mix: &Mix) -> [f32; MICS] {
    let mut out = [-120.0f32; MICS];
    for p in 0..5 {
        let (_, _, meter) = mix_span(clip, p, mix);
        let total: f64 = meter.iter().sum();
        for (i, e) in meter.iter().enumerate().take(MICS) {
            let mine = clip.part_of(i);
            if (mine == p || (p == 4 && mine == 5)) && total > 0.0 {
                out[i] = (db10(*e) - db10(total)).clamp(-120.0, 0.0);
            }
        }
    }
    out
}

pub fn analyse(job: &Job) -> Analysis {
    let shares = shares(&job.clip, &job.mix);
    let (report, match_gain) = match &job.focus {
        Some((before, now, part, mic)) => {
            let (mut r, g) = report(&job.clip, *part, *mic, before, now, mic.map(|i| shares[i.min(MICS - 1)]));
            // Not clear as it plays: is it the other mics covering it?
            if r.verdict != "clear" && !r.same && !job.solo && r.reason.as_deref().is_none_or(|x| x.contains("dB under")) {
                let clear = |a: Mix, b: Mix| (a != *before || b != *now) && report(&job.clip, *part, *mic, &a, &b, None).0.verdict == "clear";
                if clear(only(&job.clip, *part, before), only(&job.clip, *part, now)) {
                    r.reason = Some(format!("the kit's other mics cover it (it is clear with only the {} mics)", PARTS[(*part).min(5)].to_lowercase()));
                    r.write_line();
                } else if let Some(i) = mic.filter(|i| clear(only_mic(*i, before), only_mic(*i, now))) {
                    r.reason = Some(format!("the other mics cover it (it is clear with only this mic{})", share_words(shares[i.min(MICS - 1)])));
                    r.write_line();
                }
            }
            (Some(r), g)
        }
        None => (None, 1.0),
    };
    let lift = match &job.focus {
        Some((before, _, part, _)) if job.solo => {
            let (l, r, _) = mix_span(&job.clip, *part, &job.mix);
            let (sl, sr, _) = mix_span(&job.clip, *part, before);
            let (whole, own) = (energy(&l, &r), energy(&sl, &sr));
            if own > 1e-11 { ((whole / own).sqrt() as f32).clamp(1.0, 100.0) } else { 1.0 }
        }
        _ => 1.0,
    };
    Analysis { track: job.track, key: job.key, shares, report, match_gain, lift }
}

fn share_words(share: f32) -> String {
    if share < FAINT_DB { format!(", which is {:.0} dB under the rest", -share) } else { String::new() }
}

/// A kit's clip being made, made, or not.
pub enum Slot {
    Making(u64),
    Ready(u64, Arc<Clip>),
    Failed(u64, String),
}

impl Slot {
    pub fn key(&self) -> u64 {
        match self {
            Slot::Making(k) | Slot::Ready(k, _) | Slot::Failed(k, _) => *k,
        }
    }
}

/// A finished clip render: the track, its key, and the clip (or why not).
pub type Made = (u32, u64, Result<Clip, String>);

/// Starts rendering a kit's focus clip in the background; the result goes to `done`.
pub fn make(track: u32, key: u64, kit: PathBuf, sample_rate: u32, ph: Phrases, done: std::sync::mpsc::Sender<Made>) {
    let spawned = std::thread::Builder::new().name("focus-clip".into()).spawn(move || {
        // SAFETY: lowering this thread's own priority; it must never hold up the audio.
        unsafe {
            libc::setpriority(libc::PRIO_PROCESS, libc::gettid() as libc::id_t, 15);
        }
        let t0 = std::time::Instant::now();
        let folder = kit.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let found = aquafire_studio_plugins::kit::kits_in(&folder).into_iter().find(|k| k.file == kit).map(Ok).unwrap_or_else(|| aquafire_studio_plugins::read_kit(&kit, None));
        let r = found.and_then(|k| Clip::render(&k, sample_rate, &ph));
        if r.is_ok() {
            log::info!("focus clip made in {:.1} s", t0.elapsed().as_secs_f64());
        }
        let _ = done.send((track, key, r));
    });
    if let Err(e) = spawned {
        log::warn!("focus clip: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clip of synthetic hits: a decaying tone on the mics of each part's phrase.
    pub(crate) fn clip() -> Clip {
        let sr = 48_000u32;
        let channels: Vec<String> = ["AmbLeft", "AmbRight", "OHLeft", "OHRight", "OHCenter", "Hihat", "Ride", "SnareTop", "SnareBottom", "Tom1", "Tom2", "FTom1", "FTom2", "KDrumInside", "KDrumOutside", "KDrumDirect"].map(String::from).to_vec();
        let len = sr as usize * 2;
        let mut raw = vec![vec![0.0f32; len * 5]; channels.len()];
        let mut spans: [Span; 6] = Default::default();
        for p in 0..5 {
            let hits: Vec<usize> = (0..4).map(|k| k * sr as usize / 2).collect();
            for (ch, name) in channels.iter().enumerate() {
                let mine = mic_part(name);
                // Its own mics loud, the overheads and rooms a little of everything, the rest
                // a trace. The direct kick carries the kick; the inside mic nearly nothing.
                let g = match (mine == p, mine) {
                    _ if name == "KDrumDirect" => if p == 0 { 0.9 } else { 0.0 },
                    _ if name.starts_with("KDrum") => if p == 0 { 0.0005 } else { 0.0 },
                    (true, _) => 0.5,
                    (false, 4 | 5) => 0.12,
                    _ => 0.004,
                };
                let hz = [70.0, 220.0, 130.0, 6000.0, 900.0][p] * (1.0 + ch as f32 * 0.013);
                for &h in &hits {
                    for i in 0..(sr as usize / 3) {
                        let t = i as f32 / sr as f32;
                        let click = if i < 96 { (1.0 - i as f32 / 96.0) * if i % 2 == 0 { 0.6 } else { -0.6 } } else { 0.0 };
                        raw[ch][p * len + h + i] += g * ((-t * 14.0).exp() * (std::f32::consts::TAU * hz * t).sin() + click * (-t * 400.0).exp());
                    }
                }
            }
            spans[p] = Span { start: p * len, len, hits };
        }
        spans[5] = spans[4].clone();
        Clip { sample_rate: sr, channels, raw, spans }
    }

    fn run(play: &Play, frames: usize, block: usize) -> (Vec<f32>, Vec<f32>) {
        let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
        let mut i = 0;
        while i < frames {
            let c = block.min(frames - i);
            play.run(&mut l[i..i + c], &mut r[i..i + c]);
            i += c;
        }
        (l, r)
    }

    fn peak_db(x: &[f32]) -> f32 {
        20.0 * x.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-9).log10()
    }

    #[test]
    fn the_same_mix_twice_leaves_no_difference() {
        let c = Arc::new(clip());
        let mut m = Mix::default();
        m.mics[7][4] = 2.0;
        m.parts[1] = [3.0, 2.0, -1.0, 4.0];
        let play = Play::new(c, 1, &m, &m, 1.0);
        play.listen(Listen::Now);
        let (now, _) = run(&play, 48_000, 512);
        assert!(peak_db(&now) > -40.0, "the loop plays: {}", peak_db(&now));
        play.listen(Listen::Difference);
        let (d, _) = run(&play, 96_000, 512);
        assert!(peak_db(&d[4_800..]) < -90.0, "the difference of a mix with itself is silence: {} dB", peak_db(&d[4_800..]));
    }

    #[test]
    fn flipping_between_before_and_now_does_not_click() {
        let c = Arc::new(clip());
        let mut now = Mix::default();
        now.parts[1][0] = 6.0;
        let play = Play::new(c, 1, &Mix::default(), &now, 1.0);
        let (mut l, _) = run(&play, 30_000, 256);
        play.listen(Listen::Before);
        l.extend(run(&play, 30_000, 256).0);
        play.listen(Listen::Now);
        l.extend(run(&play, 30_000, 256).0);
        // Away from the hits themselves, no sample jumps: a click would.
        let hop = l.windows(2).enumerate().filter(|(i, _)| (29_900..30_400).contains(i) || (59_900..60_400).contains(i)).map(|(_, w)| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        let usual = l.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(hop < usual * 0.5, "a flip steps {hop}, the loudest hit {usual}");
    }

    #[test]
    fn matching_plays_now_as_loud_as_before() {
        let c = Arc::new(clip());
        let mut now = Mix::default();
        now.parts[1][0] = 9.0;
        let (rep, gain) = report(&c, 1, None, &Mix::default(), &now, None);
        assert!(rep.loudness_db > 3.0, "{rep:?}");
        assert!((20.0 * gain.log10() + rep.loudness_db).abs() < 0.1, "gain {gain} for {} dB", rep.loudness_db);
    }

    #[test]
    fn the_report_names_the_band_that_moved() {
        let c = clip();
        let mut now = Mix::default();
        // The cymbals' high shelf, up 9 dB.
        now.parts[3][3] = 9.0;
        let (rep, _) = report(&c, 3, None, &Mix::default(), &now, None);
        assert_eq!(rep.verdict, "clear", "{}", rep.line);
        assert!(rep.biggest[0].contains("kHz"), "{:?}", rep.biggest);
        // Nothing changed: said so.
        let (rep, _) = report(&c, 3, None, &now, &now, None);
        assert_eq!((rep.verdict, rep.same), ("none", true));
        assert!(rep.line.contains("nothing has changed"), "{}", rep.line);
    }

    #[test]
    fn a_mic_that_carries_nothing_is_said_to_be_unheard() {
        let c = clip();
        let base = Mix::default();
        let sh = shares(&c, &base);
        // The inside kick mic is far under the direct kick sample.
        assert!(sh[13] < -40.0, "inside kick share {}", sh[13]);
        assert!(sh[15] > -6.0, "direct kick share {}", sh[15]);
        let mut now = base;
        now.mics[13][4] = 3.0;
        now.mics[13][5] = 1.0;
        let (rep, _) = report(&c, 0, Some(13), &base, &now, Some(sh[13]));
        assert_eq!(rep.verdict, "none", "{}", rep.line);
        assert!(rep.reason.as_deref().is_some_and(|r| r.contains("under the rest of the kick")), "{}", rep.line);
        // A part turned far down says so.
        let mut low = base;
        low.parts[5][0] = -20.0;
        let mut now = low;
        now.bus[4] = 3.0;
        let (rep, _) = report(&c, 5, None, &low, &now, None);
        if rep.verdict != "clear" {
            assert!(rep.reason.as_deref().is_some_and(|r| r.contains("Room part is at −20 dB")), "{}", rep.line);
        }
    }

    #[test]
    fn phrases_use_the_notes_the_song_plays() {
        let kit = Kit { name: "k".into(), file: "/k.xml".into(), midimap: None, channels: vec![], map: vec![(35, "KDrumL".into()), (36, "KDrumStem".into()), (38, "Snare".into()), (42, "HihatClosed".into()), (46, "HihatOpen".into()), (49, "CrashL".into())], spares: vec![] };
        let ph = phrases(&kit, &|n| if n == 36 { 400 } else { 0 }, 48_000);
        assert_eq!(ph.takes.len(), 5);
        // The kick phrase is the kick the song plays, four times.
        let kicks: Vec<u8> = ph.notes.iter().filter(|n| (n.0 as usize) < ph.takes[0].1).map(|n| n.1).collect();
        assert_eq!(kicks, vec![36; 4]);
        assert!(ph.notes.iter().any(|n| n.1 == 42) && !ph.notes.iter().any(|n| n.1 == 46), "the closed hat when the song plays neither");
        assert!(ph.notes.windows(2).all(|w| w[0].0 <= w[1].0), "in frame order");
        // Cut out of a render, each part has its phrase and the loop ends in silence.
        let rendered = vec![vec![0.5f32; ph.frames]; 2];
        let c = Clip::from_raw(48_000, vec!["Snare".into(), "OHLeft".into()], &rendered, &ph);
        assert_eq!(c.spans[4], c.spans[5]);
        assert_eq!(c.raw[0].len(), ph.takes.iter().map(|t| t.1).sum::<usize>());
        let s = &c.spans[1];
        assert_eq!(c.raw[0][s.start + s.len - 1], 0.0);
        assert_eq!(c.raw[0][s.start + s.len / 2], 0.5);
    }
}

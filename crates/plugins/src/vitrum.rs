//! Vitrum: a synth of singing glass, made here rather than hosted.
//!
//! The sound is a stack of slightly detuned voices, each a closed-vessel (odd-harmonic)
//! series, six to the left and six others to the right. Nothing is modulated from outside:
//! the swell on a held note is the stacked voices beating against each other, which is why
//! every harmonic swells at its own rate (the detune in Hz grows with the harmonic number).
//! On top of that each voice wanders a little in pitch and in level.
//!
//! Signal flow, per note:
//!
//! ```text
//! 12 stacked voices (6 left, 6 right), each one wavetable of the note's partials
//!   pitch = note · 2^(cents/1200) · (1 + slow drift),  cents = spread · 20·Beating ± 2 ± 4·Width
//!   level = 1 + 0.3·Motion depth · slow wander at Motion rate
//! → sum / √6 → level set from the partials → Warmth (tanh with a small bias, per note)
//! → attack / release (sin², cos²) · velocity
//! ```
//!
//! then for all notes together: width (mid/side) → pan → Tube → Tape → Reverb → level.
//!
//! The partials of a note at `f` Hz are `k = 1..23` while `k·f < 11 kHz`: odd ones at
//! `k^-tilt`, even ones at `0.12 · Richness` of that, `tilt = 2.2 − 1.5·Richness + 0.3·Damping`,
//! each rounded off above `9000 − 5500·Warmth` Hz. Body, Brilliance and Smoothness reshape
//! that on top and do nothing at their defaults.
//!
//! The knobs at their defaults are the reference sound this was built from; `reference()`
//! in the tests holds it there.

use crate::{Event, Instrument};
use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// A knob: what a song keeps for it, its name, the section it is drawn in, where it starts.
/// Every knob is 0–1.
pub struct Def {
    pub id: &'static str,
    pub name: &'static str,
    pub group: &'static str,
    pub default: f32,
}

const RICHNESS: usize = 0;
const DAMPING: usize = 1;
const BODY: usize = 2;
const BRILLIANCE: usize = 3;
const SMOOTH: usize = 4;
const BEATING: usize = 5;
const RATE: usize = 6;
const DEPTH: usize = 7;
const DRIFT: usize = 8;
const WARMTH: usize = 9;
const TUBE: usize = 10;
const TAPE: usize = 11;
const WIDTH: usize = 12;
const REVERB: usize = 13;
const ATTACK: usize = 14;
const RELEASE: usize = 15;
const LEVEL: usize = 16;
const PAN: usize = 17;
const N: usize = 18;

/// Motion rate in Hz for a knob position, and back.
fn rate_hz(x: f32) -> f32 {
    0.2 * 40f32.powf(x)
}
/// Attack in seconds for a knob position.
fn attack_s(x: f32) -> f32 {
    0.002 * 1000f32.powf(x)
}
/// Release in seconds for a knob position.
fn release_s(x: f32) -> f32 {
    0.01 * 500f32.powf(x)
}

/// The knobs, in the order they are drawn. The defaults are the reference sound: rate 2.2 Hz,
/// attack 0.18 s, release 0.5 s.
pub fn defs() -> [Def; N] {
    let d = |id, name, group, default| Def { id, name, group, default };
    [
        d("richness", "Richness", "Glass", 0.55),
        d("damping", "Damping", "Glass", 0.40),
        d("body", "Body", "Glass", 0.5),
        d("brilliance", "Brilliance", "Glass", 0.5),
        d("smoothness", "Smoothness", "Glass", 0.0),
        d("beating", "Beating", "Motion", 0.40),
        d("motion.rate", "Rate", "Motion", (2.2f32 / 0.2).ln() / 40f32.ln()),
        d("motion.depth", "Depth", "Motion", 0.40),
        d("drift", "Drift", "Motion", 0.50),
        d("warmth", "Warmth", "Analog", 0.35),
        d("tube", "Tube", "Analog", 0.0),
        d("tape", "Tape", "Analog", 0.0),
        d("width", "Width", "Space", 0.90),
        d("reverb", "Reverb", "Space", 0.0),
        d("attack", "Attack", "Play", (0.18f32 / 0.002).ln() / 1000f32.ln()),
        d("release", "Release", "Play", (0.5f32 / 0.01).ln() / 500f32.ln()),
        d("level", "Level", "Play", 0.5),
        d("pan", "Pan", "Play", 0.5),
    ]
}

/// The sounds it comes with: a name, the folder it is listed under, and the knobs it moves
/// from their defaults.
pub fn presets() -> Vec<(&'static str, &'static str, Vec<(&'static str, f32)>)> {
    let t = |s: f32, lo: f32, span: f32| (s / lo).ln() / span.ln();
    vec![
        // The reference sound: every knob where it starts. Kept as it is.
        ("Tortuga", "Singing Glass", vec![]),
        ("Velvet Glass", "Singing Glass", vec![("smoothness", 0.35), ("body", 0.65), ("tube", 0.35), ("tape", 0.40), ("width", 1.0), ("reverb", 0.15)]),
        ("Tight Glass", "Singing Glass", vec![("beating", 0.25), ("width", 0.0), ("attack", t(0.01, 0.002, 1000.0)), ("release", t(0.12, 0.01, 500.0)), ("pan", 0.15)]),
        ("Still Glass", "Singing Glass", vec![("beating", 0.15), ("motion.depth", 0.15), ("drift", 0.25), ("smoothness", 0.2)]),
    ]
}

const STACK: usize = 6;
const OSCS: usize = STACK * 2;
const TABLE: usize = 1024;
const VOICES: usize = 16;
/// What the reference divides a note by: four times the spread of its rectified signal,
/// which for this many partials is 0.603 of its RMS.
const HEADROOM: f32 = 4.0 * 0.603;

fn hz(note: u8) -> f32 {
    440.0 * 2f32.powf((note as f32 - 69.0) / 12.0)
}

/// A small generator, so a render is the same every time.
#[derive(Clone)]
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 40) as f32) / (1u64 << 24) as f32
    }
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next()
    }
}

/// The partials of a note: amplitude by harmonic number (index 0 is the fundamental).
fn partials(f0: f32, p: &[f32; 6]) -> Vec<f32> {
    let (rich, damp, body, brill, smooth, warmth) = (p[0], p[1], p[2], p[3], p[4], p[5]);
    let tilt = 2.2 - 1.5 * rich + 0.3 * damp;
    let mut out = Vec::new();
    let mut k = 1usize;
    while (k as f32) * f0 < 11000.0 && k <= 23 {
        let kf = k as f32;
        let mut a = if k % 2 == 1 { kf.powf(-tilt) } else { 0.12 * rich * kf.powf(-tilt) };
        a /= (1.0 + (kf * f0 / (9000.0 - 5500.0 * warmth)).powi(4)).sqrt();
        // The three below are neutral where they start.
        a *= 10f32.powf(12.0 * (body - 0.5) / kf / 20.0);
        a *= kf.powf(1.6 * (brill - 0.5));
        if smooth > 0.0 {
            a /= (1.0 + (kf * f0 / (20000.0 * 0.125f32.powf(smooth))).powi(4)).sqrt();
        }
        out.push(a);
        k += 1;
    }
    out
}

/// Every note's waveforms for one setting of the partials: twelve per note (each stacked
/// voice has its own phases), one cycle each, and the note's level.
struct Bank {
    tables: Vec<f32>,
    norm: [f32; 128],
}

impl Bank {
    fn build(p: &[f32; 6]) -> Bank {
        // The phases belong to the stacked voice, not the note, so a note sounds the same
        // each time it is played and a chord's notes do not share a shape.
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let phases: Vec<f32> = (0..OSCS * 23).map(|_| rng.range(0.0, TAU)).collect();
        let mut tables = vec![0.0f32; 128 * OSCS * (TABLE + 1)];
        let mut norm = [0.0f32; 128];
        for note in 0..128usize {
            let amps = partials(hz(note as u8), p);
            let power: f32 = amps.iter().map(|a| a * a).sum::<f32>() / 2.0;
            norm[note] = 1.0 / (HEADROOM * power.sqrt() + 1e-9);
            for osc in 0..OSCS {
                let t = &mut tables[(note * OSCS + osc) * (TABLE + 1)..][..TABLE + 1];
                for (k, a) in amps.iter().enumerate() {
                    // sin(k·x + phase) by turning a unit vector one step per sample.
                    let step = std::f64::consts::TAU * (k + 1) as f64 / TABLE as f64;
                    let (ds, dc) = step.sin_cos();
                    let (mut s, mut c) = (phases[osc * 23 + k] as f64).sin_cos();
                    for x in t.iter_mut().take(TABLE) {
                        *x += *a * s as f32;
                        (s, c) = (s * dc + c * ds, c * dc - s * ds);
                    }
                }
                t[TABLE] = t[0];
            }
        }
        Bank { tables, norm }
    }

    fn table(&self, note: u8, osc: usize) -> &[f32] {
        &self.tables[(note as usize * OSCS + osc) * (TABLE + 1)..][..TABLE + 1]
    }
}

/// A smooth wander of about unit size: four slow sines at unrelated rates.
#[derive(Clone, Copy, Default)]
struct Wander {
    phase: [f32; 4],
    mul: [f32; 4],
}

impl Wander {
    fn new(rng: &mut Rng) -> Wander {
        let mut w = Wander::default();
        for i in 0..4 {
            w.mul[i] = rng.range(0.4, 1.9);
            w.phase[i] = rng.range(0.0, TAU);
        }
        w
    }

    /// Its value now, then `dt` seconds on at `rate` Hz.
    fn step(&mut self, rate: f32, dt: f32) -> f32 {
        let mut y = 0.0;
        for i in 0..4 {
            y += self.phase[i].sin() / (i + 1) as f32;
            self.phase[i] = (self.phase[i] + TAU * rate * self.mul[i] * dt) % TAU;
        }
        y / 1.6
    }
}

#[derive(Clone, Copy, Default)]
struct Osc {
    phase: f32,
    /// Its own ±2 cents.
    cents: f32,
    drift: Wander,
    swell: Wander,
    inc: f32,
    inc_step: f32,
    gain: f32,
    gain_step: f32,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Stage {
    #[default]
    Off,
    Down,
    /// Key up, pedal down.
    Held,
    Release,
}

#[derive(Clone, Copy, Default)]
struct Voice {
    stage: Stage,
    note: u8,
    vel: f32,
    age: u64,
    /// How far through the attack (0–1) and the release (0–1).
    attack: f32,
    release: f32,
    /// Samples to the next control step.
    wait: u32,
    oscs: [Osc; OSCS],
}

/// One pole low-pass.
#[derive(Clone, Copy, Default)]
struct Lp(f32);
impl Lp {
    fn run(&mut self, x: f32, k: f32) -> f32 {
        self.0 += k * (x - self.0) + 1e-20;
        self.0
    }
}

fn pole(hz: f32, sr: f32) -> f32 {
    1.0 - (-TAU * hz / sr).exp()
}

/// A feedback delay network: eight lines, each fed back through a mix of all of them.
struct Reverb {
    lines: Vec<Vec<f32>>,
    at: [usize; 8],
    gain: [f32; 8],
    damp: [Lp; 8],
    pre: Vec<[f32; 2]>,
    pre_at: usize,
    k: f32,
}

impl Reverb {
    fn new(sr: f32) -> Reverb {
        let ms = [31.7, 37.1, 41.9, 47.3, 53.9, 61.3, 71.9, 83.3];
        let lines: Vec<Vec<f32>> = ms.iter().map(|m| vec![0.0; ((m * sr / 1000.0) as usize) | 1]).collect();
        let mut gain = [0.0; 8];
        for (g, l) in gain.iter_mut().zip(&lines) {
            // 60 dB down in 3.2 s.
            *g = 10f32.powf(-3.0 * l.len() as f32 / sr / 3.2);
        }
        Reverb { lines, at: [0; 8], gain, damp: [Lp::default(); 8], pre: vec![[0.0; 2]; (0.012 * sr) as usize + 1], pre_at: 0, k: pole(5200.0, sr) }
    }

    fn run(&mut self, l: f32, r: f32) -> (f32, f32) {
        let [pl, pr] = std::mem::replace(&mut self.pre[self.pre_at], [l, r]);
        self.pre_at = (self.pre_at + 1) % self.pre.len();
        let mut out = [0.0f32; 8];
        let mut sum = 0.0;
        for i in 0..8 {
            out[i] = self.lines[i][self.at[i]];
            sum += out[i];
        }
        let sum = sum * 0.25;
        for i in 0..8 {
            let fed = self.damp[i].run((out[i] - sum) * self.gain[i], self.k);
            self.lines[i][self.at[i]] = fed + if i % 2 == 0 { pl } else { pr };
            self.at[i] = (self.at[i] + 1) % self.lines[i].len();
        }
        ((out[0] - out[2] + out[4] - out[6]) * 0.35, (out[1] - out[3] + out[5] - out[7]) * 0.35)
    }
}

/// What the worker and the instrument share: the partial settings wanted, and the waveforms
/// made for them. Nothing is allocated or freed on the audio side.
struct Shared {
    want: [AtomicU32; 6],
    generation: AtomicU64,
    ready: Mutex<Option<Box<Bank>>>,
    used: Mutex<Option<Box<Bank>>>,
    alive: AtomicBool,
}

pub struct Vitrum {
    sr: f32,
    p: [f32; N],
    /// The knobs that glide: width, pan, tube, tape, reverb, level.
    glide: [f32; 6],
    bank: Box<Bank>,
    shared: Arc<Shared>,
    /// A bounce: waveforms are remade on the spot.
    offline: bool,
    voices: [Voice; VOICES],
    clock: u64,
    rng: Rng,
    pedal: bool,
    bend: f32,
    /// Samples per control step.
    step: u32,
    tube_lp: [Lp; 2],
    tape_lp: [[Lp; 3]; 2],
    tape_line: Vec<[f32; 2]>,
    tape_at: usize,
    wow: [f32; 2],
    dc: [Lp; 2],
    reverb: Reverb,
}

const SPECTRAL: [usize; 6] = [RICHNESS, DAMPING, BODY, BRILLIANCE, SMOOTH, WARMTH];
const GLIDE: [usize; 6] = [WIDTH, PAN, TUBE, TAPE, REVERB, LEVEL];

impl Vitrum {
    /// The synth on `values` (one per knob, in [`defs`] order).
    pub fn new(values: &[f32], sample_rate: u32, offline: bool) -> Vitrum {
        let mut p = [0.0; N];
        for (i, d) in defs().iter().enumerate() {
            p[i] = values.get(i).copied().unwrap_or(d.default).clamp(0.0, 1.0);
        }
        let spectral = SPECTRAL.map(|i| p[i]);
        let shared = Arc::new(Shared {
            want: spectral.map(|x| AtomicU32::new(x.to_bits())),
            generation: AtomicU64::new(0),
            ready: Mutex::new(None),
            used: Mutex::new(None),
            alive: AtomicBool::new(true),
        });
        if !offline {
            let sh = shared.clone();
            let _ = std::thread::Builder::new().name("vitrum".into()).spawn(move || {
                let mut built = 0;
                while sh.alive.load(Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(12));
                    if let Ok(mut u) = sh.used.lock() {
                        u.take();
                    }
                    let g = sh.generation.load(Ordering::Acquire);
                    if g != built {
                        let bank = Box::new(Bank::build(&std::array::from_fn(|i| f32::from_bits(sh.want[i].load(Ordering::Relaxed)))));
                        built = g;
                        if let Ok(mut r) = sh.ready.lock() {
                            *r = Some(bank);
                        }
                    }
                }
            });
        }
        let sr = sample_rate as f32;
        Vitrum {
            sr,
            p,
            glide: GLIDE.map(|i| p[i]),
            bank: Box::new(Bank::build(&spectral)),
            shared,
            offline,
            voices: [Voice::default(); VOICES],
            clock: 0,
            rng: Rng(0x2545_f491_4f6c_dd1d),
            pedal: false,
            bend: 1.0,
            step: ((sample_rate as f32 / 1378.0).round() as u32).max(1),
            tube_lp: Default::default(),
            tape_lp: Default::default(),
            tape_line: vec![[0.0; 2]; 1 << 12],
            tape_at: 0,
            wow: [0.0, 1.3],
            dc: Default::default(),
            reverb: Reverb::new(sr),
        }
    }

    fn note_on(&mut self, note: u8, vel: u8) {
        // A free voice, else the same note sounding, else the oldest one let go, else the oldest.
        let pick = (0..VOICES)
            .find(|&i| self.voices[i].stage == Stage::Off)
            .or_else(|| (0..VOICES).filter(|&i| self.voices[i].stage == Stage::Release).min_by_key(|&i| self.voices[i].age))
            .or_else(|| (0..VOICES).min_by_key(|&i| self.voices[i].age))
            .unwrap_or(0);
        let v = &mut self.voices[pick];
        *v = Voice { stage: Stage::Down, note, vel: vel as f32 / 127.0, age: self.clock, ..Voice::default() };
        for o in &mut v.oscs {
            o.phase = self.rng.next();
            o.cents = self.rng.range(-2.0, 2.0);
            o.drift = Wander::new(&mut self.rng);
            o.swell = Wander::new(&mut self.rng);
            o.inc = f32::NAN;
        }
    }

    fn note_off(&mut self, note: u8) {
        for v in &mut self.voices {
            if v.note == note && v.stage == Stage::Down {
                v.stage = if self.pedal { Stage::Held } else { Stage::Release };
            }
        }
    }

    fn event(&mut self, d: [u8; 3]) {
        match (d[0] & 0xf0, d[1], d[2]) {
            (0x90, n, v) if v > 0 => self.note_on(n & 0x7f, v),
            (0x90, n, _) | (0x80, n, _) => self.note_off(n & 0x7f),
            (0xb0, 64, v) => {
                self.pedal = v >= 64;
                if !self.pedal {
                    self.voices.iter_mut().filter(|v| v.stage == Stage::Held).for_each(|v| v.stage = Stage::Release);
                }
            }
            (0xb0, 120 | 123, _) => self.voices.iter_mut().filter(|v| v.stage != Stage::Off).for_each(|v| v.stage = Stage::Release),
            // Two semitones either way.
            (0xe0, lo, hi) => self.bend = 2f32.powf((((hi as i32) << 7 | lo as i32) - 8192) as f32 / 8192.0 * 2.0 / 12.0),
            _ => {}
        }
    }

    /// `left`/`right` filled with the notes sounding, no events inside.
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let sr = self.sr;
        let p = self.p;
        let dt = self.step as f32 / sr;
        let (rate, depth, drift, beating, width, warmth) = (rate_hz(p[RATE]), p[DEPTH], p[DRIFT], p[BEATING], p[WIDTH], p[WARMTH]);
        let attack = 1.0 / (attack_s(p[ATTACK]) * sr).max(8.0);
        let release = 1.0 / (release_s(p[RELEASE]) * sr).max(8.0);
        let drive = 1.0 + 3.0 * warmth;
        let bias = 0.08 * warmth;
        let rest = bias.tanh() / drive;
        left.fill(0.0);
        right.fill(0.0);
        for v in &mut self.voices {
            if v.stage == Stage::Off {
                continue;
            }
            let f0 = hz(v.note) * self.bend / sr;
            let norm = self.bank.norm[v.note as usize] / (STACK as f32).sqrt();
            for i in 0..left.len() {
                if v.wait == 0 {
                    v.wait = self.step;
                    for (j, o) in v.oscs.iter_mut().enumerate() {
                        let side = if j < STACK { -1.0 } else { 1.0 };
                        let spread = (j % STACK) as f32 / (STACK - 1) as f32 * 2.0 - 1.0;
                        let cents = spread * 20.0 * beating + o.cents + side * 4.0 * width;
                        let inc = f0 * 2f32.powf(cents / 1200.0) * (1.0 + drift * 6.0 / 1731.0 * o.drift.step(0.35, dt));
                        let gain = 1.0 + 0.3 * depth * o.swell.step(rate, dt);
                        if o.inc.is_nan() {
                            (o.inc, o.gain) = (inc, gain);
                        }
                        o.inc_step = (inc - o.inc) / self.step as f32;
                        o.gain_step = (gain - o.gain) / self.step as f32;
                    }
                }
                v.wait -= 1;
                let mut out = [0.0f32; 2];
                for (j, o) in v.oscs.iter_mut().enumerate() {
                    let t = self.bank.table(v.note, j);
                    let x = o.phase * TABLE as f32;
                    let at = (x as usize).min(TABLE - 1);
                    out[j / STACK] += o.gain * (t[at] + (t[at + 1] - t[at]) * (x - at as f32));
                    o.phase += o.inc;
                    o.phase -= o.phase.floor();
                    o.inc += o.inc_step;
                    o.gain += o.gain_step;
                }
                let mut env = (FRAC_PI_2 * v.attack).sin().powi(2) * v.vel;
                v.attack = (v.attack + attack).min(1.0);
                if v.stage == Stage::Release {
                    env *= (FRAC_PI_2 * v.release).cos().powi(2);
                    v.release += release;
                    if v.release >= 1.0 {
                        v.stage = Stage::Off;
                        break;
                    }
                }
                for (ch, buf) in [&mut *left, &mut *right].into_iter().enumerate() {
                    let mut y = out[ch] * norm;
                    if warmth > 0.0 {
                        y = (drive * y + bias).tanh() / drive - rest;
                    }
                    buf[i] += y * env;
                }
            }
        }
        // Everything after the notes: width, pan, tube, tape, reverb, level.
        let k = pole(30.0, sr);
        let k_dc = pole(5.0, sr);
        let k_bump = pole(100.0, sr);
        let mask = self.tape_line.len() - 1;
        for i in 0..left.len() {
            for (g, id) in self.glide.iter_mut().zip(GLIDE) {
                *g += k * (p[id] - *g);
            }
            let [width, pan, tube, tape, reverb, level] = self.glide;
            let (mut l, mut r) = (left[i], right[i]);
            let (mid, side) = ((l + r) * 0.5, (l - r) * 0.5 * (0.3 + 0.9 * width));
            l = (mid + side) * (2.0 * (1.0 - pan)).min(1.0);
            r = (mid - side) * (2.0 * pan).min(1.0);
            let mut io = [l, r];
            if tube > 1e-4 {
                // A valve stage: uneven clipping (second harmonic), then its soft top.
                let (g, b) = (1.0 + 4.0 * tube, 0.3 * tube);
                let kt = pole(20000.0 - 11000.0 * tube, sr);
                for (x, lp) in io.iter_mut().zip(&mut self.tube_lp) {
                    let y = ((g * *x + b).tanh() - b.tanh()) / g * (1.0 + 0.5 * tube);
                    *x += (3.0 * tube).min(1.0) * (lp.run(y, kt) - *x);
                }
            }
            // The tape's short delay is always in line, so turning Tape up does not jump.
            self.tape_line[self.tape_at] = io;
            if tape > 1e-4 {
                let kh = pole(20000.0 * 0.35f32.powf(tape), sr);
                for ch in 0..2 {
                    // Wow and a little flutter, each side on its own.
                    let late = (0.5 + tape * (0.22 * self.wow[ch].sin() + 0.03 * (self.wow[ch] * 11.3).sin() + 0.25)) * sr / 1000.0;
                    self.wow[ch] = (self.wow[ch] + TAU * (0.55 + 0.07 * ch as f32) / sr) % (TAU * 10.0);
                    let whole = late as usize;
                    let a = self.tape_line[(self.tape_at + mask + 1 - whole) & mask][ch];
                    let b = self.tape_line[(self.tape_at + mask - whole) & mask][ch];
                    let x = a + (b - a) * (late - whole as f32);
                    let lp = &mut self.tape_lp[ch];
                    // Head bump, soft saturation, rolled-off top.
                    let x = x + 0.45 * tape * lp[0].run(x, k_bump);
                    let x = x / (1.0 + 0.9 * tape * x.abs()) * (1.0 + 0.35 * tape);
                    let x = lp[1].run(x, kh);
                    let wet = lp[2].run(x, kh);
                    let dry = self.tape_line[(self.tape_at + mask + 1 - (0.5 * sr / 1000.0) as usize) & mask][ch];
                    io[ch] = dry + (4.0 * tape).min(1.0) * (wet - dry);
                }
            } else {
                io = self.tape_line[(self.tape_at + mask + 1 - (0.5 * sr / 1000.0) as usize) & mask];
            }
            self.tape_at = (self.tape_at + 1) & mask;
            if reverb > 1e-4 {
                let (wl, wr) = self.reverb.run(io[0], io[1]);
                io[0] += reverb * 0.7 * wl;
                io[1] += reverb * 0.7 * wr;
            }
            for ((x, dc), buf) in io.iter().zip(&mut self.dc).zip([&mut *left, &mut *right]) {
                buf[i] = (*x - dc.run(*x, k_dc)) * level * 2.0;
            }
        }
        self.clock += left.len() as u64;
    }
}

impl Drop for Vitrum {
    fn drop(&mut self) {
        self.shared.alive.store(false, Ordering::Relaxed);
    }
}

impl Instrument for Vitrum {
    fn run(&mut self, events: &[Event], left: &mut [f32], right: &mut [f32]) {
        // New waveforms, if the worker has made them and the old ones can be handed back.
        if let (Ok(mut ready), Ok(mut used)) = (self.shared.ready.try_lock(), self.shared.used.try_lock()) {
            if ready.is_some() && used.is_none() {
                if let Some(new) = ready.take() {
                    *used = Some(std::mem::replace(&mut self.bank, new));
                }
            }
        }
        let n = left.len().min(right.len());
        let mut from = 0;
        for e in events {
            let at = (e.at as usize).min(n);
            if at > from {
                self.render(&mut left[from..at], &mut right[from..at]);
                from = at;
            }
            self.event(e.data);
        }
        if n > from {
            self.render(&mut left[from..n], &mut right[from..n]);
        }
    }

    fn tweak(&mut self, knob: u16, value: f32) {
        let i = knob as usize;
        if i >= N || !value.is_finite() {
            return;
        }
        let value = value.clamp(0.0, 1.0);
        if self.p[i] == value {
            return;
        }
        self.p[i] = value;
        if let Some(s) = SPECTRAL.iter().position(|x| *x == i) {
            if self.offline {
                self.bank = Box::new(Bank::build(&SPECTRAL.map(|i| self.p[i])));
            } else {
                self.shared.want[s].store(value.to_bits(), Ordering::Relaxed);
                self.shared.generation.fetch_add(1, Ordering::Release);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values() -> Vec<f32> {
        defs().iter().map(|d| d.default).collect()
    }

    /// Notes as (key, start s, length s) rendered `block` frames at a time.
    fn play(v: &mut Vitrum, notes: &[(u8, f32, f32)], secs: f32, block: usize) -> (Vec<f32>, Vec<f32>) {
        let sr = v.sr;
        let mut ev: Vec<(usize, [u8; 3])> = Vec::new();
        for (k, s, d) in notes {
            ev.push(((s * sr) as usize, [0x90, *k, 102]));
            ev.push((((s + d) * sr) as usize, [0x80, *k, 0]));
        }
        ev.sort_by_key(|e| e.0);
        let total = (secs * sr) as usize;
        let (mut l, mut r) = (vec![0.0; total], vec![0.0; total]);
        let mut at = 0;
        while at < total {
            let n = block.min(total - at);
            let es: Vec<Event> = ev.iter().filter(|e| e.0 >= at && e.0 < at + n).map(|e| Event { at: (e.0 - at) as u32, data: e.1 }).collect();
            v.run(&es, &mut l[at..at + n], &mut r[at..at + n]);
            at += n;
        }
        (l, r)
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    /// The level of one frequency in `x`.
    fn level(x: &[f32], hz: f32, sr: f32) -> f32 {
        let (mut s, mut c) = (0.0f64, 0.0f64);
        for (i, v) in x.iter().enumerate() {
            let a = std::f64::consts::TAU * hz as f64 * i as f64 / sr as f64;
            s += *v as f64 * a.sin();
            c += *v as f64 * a.cos();
        }
        ((s * s + c * c).sqrt() * 2.0 / x.len() as f64) as f32
    }

    #[test]
    fn the_defaults_are_the_reference_settings() {
        let d = defs();
        let at = |id: &str| d.iter().find(|k| k.id == id).unwrap().default;
        assert!((rate_hz(at("motion.rate")) - 2.2).abs() < 1e-3);
        assert!((attack_s(at("attack")) - 0.18).abs() < 1e-4);
        assert!((release_s(at("release")) - 0.5).abs() < 1e-3);
        for (id, want) in [("richness", 0.55), ("damping", 0.4), ("beating", 0.4), ("motion.depth", 0.4), ("drift", 0.5), ("warmth", 0.35), ("width", 0.9), ("reverb", 0.0), ("tube", 0.0), ("tape", 0.0), ("smoothness", 0.0)] {
            assert_eq!(at(id), want, "{id}");
        }
        // The first sound is the reference and moves nothing.
        assert!(presets()[0].2.is_empty());
    }

    #[test]
    fn the_partials_are_the_references() {
        // B4 with the reference settings: 22 partials, odd ones at k^-tilt, even ones far down.
        let a = partials(hz(71), &[0.55, 0.4, 0.5, 0.5, 0.0, 0.35]);
        assert_eq!(a.len(), 22);
        let tilt = 2.2 - 1.5 * 0.55 + 0.3 * 0.4;
        let round = |k: f32| (1.0 + (k * hz(71) / (9000.0 - 5500.0 * 0.35)).powi(4)).sqrt();
        assert!((a[0] - 1.0 / round(1.0)).abs() < 1e-5);
        assert!((a[2] - 3f32.powf(-tilt) / round(3.0)).abs() < 1e-5);
        assert!((a[1] - 0.12 * 0.55 * 2f32.powf(-tilt) / round(2.0)).abs() < 1e-5);
    }

    #[test]
    fn a_held_note_sounds_then_stops() {
        let mut v = Vitrum::new(&values(), 44100, true);
        let (l, r) = play(&mut v, &[(71, 0.0, 1.0)], 2.5, 256);
        assert!(l.iter().chain(&r).all(|x| x.is_finite() && x.abs() < 1.0));
        assert!(rms(&l[22050..44100]) > 0.05 && rms(&r[22050..44100]) > 0.05);
        // Release is 0.5 s: silent after it.
        assert!(rms(&l[75000..]) < 1e-4, "{}", rms(&l[75000..]));
        // The fundamental is there, and the third harmonic well above the second.
        let (h1, h2, h3) = (level(&l[8820..44100], hz(71), 44100.0), level(&l[8820..44100], hz(71) * 2.0, 44100.0), level(&l[8820..44100], hz(71) * 3.0, 44100.0));
        assert!(h1 > 0.01 && h3 > h2 * 1.5, "{h1} {h2} {h3}");
    }

    #[test]
    fn the_same_notes_render_the_same_whatever_the_block_size() {
        let notes = [(71, 0.0, 0.4), (69, 0.3, 0.4)];
        let a = play(&mut Vitrum::new(&values(), 48000, true), &notes, 1.0, 64);
        let b = play(&mut Vitrum::new(&values(), 48000, true), &notes, 1.0, 1000);
        assert_eq!(a.0, b.0);
        assert_eq!(a.1, b.1);
    }

    #[test]
    fn left_and_right_are_their_own_voices() {
        let mut v = Vitrum::new(&values(), 44100, true);
        let (l, r) = play(&mut v, &[(71, 0.0, 3.0)], 3.0, 512);
        let dot: f32 = l.iter().zip(&r).map(|(a, b)| a * b).sum::<f32>() / l.len() as f32;
        assert!((dot / (rms(&l) * rms(&r))).abs() < 0.5);
    }

    #[test]
    fn every_knob_at_either_end_stays_in_range() {
        for end in [0.0, 1.0] {
            let mut v = Vitrum::new(&vec![end; N], 48000, true);
            let (l, r) = play(&mut v, &[(40, 0.0, 0.5), (64, 0.0, 0.5), (88, 0.1, 0.4), (100, 0.1, 0.4)], 1.0, 128);
            assert!(l.iter().chain(&r).all(|x| x.is_finite() && x.abs() < 8.0), "{end}");
        }
    }

    #[test]
    fn a_knob_moved_while_playing_is_heard() {
        let mut v = Vitrum::new(&values(), 44100, true);
        let before = play(&mut v, &[(71, 0.0, 2.0)], 1.0, 256).0;
        v.tweak(LEVEL as u16, 0.0);
        v.tweak(RICHNESS as u16, 1.0);
        let (mut l, mut r) = (vec![0.0; 44100], vec![0.0; 44100]);
        v.run(&[], &mut l, &mut r);
        assert!(rms(&before[22050..]) > 0.05 && rms(&l[22050..]) < 1e-4);
    }

    #[test]
    fn more_voices_than_it_has_takes_the_oldest() {
        let mut v = Vitrum::new(&values(), 44100, true);
        let notes: Vec<(u8, f32, f32)> = (0..20).map(|i| (50 + i, i as f32 * 0.01, 1.0)).collect();
        let (l, _) = play(&mut v, &notes, 0.5, 256);
        assert!(l.iter().all(|x| x.is_finite()));
        assert_eq!(v.voices.iter().filter(|x| x.stage != Stage::Off).count(), VOICES);
        assert!(v.voices.iter().all(|x| x.note >= 54));
    }
}

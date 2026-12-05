//! A rock mix of a multi-mic kit, made per microphone before the mics are summed to stereo.
//!
//! A sampled kit like CrocellKit is fifteen raw microphones. Summed flat they sound like a
//! kit in a small room: the room and overhead mics are nearly as loud as the close ones, the
//! close snare and tom mics are in the opposite polarity to the overheads (so they cancel
//! the drums' body), and the inside kick mic arrives ahead of the outside one. This module
//! does what an engineer would: lines the kick up, flips the close mics to the overheads, EQs
//! and compresses each drum, crushes the rooms on a bus of their own and blends them back,
//! then glues the whole kit with a bus compressor, a parallel smash and a little saturation.
//! Each mic's job comes from its channel name ("KDrumInside", "SnareTop", "OHLeft", "AmbRight"…).

use crate::kit::channel_pan;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// The drums the musician controls (level and EQ), in this order.
pub const PARTS: [&str; 6] = ["Kick", "Snare", "Toms", "Cymbals", "Overheads", "Room"];

/// Each part's low shelf, mid peak and high shelf frequencies (Hz).
const BANDS: [[f32; 3]; 6] = [
    [60.0, 400.0, 4500.0],
    [200.0, 900.0, 5000.0],
    [100.0, 500.0, 4000.0],
    [300.0, 2000.0, 8000.0],
    [250.0, 2000.0, 8000.0],
    [120.0, 800.0, 6000.0],
];

/// How much of each part goes to the reverb (the snare most, the kick and cymbals barely).
const SENDS: [f32; 6] = [0.12, 1.0, 0.7, 0.08, 0.25, 0.0];

/// The most microphones a kit has (DrumGizmo's 16 outputs).
pub const MICS: usize = 16;

/// The musician's settings for a kit's mix.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// [level, low, mid, high] in dB for each of [`PARTS`].
    pub parts: [[f32; 4]; 6],
    /// The reverb: [amount 0–1, decay in seconds (Gated: the gate's time), pre-delay in ms,
    /// tone 0 dark – 1 bright, kind (an index into [`KINDS`])].
    pub reverb: [f32; 5],
    /// Each part's shape: [attack dB, sustain dB, ring band Hz, ring band dB, reverb send dB,
    /// gate 0 off … 1 tight, compression 0 off … 1 hard].
    pub shape: [[f32; 7]; 6],
    /// Each mic, in the kit's channel order: [level dB, 1 heard / 0 silent, 1 polarity flipped,
    /// pan −1 left … 1 right, or 2 for the kit's own place, mic model (0 the kit's own, else 1 +
    /// an index into [`MIC_MODELS`]), distance (−1 as near as it goes … 0 the kit's own … 1 as
    /// far; an overhead's height), position (−1 the middle of the head … 0 the kit's own … 1 its
    /// edge)].
    pub mics: [[f32; 7]; MICS],
    /// The whole kit: [drive dB, smash dB (both on top of the kit's own), room mics' distance
    /// in metres, overhead width 0–1, room size (0 the kit's own room, 1 small, 2 medium,
    /// 3 large)].
    pub bus: [f32; 5],
}

/// A mic as the kit has it: heard, at its own level, place and sound.
pub const MIC_DEFAULT: [f32; 7] = [0.0, 1.0, 0.0, 2.0, 0.0, 0.0, 0.0];

/// The reverb's kinds, by index: Room, Plate, Hall, Chamber, Gated.
pub const KINDS: [&str; 5] = ["Room", "Plate", "Hall", "Chamber", "Gated"];

/// The reverb's settings when none are given: off, a medium snare plate when turned up.
pub const REVERB_DEFAULT: [f32; 5] = [0.0, 1.6, 15.0, 0.5, 1.0];

impl Default for Settings {
    fn default() -> Settings {
        Settings { parts: [[0.0; 4]; 6], reverb: REVERB_DEFAULT, shape: [[0.0, 0.0, 400.0, 0.0, 0.0, 0.0, 0.0]; 6], mics: [MIC_DEFAULT; MICS], bus: [0.0, 0.0, 0.0, 1.0, 0.0] }
    }
}

/// How many numbers a [`Settings`] is.
const VALUES: usize = 24 + 5 + 42 + 7 * MICS + 5;

impl Settings {
    fn flat(&self) -> [f32; VALUES] {
        let mut v = [0.0; VALUES];
        let all = self.parts.iter().flatten().chain(&self.reverb).chain(self.shape.iter().flatten()).chain(self.mics.iter().flatten()).chain(&self.bus);
        for (x, y) in v.iter_mut().zip(all) {
            *x = *y;
        }
        v
    }
    fn from_flat(v: &[f32; VALUES]) -> Settings {
        let mut s = Settings::default();
        let all = s.parts.iter_mut().flatten().chain(&mut s.reverb).chain(s.shape.iter_mut().flatten()).chain(s.mics.iter_mut().flatten()).chain(&mut s.bus);
        for (x, y) in all.zip(v) {
            *x = *y;
        }
        s
    }
}

/// The musician's [`Settings`], set from any thread and picked up by the audio thread on its
/// next block.
#[derive(Debug)]
pub struct Control {
    version: AtomicU32,
    values: [AtomicU32; VALUES],
}

impl Control {
    pub fn new() -> Arc<Control> {
        let d = Settings::default().flat();
        Arc::new(Control { version: AtomicU32::new(0), values: std::array::from_fn(|i| AtomicU32::new(d[i].to_bits())) })
    }
    pub fn set_all(&self, v: Settings) {
        if self.get() == v {
            return;
        }
        for (x, y) in self.values.iter().zip(v.flat()) {
            x.store(y.to_bits(), Ordering::Relaxed);
        }
        self.version.fetch_add(1, Ordering::Release);
    }
    pub fn get(&self) -> Settings {
        Settings::from_flat(&std::array::from_fn(|i| f32::from_bits(self.values[i].load(Ordering::Relaxed))))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Role {
    KickIn,
    KickOut,
    /// A finished kick sound (say, sampled from a record): played as it is.
    KickDirect,
    /// A finished snare sound, played as it is.
    SnareDirect,
    SnareTop,
    SnareBottom,
    Tom,
    Hihat,
    Ride,
    Overhead,
    Room,
    Other,
}

/// Which of [`PARTS`] the mic channel called `name` belongs to.
pub fn mic_part(name: &str) -> usize {
    part(role(name))
}

/// Which of [`PARTS`] a mic belongs to.
fn part(r: Role) -> usize {
    match r {
        Role::KickIn | Role::KickOut | Role::KickDirect => 0,
        Role::SnareTop | Role::SnareBottom | Role::SnareDirect => 1,
        Role::Tom => 2,
        Role::Hihat | Role::Ride => 3,
        Role::Overhead | Role::Other => 4,
        Role::Room => 5,
    }
}

fn role(name: &str) -> Role {
    let n = name.to_lowercase();
    let has = |w: &str| n.contains(w);
    if has("kdrum") || has("kick") || n.starts_with("bd") {
        if has("direct") {
            Role::KickDirect
        } else if has("in") { Role::KickIn } else { Role::KickOut }
    } else if has("snare") {
        if has("direct") {
            Role::SnareDirect
        } else if has("bot") {
            Role::SnareBottom
        } else {
            Role::SnareTop
        }
    } else if has("tom") {
        Role::Tom
    } else if has("hihat") || has("hh") || has("hat") {
        Role::Hihat
    } else if has("ride") {
        Role::Ride
    } else if has("amb") || has("room") {
        Role::Room
    } else if n.starts_with("oh") || has("overhead") {
        Role::Overhead
    } else {
        Role::Other
    }
}

/// One filter of a mic model's voice.
#[derive(Debug, Clone, Copy)]
enum Voice {
    Hp(f32),
    Lp(f32),
    Peak(f32, f32, f32),
    LowShelf(f32, f32),
    HighShelf(f32, f32),
}

/// The most filters a mic's voice takes: its model's, then its placement's.
const VOICE: usize = 9;

/// Each mic model's voice, in `aquafire_studio_model::MicModel::ALL` order: how it colours the kit's
/// recording, and how it takes a hit's front (dB on the attack: a condenser is fast, a ribbon
/// slow). The curves follow the published responses but are drawn about twice as deep, so a
/// swap is heard in a full mix and not only soloed.
const MIC_MODELS: [(&[Voice], f32); 13] = {
    use Voice::*;
    [
        // SM57: rolled-off lows, the presence peak, gone above 13 kHz.
        (&[Hp(120.0), Peak(250.0, 1.0, -3.0), Peak(5800.0, 1.2, 8.0), HighShelf(10000.0, -5.0), Lp(13000.0)], 0.0),
        // MD 421: full lows, the box scooped, a broad lift at 4–5 kHz.
        (&[Hp(40.0), LowShelf(120.0, 4.0), Peak(450.0, 1.0, -4.5), Peak(4500.0, 0.8, 6.0), Lp(16000.0)], -1.0),
        // e604: tight and punchy, the box pulled back.
        (&[Hp(90.0), Peak(160.0, 1.2, 5.0), Peak(800.0, 1.0, -8.0), Peak(7000.0, 1.0, 7.0), Lp(14000.0)], 1.5),
        // Beta 52A: a big low thump, mids out, a sharp click.
        (&[Hp(30.0), Peak(80.0, 1.0, 8.0), Peak(600.0, 0.7, -9.0), Peak(4000.0, 1.3, 10.0), Lp(11000.0)], 2.0),
        // D112: round boom, the box scooped, beater snap.
        (&[Hp(30.0), Peak(100.0, 0.9, 7.0), Peak(400.0, 1.0, -7.0), Peak(3000.0, 1.0, 7.0), Lp(10000.0)], 0.0),
        // RE20: even, a little dark.
        (&[Hp(45.0), LowShelf(110.0, 3.0), Peak(350.0, 0.8, -3.5), Peak(2500.0, 1.0, 2.5), HighShelf(6000.0, -7.0)], -2.0),
        // U 47 fet: deep, smooth lows, gentle top.
        (&[Hp(25.0), LowShelf(160.0, 6.0), Peak(500.0, 1.0, -4.0), Peak(4500.0, 0.8, 3.0), HighShelf(10000.0, 3.0)], 1.5),
        // U 87: open, a soft lift around 10 kHz.
        (&[Hp(40.0), LowShelf(150.0, 3.0), Peak(700.0, 0.8, -3.0), Peak(9000.0, 0.7, 5.5)], 2.0),
        // C414: detailed and bright.
        (&[Hp(40.0), Peak(300.0, 0.8, -2.5), Peak(1200.0, 1.0, -2.0), Peak(3500.0, 1.0, 3.0), HighShelf(7000.0, 8.0)], 3.0),
        // KM 184: clean, an airy top.
        (&[Hp(80.0), Peak(400.0, 0.8, -3.0), HighShelf(7000.0, 7.0)], 3.0),
        // C451: crisp and bright, thin lows.
        (&[Hp(150.0), LowShelf(250.0, -4.0), Peak(5000.0, 0.8, 4.0), HighShelf(8000.0, 8.0)], 3.0),
        // R-121: warm and dark.
        (&[Hp(30.0), LowShelf(200.0, 4.0), Peak(2500.0, 0.8, -2.0), HighShelf(4500.0, -10.0), Lp(13000.0)], -4.0),
        // Coles 4038: very dark, vintage.
        (&[Hp(30.0), LowShelf(250.0, 5.0), HighShelf(3000.0, -14.0), Lp(9000.0)], -5.0),
    ]
};

/// How a mic sounds for its model and where it stands: the filters laid over the kit's
/// recording, a level, what it does to a hit's front, and how much later it hears the kit.
/// These shape the kit's fixed recordings; they are not new recordings.
#[derive(Debug, Clone, Copy)]
struct Voicing {
    filters: [Voice; VOICE],
    n: usize,
    gain_db: f32,
    attack_db: f32,
    delay_s: f32,
}

/// The voicing of a mic doing `role`: `model` is 0 for the kit's own or 1 + an index into
/// [`MIC_MODELS`]; `dist` and `pos` are −1…1 around the kit's own place (see [`Settings::mics`]).
fn voicing(role: Role, model: usize, dist: f32, pos: f32) -> Voicing {
    use Voice::*;
    let mut v = Voicing { filters: [Peak(1000.0, 1.0, 0.0); VOICE], n: 0, gain_db: 0.0, attack_db: 0.0, delay_s: 0.0 };
    let add = |v: &mut Voicing, f: Voice| {
        if v.n < VOICE {
            v.filters[v.n] = f;
            v.n += 1;
        }
    };
    if model > 0 {
        let (voice, attack) = MIC_MODELS[(model - 1).min(MIC_MODELS.len() - 1)];
        for f in voice {
            add(&mut v, *f);
        }
        v.attack_db += attack;
        // As loud as the kit's own mic over the band the drum lives in: a swap changes the
        // tone, not the level.
        let (lo, hi) = match part(role) {
            0 => (50.0, 5000.0),
            1 => (150.0, 8000.0),
            2 => (80.0, 5000.0),
            3 | 4 => (500.0, 12000.0),
            _ => (100.0, 6000.0),
        };
        v.gain_db -= mean_db(&v.filters[..v.n], lo, hi);
    }
    let (near, far) = ((-dist).max(0.0), dist.max(0.0));
    // (the body a near mic lifts, the stick or beater band, the ring band)
    let close = match role {
        Role::KickIn | Role::KickOut | Role::KickDirect => Some((80.0, 3500.0, 250.0)),
        Role::SnareTop | Role::SnareBottom | Role::SnareDirect => Some((180.0, 4000.0, 700.0)),
        Role::Tom => Some((120.0, 3500.0, 500.0)),
        Role::Hihat | Role::Ride => Some((300.0, 6000.0, 1200.0)),
        _ => None,
    };
    if let Some((body, stick, ring)) = close {
        if dist != 0.0 {
            // Near: the proximity lift, more of the hit, louder. Far: thin, soft, more shell.
            add(&mut v, LowShelf(body * 1.6, -8.0 * dist));
            add(&mut v, HighShelf(7000.0, -4.0 * far));
            v.attack_db += 4.0 * near - 5.0 * far;
            v.gain_db += 2.0 * near - 3.0 * far;
            v.delay_s += 0.32 * far / SOUND;
        }
        if pos != 0.0 {
            // The middle of the head: thud and stick. Its edge: ring and overtones.
            add(&mut v, Peak(stick, 0.8, -7.0 * pos));
            add(&mut v, Peak(ring, 1.0, 8.0 * pos));
            add(&mut v, LowShelf(body, -4.0 * pos));
        }
    } else if role == Role::Overhead && dist != 0.0 {
        // Low: bright, dry cymbals. High: the whole kit, later, softer.
        add(&mut v, HighShelf(5000.0, -8.0 * dist));
        add(&mut v, Peak(450.0, 0.7, 6.0 * dist));
        v.attack_db += 4.0 * near - 6.0 * far;
        v.gain_db += 3.0 * near - 3.0 * far;
        v.delay_s += 0.8 * far / SOUND;
    } else if role == Role::Room {
        // Further back: the hits blur into the room (its top goes on the room bus).
        v.attack_db -= 10.0 * far;
    }
    v
}

fn coefs(sr: f32, v: Voice) -> Coefs {
    match v {
        Voice::Hp(f) => Coefs::highpass(sr, f),
        Voice::Lp(f) => Coefs::lowpass(sr, f),
        Voice::Peak(f, q, d) => Coefs::peak(sr, f, q, d),
        Voice::LowShelf(f, d) => Coefs::low_shelf(sr, f, d),
        Voice::HighShelf(f, d) => Coefs::high_shelf(sr, f, d),
    }
}

/// The filters' level at `hz`, dB.
fn level_at(filters: &[Voice], hz: f32) -> f32 {
    const SR: f32 = 96_000.0;
    filters.iter().map(|f| coefs(SR, *f).db_at(SR, hz)).sum()
}

/// The filters' mean power between `lo` and `hi` Hz (evenly by pitch), dB: about how much
/// louder they make a sound that fills that band.
fn mean_db(filters: &[Voice], lo: f32, hi: f32) -> f32 {
    const N: usize = 16;
    let power = (0..N).map(|i| 10f32.powf(level_at(filters, lo * (hi / lo).powf(i as f32 / (N - 1) as f32)) / 10.0)).sum::<f32>() / N as f32;
    10.0 * power.max(1e-9).log10()
}

/// What a mic's model and place do to its sound at each of `hz`, in dB (0 = as the kit has
/// it): the curve the Kit view draws. `name` is the mic's channel name.
pub fn mic_response(name: &str, model: usize, distance: f32, position: f32, hz: &[f32]) -> Vec<f32> {
    let v = voicing(role(name), model, distance.clamp(-1.0, 1.0), position.clamp(-1.0, 1.0));
    hz.iter().map(|f| level_at(&v.filters[..v.n], *f) + v.gain_db).collect()
}

/// What a mic's place does to its sound, in a few words ("" at the kit's own place).
pub fn place_words(name: &str, distance: f32, position: f32) -> String {
    let r = role(name);
    let mut w: Vec<&str> = Vec::new();
    let close = matches!(r, Role::KickIn | Role::KickOut | Role::KickDirect | Role::SnareTop | Role::SnareBottom | Role::SnareDirect | Role::Tom | Role::Hihat | Role::Ride);
    if close {
        if distance < -0.15 {
            w.push("fatter, more hit");
        } else if distance > 0.15 {
            w.push("thinner, softer");
        }
        if position < -0.15 {
            w.push(if part(r) == 3 { "more stick" } else { "thud and stick" });
        } else if position > 0.15 {
            w.push("ringier");
        }
    } else if r == Role::Overhead {
        if distance < -0.15 {
            w.push("bright, dry cymbals");
        } else if distance > 0.15 {
            w.push("whole kit, softer");
        }
    }
    w.join(", ")
}

/// Biquad coefficients (RBJ cookbook), a0 = 1.
#[derive(Debug, Clone, Copy)]
struct Coefs([f32; 5]);

impl Coefs {
    fn norm(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Coefs {
        Coefs([b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0])
    }
    fn w(sr: f32, f: f32) -> (f32, f32) {
        let w0 = 2.0 * std::f32::consts::PI * f.min(sr * 0.45) / sr;
        (w0.cos(), w0.sin())
    }
    fn highpass(sr: f32, f: f32) -> Coefs {
        let (c, s) = Self::w(sr, f);
        let al = s / (2.0 * 0.707);
        Coefs::norm((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + al, -2.0 * c, 1.0 - al)
    }
    fn lowpass(sr: f32, f: f32) -> Coefs {
        let (c, s) = Self::w(sr, f);
        let al = s / (2.0 * 0.707);
        Coefs::norm((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + al, -2.0 * c, 1.0 - al)
    }
    fn peak(sr: f32, f: f32, q: f32, db: f32) -> Coefs {
        let (c, s) = Self::w(sr, f);
        let a = 10f32.powf(db / 40.0);
        let al = s / (2.0 * q);
        Coefs::norm(1.0 + al * a, -2.0 * c, 1.0 - al * a, 1.0 + al / a, -2.0 * c, 1.0 - al / a)
    }
    fn low_shelf(sr: f32, f: f32, db: f32) -> Coefs {
        let (c, s) = Self::w(sr, f);
        let a = 10f32.powf(db / 40.0);
        let al = s / 2.0 * 2f32.sqrt();
        let sa = 2.0 * a.sqrt() * al;
        Coefs::norm(
            a * ((a + 1.0) - (a - 1.0) * c + sa),
            2.0 * a * ((a - 1.0) - (a + 1.0) * c),
            a * ((a + 1.0) - (a - 1.0) * c - sa),
            (a + 1.0) + (a - 1.0) * c + sa,
            -2.0 * ((a - 1.0) + (a + 1.0) * c),
            (a + 1.0) + (a - 1.0) * c - sa,
        )
    }
    /// Its level at `hz`, dB.
    fn db_at(&self, sr: f32, hz: f32) -> f32 {
        let [b0, b1, b2, a1, a2] = self.0;
        let w = 2.0 * std::f32::consts::PI * hz / sr;
        let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
        let num = (b0 + b1 * c1 + b2 * c2).powi(2) + (b1 * s1 + b2 * s2).powi(2);
        let den = (1.0 + a1 * c1 + a2 * c2).powi(2) + (a1 * s1 + a2 * s2).powi(2);
        10.0 * (num / den.max(1e-20)).max(1e-20).log10()
    }
    fn high_shelf(sr: f32, f: f32, db: f32) -> Coefs {
        let (c, s) = Self::w(sr, f);
        let a = 10f32.powf(db / 40.0);
        let al = s / 2.0 * 2f32.sqrt();
        let sa = 2.0 * a.sqrt() * al;
        Coefs::norm(
            a * ((a + 1.0) + (a - 1.0) * c + sa),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
            a * ((a + 1.0) + (a - 1.0) * c - sa),
            (a + 1.0) - (a - 1.0) * c + sa,
            2.0 * ((a - 1.0) - (a + 1.0) * c),
            (a + 1.0) - (a - 1.0) * c - sa,
        )
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Biquad {
    z1: f32,
    z2: f32,
}

impl Biquad {
    #[inline]
    fn run(&mut self, k: &Coefs, x: f32) -> f32 {
        let [b0, b1, b2, a1, a2] = k.0;
        let y = b0 * x + self.z1;
        self.z1 = b1 * x - a1 * y + self.z2;
        self.z2 = b2 * x - a2 * y;
        y
    }
}

/// Feed-forward peak compressor, gain computed in dB.
#[derive(Debug, Clone, Copy)]
struct Comp {
    thr: f32,
    ratio: f32,
    att: f32,
    rel: f32,
    makeup: f32,
    env: f32,
}

impl Comp {
    fn new(sr: f32, thr_db: f32, ratio: f32, att_ms: f32, rel_ms: f32, makeup_db: f32) -> Comp {
        let k = |ms: f32| (-1.0 / (ms * 0.001 * sr)).exp();
        Comp { thr: thr_db, ratio, att: k(att_ms), rel: k(rel_ms), makeup: db(makeup_db), env: 0.0 }
    }
    /// The gain for a detector level `x` (linear peak).
    #[inline]
    fn gain(&mut self, x: f32) -> f32 {
        let a = if x > self.env { self.att } else { self.rel };
        self.env = a * self.env + (1.0 - a) * x;
        let lvl = 20.0 * self.env.max(1e-9).log10();
        let over = lvl - self.thr;
        let red = if over > 0.0 { over * (1.0 - 1.0 / self.ratio) } else { 0.0 };
        db(-red) * self.makeup
    }
}

/// The musician's compressor on one drum, for an amount 0 (off) … 1: the more of it, the
/// lower it starts and the harder it holds (1.5:1 from −12 dB … 6:1 from −36 dB). 8 ms of
/// attack lets the stick through, and half of what a full hit loses is made up, so more of it
/// is a denser drum with a longer body, not a quieter one.
fn squeeze(sr: f32, amount: f32) -> Option<Comp> {
    if amount <= 0.0 {
        return None;
    }
    let (thr, ratio) = (-12.0 - 24.0 * amount, 1.5 + 4.5 * amount);
    // A full hit on a close mic sits around −12 dB here (after the kit's own compressor).
    let lost = (-12.0 - thr) * (1.0 - 1.0 / ratio);
    Some(Comp::new(sr, thr, ratio, 8.0, 150.0, 2.0 + lost * 0.5))
}

fn db(d: f32) -> f32 {
    10f32.powf(d / 20.0)
}

/// A transient shaper: turns the front of each hit and the ring after it up or down, whatever
/// the hit's level (it follows the difference between a fast and a slow envelope, not a
/// threshold).
#[derive(Debug, Clone, Copy)]
struct Shaper {
    attack_db: f32,
    sustain_db: f32,
    /// Envelopes: instant attack with a 40 ms release, a 5 ms attack (so the front is the stick
    /// hit alone, not the snare wires or shell that swell after it), and a 400 ms release.
    fast: f32,
    slow: f32,
    long: f32,
    k_rel: f32,
    k_slow: f32,
    k_long: f32,
    k_gain: f32,
    /// The gain now, dB.
    g: f32,
}

impl Shaper {
    fn new(sr: f32) -> Shaper {
        let k = |ms: f32| 1.0 - (-1.0 / (ms * 0.001 * sr)).exp();
        Shaper { attack_db: 0.0, sustain_db: 0.0, fast: 0.0, slow: 0.0, long: 0.0, k_rel: k(40.0), k_slow: k(5.0), k_long: k(400.0), k_gain: k(1.0), g: 0.0 }
    }
    fn on(&self) -> bool {
        self.attack_db != 0.0 || self.sustain_db != 0.0
    }
    #[inline]
    fn gain(&mut self, x: f32) -> f32 {
        let a = x.abs();
        self.fast = if a > self.fast { a } else { self.fast + (a - self.fast) * self.k_rel };
        self.slow += (a - self.slow) * if a > self.slow { self.k_slow } else { self.k_rel };
        self.long = if a > self.long { a } else { self.long + (a - self.long) * self.k_long };
        const FLOOR: f32 = 1e-5;
        // 12 dB between the envelopes is a full hit (or a full ring).
        let front = (20.0 * ((self.fast + FLOOR) / (self.slow + FLOOR)).log10() / 12.0).clamp(0.0, 1.0);
        let ring = (20.0 * ((self.long + FLOOR) / (self.fast + FLOOR)).log10() / 12.0).clamp(0.0, 1.0);
        let target = self.attack_db * front + self.sustain_db * ring * (1.0 - front);
        self.g += (target - self.g) * self.k_gain;
        db(self.g)
    }
}

/// A gate on a close mic: open while the mic is hearing its own drum, that is while it is
/// within 12 dB of the loudest drum mic, and turned down by up to 40 dB otherwise, so the
/// other drums' spill stays out of it (it shuts within a few ms of another drum's hit, even
/// in its own drum's ring). It needs no threshold.
#[derive(Debug, Clone, Copy)]
struct Gate {
    /// The gain when shut (1 = no gate).
    shut: f32,
    env: f32,
    open: bool,
    g: f32,
    k_open: f32,
    k_close: f32,
}

/// A mic's level for the gates: at once up, slowly down (80 ms), so a drum that has just been
/// hit stays the loudest while it rings.
#[inline]
fn follow(env: f32, x: f32, k: f32) -> f32 {
    let a = x.abs();
    if a > env { a } else { env + (a - env) * k }
}

impl Gate {
    fn new(sr: f32) -> Gate {
        let k = |ms: f32| 1.0 - (-1.0 / (ms * 0.001 * sr)).exp();
        Gate { shut: 1.0, env: 0.0, open: false, g: 1.0, k_open: k(0.2), k_close: k(4.0) }
    }
    /// The gain for a sample `x` when the loudest close mic is at `top`.
    #[inline]
    fn gain(&mut self, x: f32, top: f32, k_env: f32) -> f32 {
        self.env = follow(self.env, x, k_env);
        // Opens within 10 dB of the loudest, shuts 14 dB under it.
        if self.env > top * 0.32 && self.env > 1e-5 {
            self.open = true;
        } else if self.env < top * 0.2 {
            self.open = false;
        }
        let target = if self.open { 1.0 } else { self.shut };
        self.g += (target - self.g) * if target > self.g { self.k_open } else { self.k_close };
        self.g
    }
}

/// The room bus under the close mics, dB, with the Room fader at 0.
const ROOM_DB: f32 = -3.0;

/// The room around the room mics, by size (1 small, 2 medium, 3 large): the reverb kind it is
/// made from, its decay in seconds and its tail's level beside the room mics.
const ROOMS: [(usize, f32, f32); 3] = [(0, 0.5, 1.6), (3, 1.1, 1.5), (2, 2.3, 1.3)];

/// Delay of up to `DELAY` frames (the room mics up to 12 m back: 35 ms).
const DELAY: usize = 2048;
/// The speed of sound, m/s.
const SOUND: f32 = 343.0;

struct Strip {
    gain: f32,
    pan: [f32; 2],
    eq: Vec<(Coefs, Biquad)>,
    comp: Option<Comp>,
    room: bool,
    delay: usize,
    line: Vec<f32>,
    pos: usize,
    /// Which of [`PARTS`] it is, and the musician's EQ and level for that part.
    part: usize,
    user: [(Coefs, Biquad); 4],
    user_gain: f32,
    /// How much goes to the reverb.
    send: f32,
    shaper: Shaper,
    gate: Gate,
    /// The musician's compressor on this drum (see [`squeeze`]); `None` when it is off.
    squeeze: Option<Comp>,
    /// Its level as the other mics' gates see it.
    key: f32,
    /// The mic's own level (0 when muted, negative when flipped), where it sits (−1 left … 1
    /// right) and whether the overhead width or the room distance moves it.
    mic_gain: f32,
    place: f32,
    role: Role,
    base_delay: usize,
    /// The mic's voice (its model, then its place): its first `voice_n` filters run.
    voice: [(Coefs, Biquad); VOICE],
    voice_n: usize,
    /// The model, distance and position it was made for.
    voice_of: (usize, f32, f32),
    /// The voice's level, and what it adds to the drum's attack (dB).
    voice_gain: f32,
}

pub struct DrumMix {
    strips: Vec<Strip>,
    /// High- and low-pass on the room bus, left and right.
    room_eq: [[(Coefs, Biquad); 2]; 2],
    /// The same filters' state for what the room compressor listens to: the rooms before
    /// their faders, so a fader turns the room up and the compressor does not take it back.
    room_key: [[Biquad; 2]; 2],
    room_comp: Comp,
    room_level: f32,
    /// The room around the room mics (none for the kit's own) and how loud its tail is.
    hall: Verb,
    hall_wet: f32,
    glue: Comp,
    smash: Comp,
    smash_level: f32,
    out: f32,
    /// Takes back the loudness the musician's extra drive adds.
    trim: f32,
    room_l: Vec<f32>,
    room_r: Vec<f32>,
    key_l: Vec<f32>,
    key_r: Vec<f32>,
    /// The kit at its own balance (no fader moved): what the glue and the smash listen to, so
    /// a fader turns a drum up and the bus does not take it back.
    bus_l: Vec<f32>,
    bus_r: Vec<f32>,
    plate: Verb,
    /// The reverb's return level (0 = off) and its send buffer.
    wet: f32,
    send: Vec<f32>,
    /// The loudest close mic, sample by sample, for the gates.
    loudest: Vec<f32>,
    control: Arc<Control>,
    /// The [`Control`] version the strips' EQ was made from.
    seen: u32,
    sr: f32,
    /// Each mic's energy after its strip and faders, summed while a measurement asks for it.
    meter: Option<Vec<f64>>,
}

impl DrumMix {
    /// Starts summing each mic's energy as it goes into the mix (see [`DrumMix::take_meter`]).
    pub fn meter(&mut self) {
        self.meter = Some(vec![0.0; self.strips.len()]);
    }

    /// Each mic's energy since [`DrumMix::meter`], in channel order.
    pub fn take_meter(&mut self) -> Vec<f64> {
        self.meter.take().unwrap_or_default()
    }

    /// A mix for a kit with these output channels (in DrumGizmo's output order).
    /// The musician's settings come from `control`.
    pub fn new(channels: &[String], sr: f32, control: Arc<Control>) -> DrumMix {
        let roles: Vec<Role> = channels.iter().map(|c| role(c)).collect();
        let both_kicks = roles.contains(&Role::KickIn) && roles.contains(&Role::KickOut);
        let strips = channels
            .iter()
            .zip(&roles)
            .map(|(name, &r)| {
                let p = |f: f32, q: f32, d: f32| (Coefs::peak(sr, f, q, d), Biquad::default());
                let hp = |f: f32| (Coefs::highpass(sr, f), Biquad::default());
                let hs = |f: f32, d: f32| (Coefs::high_shelf(sr, f, d), Biquad::default());
                // Metal kick: tight low end, the box scooped out, a hard beater click on top.
                // Scooped through the box (350 and 800 Hz), with the beater from 2 kHz up.
                let kick_eq = vec![hp(45.0), p(70.0, 1.0, 4.0), p(350.0, 1.1, -10.0), p(800.0, 2.0, -12.0), p(2200.0, 0.9, 5.0), p(4500.0, 0.9, 12.0), hs(9000.0, 3.0)];
                // (gain dB, polarity, EQ, compressor, to the room bus)
                let (g, flip, eq, comp, room): (f32, bool, Vec<(Coefs, Biquad)>, Option<Comp>, bool) = match r {
                    Role::KickIn => (7.0, false, kick_eq, Some(Comp::new(sr, -24.0, 5.0, 15.0, 60.0, 3.0)), false),
                    Role::KickDirect | Role::SnareDirect => (0.0, false, Vec::new(), None, false),
                    Role::KickOut => (if both_kicks { -4.0 } else { 7.0 }, false, kick_eq, Some(Comp::new(sr, -24.0, 5.0, 15.0, 60.0, 3.0)), false),
                    Role::SnareTop => (6.0, true, vec![hp(90.0), p(200.0, 1.4, -2.0), p(2500.0, 0.9, 5.0), hs(5000.0, 6.0)], Some(Comp::new(sr, -32.0, 6.0, 5.0, 120.0, 7.0)), false),
                    Role::SnareBottom => (-12.0, false, vec![hp(250.0), hs(6000.0, 2.0)], None, false),
                    Role::Tom => (0.0, true, vec![hp(60.0), p(450.0, 1.2, -6.0), p(4000.0, 1.0, 4.0)], Some(Comp::new(sr, -22.0, 3.0, 12.0, 120.0, 3.0)), false),
                    Role::Hihat => (-4.0, false, vec![hp(450.0)], None, false),
                    Role::Ride => (-5.0, false, vec![hp(300.0)], None, false),
                    Role::Overhead => (if name.to_lowercase().contains("center") { -6.0 } else { 1.0 }, false, vec![hp(200.0), p(3000.0, 0.8, 2.0), hs(7000.0, 3.0)], None, false),
                    Role::Room => (0.0, false, Vec::new(), None, true),
                    Role::Other => (-8.0, false, vec![hp(120.0)], None, false),
                };
                let a = (channel_pan(name) + 1.0) * std::f32::consts::FRAC_PI_4;
                let gain = db(g) * if flip { -1.0 } else { 1.0 };
                // The inside kick mic is ~0.8 ms ahead of the outside one.
                let delay = if r == Role::KickIn && both_kicks { (0.0008 * sr) as usize } else { 0 };
                let flat = (Coefs::peak(sr, 1000.0, 1.0, 0.0), Biquad::default());
                Strip { gain, pan: [a.cos(), a.sin()], eq, comp, room, delay: delay.min(DELAY - 1), line: vec![0.0; DELAY], pos: 0, part: part(r), user: [flat; 4], user_gain: 1.0, send: SENDS[part(r)], shaper: Shaper::new(sr), gate: Gate::new(sr), squeeze: None, key: 0.0, mic_gain: 1.0, place: channel_pan(name), role: r, base_delay: delay.min(DELAY - 1), voice: [flat; VOICE], voice_n: 0, voice_of: (0, 0.0, 0.0), voice_gain: 1.0 }
            })
            .collect();
        let mut m = DrumMix {
            strips,
            room_eq: [[(Coefs::highpass(sr, 90.0), Biquad::default()), (Coefs::lowpass(sr, 9000.0), Biquad::default())]; 2],
            room_key: [[Biquad::default(); 2]; 2],
            room_comp: Comp::new(sr, -34.0, 8.0, 2.0, 140.0, 12.0),
            room_level: db(ROOM_DB),
            hall: Verb::new(sr),
            hall_wet: 0.0,
            glue: Comp::new(sr, -12.0, 2.0, 25.0, 150.0, 2.0),
            smash: Comp::new(sr, -32.0, 12.0, 1.0, 80.0, 18.0),
            smash_level: db(-15.0),
            // Driven into the saturation: denser, louder drums, the peaks rounded off.
            out: db(6.0),
            trim: 1.0,
            room_l: Vec::new(),
            room_r: Vec::new(),
            key_l: Vec::new(),
            key_r: Vec::new(),
            bus_l: Vec::new(),
            bus_r: Vec::new(),
            plate: Verb::new(sr),
            wet: 0.0,
            send: Vec::new(),
            loudest: Vec::new(),
            control,
            seen: u32::MAX,
            sr,
            meter: None,
        };
        m.follow_control();
        m
    }

    /// Remakes the strips' user EQ if the musician changed it (no allocation).
    fn follow_control(&mut self) {
        let v = self.control.version.load(Ordering::Acquire);
        if v == self.seen {
            return;
        }
        self.seen = v;
        let set = self.control.get();
        let vals = set.parts;
        let sr = self.sr;
        let [amount, decay, pre, tone, kind] = set.reverb.map(|x| if x.is_finite() { x } else { 0.0 });
        let amount = amount.clamp(0.0, 1.0);
        let kind = kind.round().clamp(0.0, (KIND.len() - 1) as f32) as usize;
        // 30 % sits about 12 dB under the dry kit, 100 % about 4 dB over it; every kind as loud.
        self.wet = REVERB_GAIN * amount.powf(1.5) * KIND[kind].level;
        self.plate.set(kind, decay, pre, tone);
        let num = |x: f32, lo: f32, hi: f32, or: f32| if x.is_finite() { x.clamp(lo, hi) } else { or };
        let [drive, smash, room_m, width, room_size] = set.bus;
        let drive = num(drive, -12.0, 6.0, 0.0);
        // More drive is louder until it saturates: most of it is taken back off after.
        self.out = db(6.0 + drive);
        self.trim = db(-0.7 * drive);
        self.smash_level = db(-15.0 + num(smash, -24.0, 12.0, 0.0));
        let room_m = num(room_m, 0.0, 12.0, 0.0);
        let room_far = room_m / 12.0;
        let room_delay = (room_m / SOUND * sr) as usize;
        let width = num(width, 0.0, 1.0, 1.0);
        // Further back the room loses its top: 9 kHz at the kit, 2.5 kHz at 12 m.
        let top = Coefs::lowpass(sr, 9000.0 * 0.28f32.powf(room_far));
        self.room_eq[0][1].0 = top;
        self.room_eq[1][1].0 = top;
        // The room itself: none (the kit's own), or a small, medium or large one, more of it
        // the further back the mics stand.
        let size = num(room_size, 0.0, 3.0, 0.0).round() as usize;
        if size == 0 {
            self.hall_wet = 0.0;
        } else {
            let (kind, decay, level) = ROOMS[size - 1];
            self.hall.set(kind, decay, 0.0, 0.45);
            self.hall_wet = level * KIND[kind].level * (0.7 + 0.9 * room_far);
        }
        for (i, s) in self.strips.iter_mut().enumerate() {
            let [level, lo, mid, hi] = vals[s.part].map(|x| if x.is_finite() { x.clamp(-24.0, 24.0) } else { 0.0 });
            let [f_lo, f_mid, f_hi] = BANDS[s.part];
            s.user[0].0 = Coefs::low_shelf(sr, f_lo, lo);
            s.user[1].0 = Coefs::peak(sr, f_mid, 1.0, mid);
            s.user[2].0 = Coefs::high_shelf(sr, f_hi, hi);
            s.user_gain = db(level);
            let [attack, sustain, ring_hz, ring_db, send, gate, sq] = set.shape[s.part];
            s.squeeze = squeeze(sr, num(sq, 0.0, 1.0, 0.0)).map(|c| Comp { env: s.squeeze.map_or(0.0, |o| o.env), ..c });
            s.gate.shut = db(-40.0 * num(gate, 0.0, 1.0, 0.0));
            s.shaper.attack_db = num(attack, -12.0, 12.0, 0.0);
            s.shaper.sustain_db = num(sustain, -12.0, 12.0, 0.0);
            s.user[3].0 = Coefs::peak(sr, num(ring_hz, 60.0, 12_000.0, 400.0), 4.0, num(ring_db, -24.0, 12.0, 0.0));
            s.send = SENDS[s.part].max(0.05) * db(num(send, -24.0, 12.0, 0.0));
            if SENDS[s.part] == 0.0 && send <= 0.0 {
                s.send = 0.0;
            }
            let [mic_db, heard, flip, pan, model, dist, pos] = set.mics.get(i).copied().unwrap_or(MIC_DEFAULT);
            let model = if model.is_finite() { (model.round().max(0.0) as usize).min(MIC_MODELS.len()) } else { 0 };
            // The rooms stand where the kit's "room back" puts them.
            let dist = if s.room { room_far } else { num(dist, -1.0, 1.0, 0.0) };
            let pos = num(pos, -1.0, 1.0, 0.0);
            let voice = voicing(s.role, model, dist, pos);
            if (model, dist, pos) != s.voice_of {
                let fresh = model != s.voice_of.0 || voice.n != s.voice_n;
                s.voice_of = (model, dist, pos);
                s.voice_n = voice.n;
                for (slot, v) in s.voice.iter_mut().zip(&voice.filters[..voice.n]) {
                    slot.0 = coefs(sr, *v);
                    if fresh {
                        slot.1 = Biquad::default();
                    }
                }
                s.voice_gain = db(voice.gain_db);
            }
            s.shaper.attack_db = (s.shaper.attack_db + voice.attack_db).clamp(-15.0, 15.0);
            let near = if s.room { room_delay } else { (voice.delay_s * sr) as usize };
            s.delay = (s.base_delay + near).min(DELAY - 1);
            s.mic_gain = if heard >= 0.5 { db(num(mic_db, -60.0, 12.0, 0.0)) * if flip >= 0.5 { -1.0 } else { 1.0 } } else { 0.0 };
            // The musician's place for the mic, or the kit's own; the overheads as wide as
            // asked either way, so the width is heard wherever they were put.
            let at = if pan.is_finite() && pan.abs() <= 1.0 { pan } else { s.place };
            let at = if s.role == Role::Overhead { at * width } else { at };
            let a = (at + 1.0) * std::f32::consts::FRAC_PI_4;
            s.pan = [a.cos(), a.sin()];
        }
    }

    /// Mixes the kit's mic channels `outs` (each at least `l.len()` long) into `l`/`r`,
    /// scaled by `gain` (after the saturation, so it is a plain output trim).
    pub fn run(&mut self, outs: &mut [Vec<f32>], l: &mut [f32], r: &mut [f32], gain: f32) {
        self.follow_control();
        let c = l.len().min(r.len());
        l[..c].fill(0.0);
        r[..c].fill(0.0);
        self.room_l.resize(c.max(self.room_l.len()), 0.0);
        self.room_r.resize(c.max(self.room_r.len()), 0.0);
        self.send.resize(c.max(self.send.len()), 0.0);
        self.key_l.resize(c.max(self.key_l.len()), 0.0);
        self.key_r.resize(c.max(self.key_r.len()), 0.0);
        let (rl, rr) = (&mut self.room_l[..c], &mut self.room_r[..c]);
        let (kl, kr) = (&mut self.key_l[..c], &mut self.key_r[..c]);
        self.bus_l.resize(c.max(self.bus_l.len()), 0.0);
        self.bus_r.resize(c.max(self.bus_r.len()), 0.0);
        let (bl, br) = (&mut self.bus_l[..c], &mut self.bus_r[..c]);
        bl.fill(0.0);
        br.fill(0.0);
        rl.fill(0.0);
        rr.fill(0.0);
        kl.fill(0.0);
        kr.fill(0.0);
        let send = &mut self.send[..c];
        send.fill(0.0);
        let verb = self.wet > 0.0;
        // The gates compare each close mic with the loudest of them.
        let k_env = 1.0 - (-1.0 / (0.08 * self.sr)).exp();
        let gating = self.strips.iter().any(|s| s.gate.shut < 1.0);
        self.loudest.resize(c.max(self.loudest.len()), 0.0);
        let loudest = &mut self.loudest[..c];
        if gating {
            loudest.fill(0.0);
            for (s, buf) in self.strips.iter_mut().zip(outs.iter()) {
                // The drums' mics: a cymbal's mic is not what a drum's gate listens for.
                if !matches!(s.role, Role::KickIn | Role::KickOut | Role::KickDirect | Role::SnareDirect | Role::SnareTop | Role::SnareBottom | Role::Tom) {
                    continue;
                }
                for (top, x) in loudest.iter_mut().zip(&buf[..c]) {
                    s.key = follow(s.key, *x, k_env);
                    *top = top.max(s.key);
                }
            }
        }
        for (at, (s, buf)) in self.strips.iter_mut().zip(outs.iter_mut()).enumerate() {
            let buf = &mut buf[..c];
            let shape = s.shaper.on();
            let gate = gating && s.gate.shut < 1.0;
            // A room mic's faders come after the room compressor (see `room_key`).
            let fader = s.user_gain * s.mic_gain;
            let g = s.gain * s.voice_gain * if s.room { 1.0 } else { fader };
            for (x, top) in buf.iter_mut().zip(loudest.iter()) {
                let mut v = *x;
                if gate {
                    v *= s.gate.gain(v, *top, k_env);
                }
                if s.delay > 0 {
                    s.line[s.pos] = v;
                    v = s.line[(s.pos + DELAY - s.delay) % DELAY];
                    s.pos = (s.pos + 1) % DELAY;
                }
                for (k, f) in s.voice[..s.voice_n].iter_mut() {
                    v = f.run(k, v);
                }
                for (k, f) in s.eq.iter_mut() {
                    v = f.run(k, v);
                }
                if let Some(comp) = &mut s.comp {
                    v *= comp.gain(v.abs());
                }
                for (k, f) in s.user.iter_mut() {
                    v = f.run(k, v);
                }
                if let Some(comp) = &mut s.squeeze {
                    v *= comp.gain(v.abs());
                }
                if shape {
                    v *= s.shaper.gain(v);
                }
                *x = v * g;
            }
            if let Some(m) = &mut self.meter {
                let k = if s.room { fader * self.room_level } else { 1.0 } as f64;
                m[at] += buf.iter().map(|x| (*x as f64) * (*x as f64)).sum::<f64>() * k * k;
            }
            if verb && s.send > 0.0 {
                let k = s.send * if s.room { fader } else { 1.0 };
                for i in 0..c {
                    send[i] += buf[i] * k;
                }
            }
            // What the compressors listen to: a heard mic at its own level, whatever its fader.
            if s.room {
                let heard = if fader != 0.0 { 1.0 } else { 0.0 };
                for i in 0..c {
                    let (a, b) = (buf[i] * s.pan[0], buf[i] * s.pan[1]);
                    kl[i] += a * heard;
                    kr[i] += b * heard;
                    rl[i] += a * fader;
                    rr[i] += b * fader;
                }
            } else {
                let own = if fader != 0.0 { 1.0 / fader.abs() } else { 0.0 };
                for i in 0..c {
                    let (a, b) = (buf[i] * s.pan[0], buf[i] * s.pan[1]);
                    l[i] += a;
                    r[i] += b;
                    bl[i] += a * own;
                    br[i] += b * own;
                }
            }
        }
        let hall = self.hall_wet > 0.0;
        for i in 0..c {
            // Crushed rooms: the size and sustain of a big live room, without the wash.
            let (mut a, mut b) = (rl[i], rr[i]);
            for (k, f) in self.room_eq[0].iter_mut() {
                a = f.run(k, a);
            }
            for (k, f) in self.room_eq[1].iter_mut() {
                b = f.run(k, b);
            }
            let (mut ka, mut kb) = (kl[i], kr[i]);
            for (side, v) in [&mut ka, &mut kb].into_iter().enumerate() {
                for (j, f) in self.room_key[side].iter_mut().enumerate() {
                    *v = f.run(&self.room_eq[side][j].0, *v);
                }
            }
            let g = self.room_comp.gain(ka.abs().max(kb.abs())) * self.room_level;
            a *= g;
            b *= g;
            if hall {
                let (ha, hb) = self.hall.run((a + b) * 0.5);
                a += ha * self.hall_wet;
                b += hb * self.hall_wet;
            }
            let (mut x, mut y) = (l[i] + a, r[i] + b);
            let (mut kx, mut ky) = (bl[i] + ka * g, br[i] + kb * g);
            // Glue on the whole kit, then a parallel smash under it for weight.
            let g = self.glue.gain(kx.abs().max(ky.abs()));
            x *= g;
            y *= g;
            kx *= g;
            ky *= g;
            let s = self.smash.gain(kx.abs().max(ky.abs())) * self.smash_level;
            x += x * s;
            y += y * s;
            // The plate after the compressors, so its tail is not pumped.
            if verb {
                let (a, b) = self.plate.run(send[i]);
                x += a * self.wet;
                y += b * self.wet;
            }
            // A little tape-style saturation rounds the peaks.
            l[i] = sat(x * self.out) * gain * self.trim;
            r[i] = sat(y * self.out) * gain * self.trim;
        }
    }
}

/// The reverb's return at full amount (measured on CrocellKit's rock beat).
const REVERB_GAIN: f32 = 3.4;

/// A delay line of up to its capacity, used at length `len`: `read(d)` is the sample written
/// `d` samples ago (1 = the last one).
struct Line {
    buf: Vec<f32>,
    i: usize,
    len: usize,
}

impl Line {
    fn new(cap: usize) -> Line {
        let cap = cap.max(2);
        Line { buf: vec![0.0; cap], i: 0, len: cap }
    }
    /// Uses `n` samples of it, cleared.
    fn set_len(&mut self, n: usize) {
        self.len = n.clamp(2, self.buf.len());
        self.buf.fill(0.0);
        self.i = 0;
    }
    #[inline]
    fn read(&self, d: usize) -> f32 {
        let n = self.len;
        self.buf[(self.i + n - d.clamp(1, n)) % n]
    }
    #[inline]
    fn write(&mut self, x: f32) {
        self.buf[self.i] = x;
        self.i = (self.i + 1) % self.len;
    }
    /// A plain delay: the oldest sample out, `x` in.
    #[inline]
    fn delay(&mut self, x: f32) -> f32 {
        let y = self.buf[self.i];
        self.write(x);
        y
    }
    #[inline]
    fn allpass(&mut self, g: f32, x: f32) -> f32 {
        let d = self.buf[self.i];
        let v = x - g * d;
        self.write(v);
        d + g * v
    }
}

/// How each kind of reverb is made: the tank's size (1 = Dattorro's plate), how loud the early
/// reflections are, whether a gate cuts the tail, and a trim so every kind is equally loud.
struct Kind {
    size: f32,
    early: f32,
    gated: bool,
    level: f32,
}

const KIND: [Kind; 5] = [
    Kind { size: 0.42, early: 0.9, gated: false, level: 0.59 },
    Kind { size: 1.0, early: 0.0, gated: false, level: 1.0 },
    Kind { size: 1.65, early: 0.35, gated: false, level: 0.94 },
    Kind { size: 0.72, early: 0.5, gated: false, level: 0.79 },
    Kind { size: 0.6, early: 0.7, gated: true, level: 0.72 },
];
const MAX_SIZE: f32 = 1.7;

/// Early reflections, ms (at size 1), left and right.
const EARLY: [[f32; 6]; 2] = [[7.1, 11.3, 17.9, 23.6, 31.2, 41.7], [8.3, 13.7, 19.4, 27.1, 35.8, 44.9]];

/// The tank's delays (samples at 29 761 Hz, Dattorro's rate): input diffusers, then each half's
/// all-pass, delay, all-pass, delay.
const DIFF: [f32; 4] = [142.0, 107.0, 379.0, 277.0];
const HALF_L: [f32; 4] = [672.0, 4453.0, 1800.0, 3720.0];
const HALF_R: [f32; 4] = [908.0, 4217.0, 2656.0, 3163.0];
const TAPS: [f32; 14] = [266.0, 2974.0, 1913.0, 1996.0, 1990.0, 187.0, 1066.0, 353.0, 3627.0, 1228.0, 2673.0, 2111.0, 335.0, 121.0];

/// The drum reverb: Dattorro's figure-eight tank (J. Dattorro, "Effect Design, Part 1", 1997),
/// sized per kind, with early reflections in front for the rooms and halls and a gate for the
/// 80s gated snare.
struct Verb {
    pre: Line,
    pre_d: usize,
    hp: (Coefs, Biquad),
    lp: (Coefs, Biquad),
    tilt: (Coefs, Biquad),
    early: Line,
    early_taps: [[usize; 6]; 2],
    early_level: f32,
    diff: [Line; 4],
    l: [Line; 4],
    r: [Line; 4],
    damp_l: f32,
    damp_r: f32,
    decay: f32,
    damp: f32,
    taps: [usize; 14],
    kind: usize,
    /// Gated: how long it stays open (samples), the countdown, a slow peak of the input to
    /// key from, and the gate's gain now.
    gate_hold: usize,
    gate_left: usize,
    key_peak: f32,
    gate: f32,
    sr: f32,
}

impl Verb {
    fn new(sr: f32) -> Verb {
        let k = sr / 29_761.0 * MAX_SIZE;
        let n = |x: f32| ((x * k) as usize).max(2) + 2;
        let mut v = Verb {
            pre: Line::new((0.1 * sr) as usize + 2),
            pre_d: 1,
            hp: (Coefs::highpass(sr, 250.0), Biquad::default()),
            lp: (Coefs::lowpass(sr, 8000.0), Biquad::default()),
            tilt: (Coefs::low_shelf(sr, 1500.0, 0.0), Biquad::default()),
            early: Line::new((0.05 * MAX_SIZE * sr) as usize + 2),
            early_taps: [[1; 6]; 2],
            early_level: 0.0,
            diff: DIFF.map(|x| Line::new(n(x))),
            l: HALF_L.map(|x| Line::new(n(x))),
            r: HALF_R.map(|x| Line::new(n(x))),
            damp_l: 0.0,
            damp_r: 0.0,
            decay: 0.5,
            damp: 0.3,
            taps: [1; 14],
            kind: usize::MAX,
            gate_hold: 1,
            gate_left: 0,
            key_peak: 0.0,
            gate: 0.0,
            sr,
        };
        let [_, d, p, t, kind] = REVERB_DEFAULT;
        v.set(kind as usize, d, p, t);
        v
    }

    /// Kind (index into [`KINDS`]), decay time (s; Gated: the gate's time), pre-delay (ms)
    /// and tone (0 dark … 1 bright).
    fn set(&mut self, kind: usize, decay_s: f32, pre_ms: f32, tone: f32) {
        let kind = kind.min(KIND.len() - 1);
        let kd = &KIND[kind];
        if kind != self.kind {
            // A new space: resize the tank and start it empty.
            self.kind = kind;
            let k = self.sr / 29_761.0 * kd.size;
            let n = |x: f32| ((x * k) as usize).max(2);
            for (line, x) in self.diff.iter_mut().zip(DIFF) {
                line.set_len(n(x));
            }
            for (line, x) in self.l.iter_mut().zip(HALF_L) {
                line.set_len(n(x));
            }
            for (line, x) in self.r.iter_mut().zip(HALF_R) {
                line.set_len(n(x));
            }
            self.taps = TAPS.map(n);
            self.early.set_len(self.early.buf.len());
            self.early_taps = EARLY.map(|side| side.map(|ms| ((ms * kd.size * 0.001 * self.sr) as usize).max(1)));
            self.early_level = kd.early;
            self.damp_l = 0.0;
            self.damp_r = 0.0;
            self.gate = 0.0;
            self.gate_left = 0;
        }
        // Each pass through a tank half's delay multiplies by `decay`, about every 0.18 s at
        // size 1. Gated: a long tail, cut by the gate.
        let t = if kd.gated { 2.5 } else { decay_s.clamp(0.2, 8.0) };
        self.decay = 0.001f32.powf(0.18 * kd.size / t).min(0.985);
        self.gate_hold = ((decay_s.clamp(0.05, 1.5)) * self.sr) as usize;
        let tone = tone.clamp(0.0, 1.0);
        self.damp = 0.65 - 0.6 * tone;
        self.lp.0 = Coefs::lowpass(self.sr, 4000.0 + 12000.0 * tone);
        // Past the middle the reverb also leans back below 1.5 kHz (up to 7 dB): a bright room
        // can then be turned up to fill the top without clouding the drums' body.
        self.tilt.0 = Coefs::low_shelf(self.sr, 1500.0, -14.0 * (tone - 0.5).max(0.0));
        self.pre_d = ((pre_ms.clamp(0.0, 100.0) * 0.001 * self.sr) as usize).max(1);
    }

    #[inline]
    fn run(&mut self, x: f32) -> (f32, f32) {
        self.pre.write(x);
        let mut v = self.pre.read(self.pre_d);
        v = self.hp.1.run(&self.hp.0, v);
        v = self.lp.1.run(&self.lp.0, v);
        v = self.tilt.1.run(&self.tilt.0, v);
        // Early reflections: a few discrete echoes off the walls, alternating in sign.
        let (mut el, mut er) = (0.0, 0.0);
        if self.early_level > 0.0 {
            self.early.write(v);
            let mut g = self.early_level;
            for j in 0..6 {
                el += self.early.read(self.early_taps[0][j]) * g;
                er += self.early.read(self.early_taps[1][j]) * g;
                g *= -0.82;
            }
        }
        v = self.diff[0].allpass(0.75, v);
        v = self.diff[1].allpass(0.75, v);
        v = self.diff[2].allpass(0.625, v);
        v = self.diff[3].allpass(0.625, v);
        // Each half is fed by the other's last delay.
        let into_l = v + self.r[3].read(self.r[3].len) * self.decay;
        let into_r = v + self.l[3].read(self.l[3].len) * self.decay;
        let (d, g) = (self.damp, self.decay);
        let half = |h: &mut [Line; 4], z: &mut f32, x: f32| {
            let a = h[0].allpass(-0.7, x);
            let b = h[1].delay(a);
            *z = b * (1.0 - d) + *z * d;
            let c = h[2].allpass(0.5, *z * g);
            h[3].delay(c);
        };
        half(&mut self.l, &mut self.damp_l, into_l);
        half(&mut self.r, &mut self.damp_r, into_r);
        let t = &self.taps;
        let (l, r) = (&self.l, &self.r);
        let yl = r[1].read(t[0]) + r[1].read(t[1]) - r[2].read(t[2]) + r[3].read(t[3]) - l[1].read(t[4]) - l[2].read(t[5]) - l[3].read(t[6]);
        let yr = l[1].read(t[7]) + l[1].read(t[8]) - l[2].read(t[9]) + l[3].read(t[10]) - r[1].read(t[11]) - r[2].read(t[12]) - r[3].read(t[13]);
        let (mut a, mut b) = (yl * 0.6 + el, yr * 0.6 + er);
        if KIND[self.kind].gated {
            // Opens on each hit (anything within 12 dB of the recent peaks), stays open for
            // the gate's time, then shuts in about 15 ms.
            let ax = x.abs();
            self.key_peak = (self.key_peak * (1.0 - 1.0 / self.sr)).max(ax);
            if ax > (self.key_peak * 0.25).max(1e-4) {
                self.gate_left = self.gate_hold;
            }
            let target = if self.gate_left > 0 { 1.0 } else { 0.0 };
            self.gate_left = self.gate_left.saturating_sub(1);
            let rate = if target > self.gate { 1.0 / (0.001 * self.sr) } else { 1.0 / (0.015 * self.sr) };
            self.gate += (target - self.gate).clamp(-rate, rate);
            a *= self.gate;
            b *= self.gate;
        }
        (a, b)
    }
}

/// The same reverb for a track's send: mono in, stereo out, all wet, every kind as loud.
pub struct SendReverb {
    verb: Verb,
    gain: f32,
}

/// A send at 0 dB puts the reverb about 6 dB under the track.
const SEND_GAIN: f32 = 0.63;

impl SendReverb {
    /// `kind` as in [`KINDS`]; `gain` is the send and the reverb's own level together.
    pub fn new(sr: f32, kind: usize, decay_s: f32, pre_ms: f32, tone: f32, gain: f32) -> SendReverb {
        let kind = kind.min(KIND.len() - 1);
        let mut verb = Verb::new(sr);
        verb.set(kind, decay_s, pre_ms, tone);
        SendReverb { verb, gain: gain * SEND_GAIN * KIND[kind].level }
    }

    /// Changes the reverb as it runs (a new kind starts from silence). Realtime-safe.
    pub fn set(&mut self, kind: usize, decay_s: f32, pre_ms: f32, tone: f32, gain: f32) {
        let kind = kind.min(KIND.len() - 1);
        self.verb.set(kind, decay_s, pre_ms, tone);
        self.gain = gain * SEND_GAIN * KIND[kind].level;
    }

    #[inline]
    pub fn run(&mut self, x: f32) -> (f32, f32) {
        let (a, b) = self.verb.run(x);
        (a * self.gain, b * self.gain)
    }
}

#[inline]
fn sat(x: f32) -> f32 {
    const D: f32 = 1.0;
    (x * D).tanh() / D
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gate_keeps_another_drums_spill_out_of_a_mic() {
        let ch: Vec<String> = ["SnareTop", "Tom1"].iter().map(|s| s.to_string()).collect();
        let render = |gate: f32| {
            let control = Control::new();
            let mut v = Settings::default();
            v.shape[2][5] = gate;
            v.mics[0] = [0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0];
            control.set_all(v);
            let mut m = DrumMix::new(&ch, 48_000.0, control);
            // A snare hit: loud in its own mic, 20 dB down in the tom's. The snare mic is muted.
            let hit: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.2).sin() * (-(i as f32) / 600.0).exp()).collect();
            let mut outs = vec![hit.clone(), hit.iter().map(|x| x * 0.1).collect()];
            // The gate shuts in the silence before the hit.
            let mut quiet = vec![vec![0.0f32; 24_000]; 2];
            let (mut l, mut r) = (vec![0.0; 24_000], vec![0.0; 24_000]);
            m.run(&mut quiet, &mut l, &mut r, 1.0);
            let (mut l, mut r) = (vec![0.0; 4800], vec![0.0; 4800]);
            m.run(&mut outs, &mut l, &mut r, 1.0);
            l.iter().map(|x| x * x).sum::<f32>()
        };
        assert!(render(1.0) < render(0.0) * 0.01, "{} {}", render(1.0), render(0.0));
        // The tom's own hit passes: it is the loudest mic.
        let control = Control::new();
        let mut v = Settings::default();
        v.shape[2][5] = 1.0;
        control.set_all(v);
        let hit: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * (-(i as f32) / 600.0).exp()).collect();
        let energy = |c: Arc<Control>| {
            let mut m = DrumMix::new(&ch, 48_000.0, c);
            let mut outs = vec![hit.iter().map(|x| x * 0.1).collect(), hit.clone()];
            let (mut l, mut r) = (vec![0.0; 4800], vec![0.0; 4800]);
            m.run(&mut outs, &mut l, &mut r, 1.0);
            l.iter().map(|x| x * x).sum::<f32>()
        };
        let (gated, open) = (energy(control), energy(Control::new()));
        assert!(gated > open * 0.8, "{gated} {open}");
    }

    #[test]
    fn roles_from_crocellkit_names() {
        assert_eq!(role("KDrumInside"), Role::KickIn);
        assert_eq!(role("KDrumOutside"), Role::KickOut);
        assert_eq!(role("KDrumDirect"), Role::KickDirect);
        assert_eq!(role("SnareDirect"), Role::SnareDirect);
        assert_eq!(role("SnareTop"), Role::SnareTop);
        assert_eq!(role("SnareBottom"), Role::SnareBottom);
        assert_eq!(role("FTom2"), Role::Tom);
        assert_eq!(role("Hihat"), Role::Hihat);
        assert_eq!(role("OHCenter"), Role::Overhead);
        assert_eq!(role("AmbLeft"), Role::Room);
        assert_eq!(role("Ride"), Role::Ride);
    }

    #[test]
    fn silence_stays_silent_and_hits_stay_bounded() {
        let ch: Vec<String> = ["KDrumInside", "KDrumOutside", "SnareTop", "AmbLeft"].iter().map(|s| s.to_string()).collect();
        let mut m = DrumMix::new(&ch, 48_000.0, Control::new());
        let mut outs = vec![vec![0.0f32; 256]; 4];
        let (mut l, mut r) = (vec![1.0; 256], vec![1.0; 256]);
        m.run(&mut outs, &mut l, &mut r, 1.0);
        assert!(l.iter().chain(&r).all(|v| *v == 0.0));
        for o in &mut outs {
            o[0] = 1.0;
        }
        m.run(&mut outs, &mut l, &mut r, 1.0);
        assert!(l.iter().chain(&r).all(|v| v.is_finite() && v.abs() <= 1.0));
    }

    #[test]
    fn the_kick_level_follows_the_control() {
        let ch: Vec<String> = ["KDrumOutside", "SnareTop"].iter().map(|s| s.to_string()).collect();
        let peak = |db_kick: f32| {
            let c = Control::new();
            let mut v = Settings::default();
            v.parts[0][0] = db_kick;
            c.set_all(v);
            let mut m = DrumMix::new(&ch, 48_000.0, c);
            let mut outs = vec![vec![0.0f32; 512]; 2];
            outs[0][0] = 0.01;
            let (mut l, mut r) = (vec![0.0; 512], vec![0.0; 512]);
            m.run(&mut outs, &mut l, &mut r, 1.0);
            l.iter().fold(0.0f32, |a, x| a.max(x.abs()))
        };
        assert!(peak(-12.0) < peak(0.0) * 0.5);
        assert_eq!(PARTS[part(role("SnareBottom"))], "Snare");
        assert_eq!(PARTS[part(role("Ride"))], "Cymbals");
    }

    #[test]
    fn a_muted_mic_is_silent_and_settings_survive_the_control() {
        let ch: Vec<String> = ["KDrumOutside", "SnareTop"].iter().map(|s| s.to_string()).collect();
        let c = Control::new();
        let mut v = Settings::default();
        v.mics[0] = [0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0];
        v.shape[1] = [6.0, -3.0, 380.0, -9.0, 2.0, 0.5, 0.3];
        v.bus = [-3.0, 2.0, 4.0, 0.5, 2.0];
        c.set_all(v);
        assert_eq!(c.get(), v);
        let mut m = DrumMix::new(&ch, 48_000.0, c);
        let mut outs = vec![vec![0.0f32; 512]; 2];
        outs[0][0] = 0.5;
        let (mut l, mut r) = (vec![0.0; 512], vec![0.0; 512]);
        m.run(&mut outs, &mut l, &mut r, 1.0);
        assert!(l.iter().chain(&r).all(|x| *x == 0.0));
    }

    #[test]
    fn a_bright_mic_model_keeps_more_top_than_a_ribbon() {
        // A 9 kHz tone on the hi-hat mic, through a C451 and then a Coles 4038.
        let top = |model: f32| {
            let ch = vec!["Hihat".to_string()];
            let c = Control::new();
            let mut v = Settings::default();
            v.mics[0][4] = model;
            c.set_all(v);
            let mut m = DrumMix::new(&ch, 48_000.0, c);
            let mut sum = 0.0;
            for b in 0..20 {
                let mut outs = vec![(0..512).map(|i| ((b * 512 + i) as f32 * 9000.0 / 48_000.0 * std::f32::consts::TAU).sin() * 0.05).collect::<Vec<f32>>()];
                let (mut l, mut r) = (vec![0.0; 512], vec![0.0; 512]);
                m.run(&mut outs, &mut l, &mut r, 1.0);
                if b >= 10 {
                    sum += l.iter().chain(&r).map(|x| x * x).sum::<f32>();
                }
            }
            sum
        };
        let (c451, coles) = (top(11.0), top(13.0));
        assert!(c451.is_finite() && coles > 0.0);
        assert!(c451 > coles * 4.0, "C451 {c451} vs 4038 {coles}");
    }

    #[test]
    fn squeeze_evens_hits_out_and_does_nothing_when_off() {
        assert!(squeeze(48_000.0, 0.0).is_none());
        // A hard and a soft hit, 14 dB apart, each held 300 ms: how far apart they come out.
        let spread = |amount: f32| {
            let mut c = squeeze(48_000.0, amount).unwrap();
            let mut out = [0.0f32; 2];
            for (o, level) in out.iter_mut().zip([0.25f32, 0.05]) {
                c.env = 0.0;
                let mut g = 1.0;
                for _ in 0..14_400 {
                    g = c.gain(level);
                }
                *o = 20.0 * (level * g).log10();
            }
            (out[0] - out[1], out[0])
        };
        let (light, light_level) = spread(0.3);
        let (hard, hard_level) = spread(1.0);
        assert!(light < 12.0 && hard < 4.0 && hard < light, "14 dB apart comes out {light:.1} and {hard:.1} dB apart");
        // A full hit keeps roughly its level (−12 dB in): the makeup covers what it loses.
        assert!((light_level + 12.0).abs() < 4.0 && (hard_level + 12.0).abs() < 9.0, "{light_level:.1} {hard_level:.1}");
    }

    #[test]
    fn attack_lifts_the_front_of_a_hit_and_sustain_its_ring() {
        // A hit: a burst that dies away over about 150 ms.
        let hit = |i: usize| (i as f32 * 0.2).sin() * (-(i as f32) / 2400.0).exp() * 0.3;
        let run = |attack: f32, sustain: f32| {
            let mut s = Shaper::new(48_000.0);
            s.attack_db = attack;
            s.sustain_db = sustain;
            let y: Vec<f32> = (0..24_000).map(|i| { let x = hit(i); x * s.gain(x) }).collect();
            let e = |a: usize, b: usize| y[a..b].iter().map(|v| v * v).sum::<f32>();
            (e(0, 480), e(9_600, 19_200))
        };
        let (front, ring) = run(0.0, 0.0);
        assert!(run(9.0, 0.0).0 > front * 2.0);
        assert!(run(-9.0, 0.0).0 < front * 0.6);
        assert!(run(0.0, 9.0).1 > ring * 2.0);
        assert!(run(0.0, -9.0).1 < ring * 0.6);
    }

    #[test]
    fn every_kind_rings_and_dies_away() {
        let energy = |p: &mut Verb, first: bool, n: usize| {
            let mut e = 0.0f64;
            for i in 0..n {
                let (a, b) = p.run(if first && i == 0 { 1.0 } else { 0.0 });
                assert!(a.is_finite() && b.is_finite());
                e += (a * a + b * b) as f64;
            }
            e
        };
        for (kind, name) in KINDS.iter().enumerate() {
            let gated = KIND[kind].gated;
            let mut p = Verb::new(48_000.0);
            p.set(kind, if gated { 0.3 } else { 1.5 }, 10.0, 0.5);
            let early = energy(&mut p, true, 24_000);
            let mid = energy(&mut p, false, 24_000);
            let late = energy(&mut p, false, 96_000);
            assert!(early > 0.0, "{name}");
            // The gated one is shut by then; the others still ring.
            assert!(if gated { mid == 0.0 } else { mid > 0.0 }, "{name}: mid {mid}");
            // About 60 dB down within the decay time and a bit: far quieter after 3 s.
            assert!(late < early * 1e-3, "{name}: early {early} late {late}");
        }
    }

    /// Noise that is the same every time.
    fn noise(n: usize, level: f32) -> Vec<f32> {
        let mut x = 0x2545_f491u32;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32 * 2.0 - 1.0) * level
            })
            .collect()
    }

    /// The room mics alone (noise in "AmbLeft") through a mix with `set`: the left output, and
    /// its level above 6 kHz, both in dB.
    fn room_out(set: impl Fn(&mut Settings)) -> (f32, f32) {
        let ch: Vec<String> = ["AmbLeft", "SnareTop"].iter().map(|s| s.to_string()).collect();
        let control = Control::new();
        let mut v = Settings::default();
        set(&mut v);
        control.set_all(v);
        let mut m = DrumMix::new(&ch, 48_000.0, control);
        let n = 48_000;
        let mut outs = vec![noise(n, 0.1), vec![0.0; n]];
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        m.run(&mut outs, &mut l, &mut r, 1.0);
        let rms = |x: &[f32]| 10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).max(1e-20).log10();
        let k = Coefs::highpass(48_000.0, 6000.0);
        let (mut f1, mut f2) = (Biquad::default(), Biquad::default());
        let top: Vec<f32> = l[n / 2..].iter().map(|x| f2.run(&k, f1.run(&k, *x))).collect();
        (rms(&l[n / 2..]), rms(&top))
    }

    #[test]
    fn a_room_fader_moves_the_room_by_what_it_says() {
        let at = |db: f32| room_out(|v| v.parts[5][0] = db).0;
        let (down, own, up) = (at(-6.0), at(0.0), at(6.0));
        assert!((up - own - 6.0).abs() < 0.6, "+6 dB on Room gave {:+.2} dB", up - own);
        assert!((own - down - 6.0).abs() < 0.6, "-6 dB on Room gave {:+.2} dB", down - own);
        // The mic's own fader too.
        let mic = room_out(|v| v.mics[0][0] = -12.0).0;
        assert!((own - mic - 12.0).abs() < 0.8, "-12 dB on a room mic gave {:+.2} dB", mic - own);
    }

    #[test]
    fn room_mics_further_back_are_darker_and_a_room_makes_them_longer() {
        let (_, near) = room_out(|v| v.bus[2] = 0.0);
        let (_, far) = room_out(|v| v.bus[2] = 12.0);
        assert!(near - far > 6.0, "12 m back took only {:.1} dB off the top", near - far);
        // A large room rings on after the mics stop hearing the kit.
        let tail = |size: f32| {
            let ch: Vec<String> = ["AmbLeft"].iter().map(|s| s.to_string()).collect();
            let control = Control::new();
            let mut v = Settings::default();
            v.bus[4] = size;
            control.set_all(v);
            let mut m = DrumMix::new(&ch, 48_000.0, control);
            let n = 48_000;
            let mut burst = noise(n, 0.1);
            burst[4800..].fill(0.0);
            let mut outs = vec![burst];
            let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
            m.run(&mut outs, &mut l, &mut r, 1.0);
            // Energy from 250 ms after the burst ends.
            l[4800 + 12_000..].iter().map(|x| x * x).sum::<f32>()
        };
        assert!(tail(0.0) < 1e-6, "the kit's own room has no added tail");
        assert!(tail(3.0) > 1e-3, "a large room rings on: {}", tail(3.0));
        assert!(tail(3.0) > tail(1.0) * 4.0, "a large room rings longer than a small one");
    }

    #[test]
    fn where_a_mic_stands_is_heard() {
        // Near and far: the body under 150 Hz.
        let at = |name: &str, d: f32, p: f32, hz: f32| mic_response(name, 0, d, p, &[hz])[0];
        for mic in ["SnareTop", "KDrumInside", "KDrumDirect", "Tom1"] {
            let swing = at(mic, -1.0, 0.0, 100.0) - at(mic, 1.0, 0.0, 100.0);
            assert!(swing > 6.0, "{mic}: near to far moved 100 Hz by {swing:.1} dB");
        }
        // Middle and edge: the stick against the ring.
        let tilt = |p: f32| at("SnareTop", 0.0, p, 4000.0) - at("SnareTop", 0.0, p, 700.0);
        assert!(tilt(-1.0) - tilt(1.0) > 8.0, "middle to edge tilted by {:.1} dB", tilt(-1.0) - tilt(1.0));
        // An overhead's height: its top.
        assert!(at("OHLeft", -1.0, 0.0, 10_000.0) - at("OHLeft", 1.0, 0.0, 10_000.0) > 8.0);
        // The kit's own place is the kit's own sound.
        for hz in [60.0, 500.0, 5000.0] {
            assert_eq!(at("SnareTop", 0.0, 0.0, hz), 0.0);
        }
        assert_eq!(place_words("SnareTop", 0.0, 0.0), "");
        assert!(!place_words("SnareTop", -1.0, 1.0).is_empty());
    }

    #[test]
    fn the_overhead_width_is_heard_wherever_the_overheads_were_put() {
        let ch: Vec<String> = ["OHLeft", "OHRight"].iter().map(|s| s.to_string()).collect();
        // How far to one side the left overhead lands, in dB, with the kit's own place and
        // with the mic put somewhere by hand.
        let lean = |width: f32, pan: f32| {
            let c = Control::new();
            let mut v = Settings::default();
            v.bus[3] = width;
            v.mics[0][3] = pan;
            c.set_all(v);
            let mut m = DrumMix::new(&ch, 48_000.0, c);
            let mut outs = vec![vec![0.0f32; 4096]; 2];
            for (j, x) in outs[0].iter_mut().enumerate() {
                *x = 0.1 * (j as f32 * 0.13).sin();
            }
            let (mut l, mut r) = (vec![0.0; 4096], vec![0.0; 4096]);
            m.run(&mut outs, &mut l, &mut r, 1.0);
            let e = |x: &[f32]| x.iter().map(|v| v * v).sum::<f32>().max(1e-12);
            (10.0 * (e(&l) / e(&r)).log10()).abs()
        };
        for pan in [2.0, 0.8, -0.8] {
            assert!(lean(1.0, pan) > 6.0, "wide, pan {pan}: leans {:.1} dB", lean(1.0, pan));
            assert!(lean(0.0, pan) < 0.5, "narrow, pan {pan}: leans {:.1} dB", lean(0.0, pan));
        }
    }

    #[test]
    fn every_mic_model_sounds_unlike_the_others() {
        let octaves = [125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0];
        let curve = |m: usize| mic_response("SnareTop", m, 0.0, 0.0, &octaves);
        for a in 1..=MIC_MODELS.len() {
            // Unlike the kit's own mic by 3 dB somewhere, and unlike every other model by 2 dB.
            let own = curve(a).iter().map(|x| x.abs()).fold(0.0f32, f32::max);
            assert!(own >= 3.0, "model {a} is within {own:.1} dB of the kit's own mic");
            for b in a + 1..=MIC_MODELS.len() {
                let apart = curve(a).iter().zip(curve(b)).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
                assert!(apart >= 2.0, "models {a} and {b} are within {apart:.1} dB of each other");
            }
        }
    }
}

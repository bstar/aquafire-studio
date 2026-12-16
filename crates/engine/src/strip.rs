//! A track's stack heard as it is changed.
//!
//! A track plays a copy of its audio made through its stack in the background
//! ([`crate::eq`]). While that copy is behind the settings (a knob is moving, or just
//! moved), the audio thread runs the stack itself over the track's audio as it was before
//! the stack: the group's tape, EQ and compressor, then the track's own, then its reverb
//! send. A change is heard on the next block, and the copy takes over again, with a short
//! fade, once it matches.
//!
//! The settings travel in the published [`RenderState`](crate::render::RenderState) and
//! nothing is allocated on the audio thread: the tape machines are made on a thread of
//! their own and handed in, and the reverb is made with the strip.

use crate::eq::Chain;
use crate::master::Comp;
use crate::render::RenderClip;
use crate::tape::Hiss;
use aquafire_studio_devices::dsp::{self, Biquad, Coefs};
use aquafire_studio_devices::fx::{Delay, DelayParams};
use aquafire_studio_model::eq::MAX_BANDS;
use aquafire_studio_model::{Compressor, Eq, Tape};
use aquafire_studio_plugins::drummix::SendReverb;
use aquafire_studio_plugins::tape::Tape as Machine;
use aquafire_studio_project::Audio;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Frames a tape machine runs unheard after it is switched in, so what was in it (nothing,
/// or audio from before) has gone through.
const PRIME: usize = 2048;
/// How long a strip plays on, fading out, once the kept audio matches.
pub(crate) const LEAVE: Duration = Duration::from_millis(60);
/// A strip no track has needed for this long is let go, with its machines.
pub(crate) const IDLE: Duration = Duration::from_secs(90);

/// A tape machine's settings as the audio thread applies them.
#[derive(Debug, Clone, PartialEq)]
pub struct TapeParams {
    pub controls: Vec<(&'static str, f32)>,
    /// The Level knob (linear).
    pub level: f32,
    /// The hiss (linear RMS; 0 is none).
    pub hiss: f32,
    pub key: u64,
}

/// One stack's settings: tape, then EQ, then compressor.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StageParams {
    pub tape: Option<TapeParams>,
    pub eq: Vec<Coefs>,
    pub comp: Option<Comp>,
    /// A gate between the EQ and the compressor (a track's own stage only).
    pub gate: Option<aquafire_studio_model::strip::Gate>,
}

impl StageParams {
    fn of(tape: &Tape, eq: &Eq, comp: &Compressor, sample_rate: u32) -> StageParams {
        StageParams {
            tape: tape.active().then(|| TapeParams { controls: crate::tape::settings(tape), level: 10f32.powf(tape.level_db / 20.0), hiss: tape.hiss_db().map_or(0.0, |db| 10f32.powf(db / 20.0)), key: tape.sound_key() }),
            eq: if eq.active() { dsp::eq_coefs(eq, sample_rate as f32) } else { Vec::new() },
            comp: comp.on.then(|| Comp::of(&comp.clamped(), sample_rate)),
            gate: None,
        }
    }
}

/// The reverb a send feeds, and how much of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SendParams {
    pub kind: usize,
    pub decay_s: f32,
    pub pre_ms: f32,
    pub tone: f32,
    pub gain: f32,
}

/// A whole strip's settings: the group's stack, the track's own, the send.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Params {
    pub stages: [StageParams; 2],
    pub send: Option<SendParams>,
    /// How wide the track is made, 0 to 1.
    pub spread: f32,
    pub echo: Option<DelayParams>,
    pub deess: Option<aquafire_studio_model::strip::DeEss>,
}

impl Params {
    pub fn of(c: &Chain, sample_rate: u32) -> Params {
        let group = c.group.as_ref().map(|g| StageParams::of(&g.tape, &g.eq, &g.comp, sample_rate)).unwrap_or_default();
        let mut own = StageParams::of(&c.tape, &c.eq, &c.post.comp, sample_rate);
        own.gate = c.post.gate;
        let send = c.post.send.as_ref().map(|(send, r)| SendParams { kind: r.kind.index(), decay_s: r.decay_s, pre_ms: r.predelay_ms, tone: r.tone, gain: send * 10f32.powf(r.level_db / 20.0) });
        Params { stages: [group, own], send, spread: c.post.spread, echo: c.post.echo.as_ref().map(|(e, bpm)| crate::eq::echo_params(e, *bpm, sample_rate)), deess: c.post.deess }
    }
}

struct StageRun {
    machine: Option<Machine>,
    /// The settings ([`TapeParams::key`]) the machine has.
    set: u64,
    /// The machine is in the path.
    engaged: bool,
    /// Frames it has run since it was switched in.
    warm: usize,
    hiss: Hiss,
    eq: [[Biquad; MAX_BANDS]; 2],
    /// The compressor's gain reduction (dB, 0 or less).
    reduction: f32,
    gate: crate::eq::Gater,
    /// What went into the machine and what came out (power, recent audio weighing most),
    /// and the gain that makes them match.
    power_in: f64,
    power_out: f64,
    age_s: f32,
    matched: f32,
}

impl StageRun {
    fn new(sample_rate: u32) -> StageRun {
        StageRun { machine: None, set: 0, engaged: false, warm: 0, hiss: Hiss::new(sample_rate), eq: Default::default(), reduction: 0.0, gate: Default::default(), power_in: 0.0, power_out: 0.0, age_s: 0.0, matched: 1.0 }
    }

    fn latency(&self, p: &StageParams) -> u64 {
        match (&p.tape, &self.machine) {
            (Some(_), Some(m)) => m.latency() as u64,
            _ => 0,
        }
    }

    /// True when the machine has just been switched in or out.
    fn run(&mut self, p: &StageParams, mono: bool, sr: f32, l: &mut [f32], r: &mut [f32]) -> Option<bool> {
        let n = l.len();
        let on = p.tape.is_some() && self.machine.is_some();
        let switched = (on != self.engaged).then_some(on);
        if switched.is_some() {
            self.engaged = on;
            self.warm = 0;
            self.set = 0;
        }
        if let (Some(tp), Some(m)) = (&p.tape, &mut self.machine) {
            if self.set != tp.key {
                for (k, v) in &tp.controls {
                    m.set(k, *v);
                }
                self.set = tp.key;
                self.age_s = 0.0;
            }
            let before = power(l, r);
            if m.stream(l, r) {
                let after = power(l, r);
                self.warm = self.warm.saturating_add(n);
                // Brought back to the loudness that went in, measured over what has played
                // (the last few seconds; less right after a knob moved, so it settles fast).
                if self.warm >= PRIME / 2 && before > 1e-8 * n as f64 {
                    self.age_s += n as f32 / sr;
                    let keep = (-(n as f32) / (self.age_s.clamp(0.3, 8.0) * sr)).exp() as f64;
                    self.power_in = self.power_in * keep + before;
                    self.power_out = self.power_out * keep + after;
                }
                let want = if self.power_in > 1e-9 && self.power_out > 1e-9 { (self.power_in / self.power_out).sqrt().clamp(0.1, 10.0) as f32 } else { self.matched };
                // Unheard, it goes straight to the match; heard, it glides there.
                let from = if self.warm <= PRIME { want } else { self.matched };
                let step = (want - from) / n.max(1) as f32;
                for k in 0..n {
                    let g = (from + step * k as f32) * tp.level;
                    l[k] *= g;
                    r[k] *= g;
                }
                self.matched = want;
                if tp.hiss > 0.0 {
                    self.hiss.add(tp.hiss, l, r);
                }
                if mono {
                    r.copy_from_slice(l);
                }
            }
        }
        for (i, c) in p.eq.iter().take(MAX_BANDS).enumerate() {
            let [a, b] = &mut self.eq;
            for x in l.iter_mut() {
                *x = a[i].run(c, *x);
            }
            for x in r.iter_mut() {
                *x = b[i].run(c, *x);
            }
        }
        if let Some(g) = &p.gate {
            self.gate.run(g, sr as u32, l, Some(&mut *r));
        }
        match &p.comp {
            Some(c) => {
                let floor = c.floor();
                for k in 0..n {
                    let g = c.step(floor, l[k].abs().max(r[k].abs()), &mut self.reduction);
                    l[k] *= g;
                    r[k] *= g;
                }
            }
            None => self.reduction = 0.0,
        }
        switched
    }
}

fn power(l: &[f32], r: &[f32]) -> f64 {
    l.iter().chain(r).map(|v| *v as f64 * *v as f64).sum()
}

/// A strip's state on the audio thread.
pub(crate) struct StripRun {
    stages: [StageRun; 2],
    verb: SendReverb,
    verb_set: Option<SendParams>,
    spread: crate::eq::Spread,
    deess: crate::eq::DeEsser,
    echo: Delay,
    /// The echo ran on the last block.
    echoing: bool,
    /// How much of the live sound is in (0 or less = the kept audio plays, 1 = all live).
    pub w: f32,
    epoch: u32,
    sample_rate: u32,
}

impl StripRun {
    /// A strip that has just come in again: it starts from the kept audio and from silence.
    pub fn enter(&mut self, epoch: u32) {
        if self.epoch == epoch {
            return;
        }
        self.epoch = epoch;
        self.w = 0.0;
        for s in &mut self.stages {
            s.engaged = false;
            s.eq = Default::default();
            s.reduction = 0.0;
            s.gate.clear();
        }
        self.echo.clear();
        self.echoing = false;
        self.deess.clear();
    }

    /// How many frames late the tape machines in the path bring the audio out.
    pub fn ahead(&self, p: &Params) -> u64 {
        self.stages.iter().zip(&p.stages).map(|(s, p)| s.latency(p)).sum()
    }

    /// Up to a block (1024 frames) through the strip, in place. A mono track's two sides
    /// stay the same until its reverb. Realtime-safe.
    pub fn process(&mut self, p: &Params, mono: bool, l: &mut [f32], r: &mut [f32]) {
        let sr = self.sample_rate as f32;
        for (s, sp) in self.stages.iter_mut().zip(&p.stages) {
            match s.run(sp, mono, sr, l, r) {
                // A machine switched in is heard once what was in it has gone through.
                Some(true) => self.w = self.w.min(-(PRIME as f32) / crate::live::FADE),
                Some(false) => self.w = self.w.min(0.0),
                None => {}
            }
        }
        if let Some(d) = &p.deess {
            self.deess.run(d, self.sample_rate, l, Some(&mut *r));
        }
        match &p.echo {
            Some(e) => {
                let mut dry = [0.0f32; 1024];
                for (l, r) in l.chunks_mut(1024).zip(r.chunks_mut(1024)) {
                    let n = l.len();
                    for i in 0..n {
                        dry[i] = (l[i] + r[i]) * 0.5;
                    }
                    self.echo.process(e, &dry[..n], l, r);
                }
                self.echoing = true;
            }
            None if self.echoing => {
                self.echo.clear();
                self.echoing = false;
            }
            None => {}
        }
        if p.spread > 0.0 {
            self.spread.run(p.spread, l, r);
        }
        if let Some(s) = p.send {
            if self.verb_set != Some(s) {
                self.verb.set(s.kind, s.decay_s, s.pre_ms, s.tone, s.gain);
                self.verb_set = Some(s);
            }
            for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                let (wl, wr) = self.verb.run((*a + *b) * 0.5);
                *a += wl;
                *b += wr;
            }
        }
    }
}

/// A track's stack, run by the audio thread.
pub struct LiveStrip {
    pub(crate) slot: Mutex<StripRun>,
}

impl std::fmt::Debug for LiveStrip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LiveStrip")
    }
}

/// A strip as a live tone uses it: after the tone, before the fader.
#[derive(Debug, Clone)]
pub struct Attached {
    pub params: Arc<Params>,
    pub run: Arc<LiveStrip>,
    pub epoch: u32,
}

/// Audio a strip plays: as it is before the stack, with the clips that play it.
#[derive(Debug, Clone)]
pub struct Part {
    pub audio: Arc<Audio>,
    pub clips: Vec<RenderClip>,
}

/// A track playing through its stack live.
#[derive(Debug, Clone)]
pub struct RenderStrip {
    pub owner: usize,
    pub gain: f32,
    pub pan: [f32; 2],
    /// The tracks in [`RenderState::tracks`](crate::render::RenderState) this stands in
    /// for, as bits by index.
    pub covers: u64,
    pub parts: Vec<Part>,
    pub mono: bool,
    pub params: Arc<Params>,
    pub run: Arc<LiveStrip>,
    pub epoch: u32,
    /// The kept audio matches again: this fades out under it.
    pub leaving: bool,
}

/// The engine's end of a track's live strip.
pub(crate) struct StripLive {
    pub run: Arc<LiveStrip>,
    /// A machine being made for each stage, and whether the stage has one.
    building: [Option<Receiver<Result<Machine, String>>>; 2],
    has: [bool; 2],
    failed: bool,
    sample_rate: u32,
    pub epoch: u32,
    /// It is in the published state.
    pub live: bool,
    pub leaving: Option<Instant>,
    pub used: Instant,
}

impl StripLive {
    pub fn new(sample_rate: u32) -> StripLive {
        let run = StripRun { stages: [StageRun::new(sample_rate), StageRun::new(sample_rate)], verb: SendReverb::new(sample_rate as f32, 0, 1.0, 0.0, 0.5, 0.0), spread: crate::eq::Spread::new(sample_rate), echo: Delay::new(sample_rate as f32), echoing: false, deess: Default::default(), verb_set: None, w: 0.0, epoch: 0, sample_rate };
        StripLive { run: Arc::new(LiveStrip { slot: Mutex::new(run) }), building: [None, None], has: [false; 2], failed: false, sample_rate, epoch: 0, live: false, leaving: None, used: Instant::now() }
    }

    /// Starts making the tape machines `p` needs and does not have.
    pub fn follow(&mut self, p: &Params) {
        for i in 0..2 {
            if p.stages[i].tape.is_none() || self.has[i] || self.building[i].is_some() || self.failed {
                continue;
            }
            let (tx, rx) = channel();
            let sr = self.sample_rate;
            if std::thread::Builder::new().name("live-tape".into()).spawn(move || drop(tx.send(Machine::load_live(sr)))).is_ok() {
                self.building[i] = Some(rx);
            } else {
                self.failed = true;
            }
        }
    }

    /// Hands the audio thread the machines that are made.
    pub fn poll(&mut self) {
        for i in 0..2 {
            let Some(rx) = &self.building[i] else { continue };
            match rx.try_recv() {
                Ok(Ok(m)) => {
                    if let Ok(mut s) = self.run.slot.lock() {
                        s.stages[i].machine = Some(m);
                        self.has[i] = true;
                    }
                    self.building[i] = None;
                }
                Ok(Err(e)) => {
                    log::warn!("live tape: {e} (the tape is heard once its copy is made)");
                    self.failed = true;
                    self.building[i] = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(_) => {
                    self.failed = true;
                    self.building[i] = None;
                }
            }
        }
    }

    /// It has faded out and can leave the published state.
    pub fn left(&self) -> bool {
        self.live && self.leaving.is_some_and(|t| t.elapsed() >= LEAVE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eq::{Post, Stage};
    use aquafire_studio_model::{BandKind, EqBand, Reverb};

    fn noise(n: usize) -> Vec<f32> {
        let mut x = 22_222u32;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((x >> 8) as f32 / (1u32 << 23) as f32 - 1.0) * 0.25
            })
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn live(chain: &Chain, src: &Audio, block: usize) -> (Vec<f32>, Vec<f32>, StripLive, f32) {
        let mut s = StripLive::new(src.sample_rate);
        let p = Params::of(chain, src.sample_rate);
        s.follow(&p);
        let t0 = Instant::now();
        while s.building.iter().any(Option::is_some) && t0.elapsed() < Duration::from_secs(20) {
            s.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        let (mut l, mut r) = (src.channels[0].clone(), src.channels.get(1).unwrap_or(&src.channels[0]).clone());
        let mono = src.channels.len() == 1;
        let t0 = Instant::now();
        {
            let mut run = s.run.slot.lock().unwrap();
            let n = l.len();
            for i in (0..n).step_by(block) {
                let e = (i + block).min(n);
                run.process(&p, mono, &mut l[i..e], &mut r[i..e]);
            }
        }
        let took = t0.elapsed().as_secs_f32();
        (l, r, s, took)
    }

    #[test]
    fn the_live_strip_sounds_like_the_copy_made_in_the_background() {
        let sr = 48_000u32;
        let src = Audio { sample_rate: sr, channels: vec![noise(sr as usize * 2)] };
        let eq = |hz: f32, db: f32| Eq { bands: vec![EqBand { kind: BandKind::Bell, hz, q: 1.0, db, on: true }], ..Default::default() };
        let comp = Compressor { on: true, threshold_db: -24.0, ratio: 4.0, ..Default::default() };
        let chain = Chain {
            group: Some(Stage { tape: Tape::default(), eq: eq(800.0, 6.0), comp }),
            tape: Tape::default(),
            eq: eq(3000.0, -9.0),
            post: Post { comp, send: Some((0.5, Reverb::default().clamped())), spread: 0.0, echo: None, deess: None, gate: None, swell: Vec::new() },
        };
        let want = crate::eq::run(&src, &chain);
        assert_eq!(want.channels.len(), 2);
        // In the small blocks an interface asks for, and in whole chunks.
        for block in [64, 1024] {
            let (l, r, _, _) = live(&chain, &src, block);
            let off = |a: &[f32], b: &[f32]| rms(&a.iter().zip(b).map(|(x, y)| x - y).collect::<Vec<_>>()) / rms(b);
            assert!(off(&l, &want.channels[0]) < 1e-4 && off(&r, &want.channels[1]) < 1e-4, "block {block}: {} {}", off(&l, &want.channels[0]), off(&r, &want.channels[1]));
        }
    }

    #[test]
    fn live_tape_keeps_the_level_and_keeps_up_with_playback() {
        if !aquafire_studio_plugins::tape::installed() {
            eprintln!("skipped: the tape plugin is not on LV2_PATH");
            return;
        }
        let sr = 48_000u32;
        let n = sr as usize * 6;
        let sine: Vec<f32> = (0..n).map(|i| (i as f32 * 220.0 * std::f32::consts::TAU / sr as f32).sin() * 0.4).collect();
        let src = Audio { sample_rate: sr, channels: vec![sine.clone(), sine.clone()] };
        let tape = Tape { on: true, drive: 0.8, saturation: 0.7, level_db: -6.0, ..Tape::default() };
        let chain = Chain { tape: tape.clone(), ..Default::default() };
        let (l, _, s, took) = live(&chain, &src, 64);
        assert!(s.has[1] && !s.failed, "the machine was made");
        let run = s.run.slot.lock().unwrap();
        let late = run.ahead(&Params::of(&chain, sr));
        eprintln!("live tape: {:.1}% of real time for one machine in blocks of 64, {late} frames late", took / 6.0 * 100.0);
        assert!((late as usize) < PRIME / 2, "the machine's delay ({late}) fits the frames it runs unheard");
        // After it has settled: the level that went in, less the Level knob.
        let ratio = rms(&l[n / 2..]) / rms(&sine[n / 2..]);
        assert!((ratio - 0.501).abs() < 0.03, "level {ratio}");
        let third = |v: &[f32]| {
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (i, x) in v.iter().enumerate() {
                let ph = i as f64 * 660.0 * std::f64::consts::TAU / sr as f64;
                re += *x as f64 * ph.cos();
                im += *x as f64 * ph.sin();
            }
            (re * re + im * im).sqrt() / v.len() as f64
        };
        assert!(third(&l[n / 2..]) > third(&sine[n / 2..]) * 50.0 + 1e-4, "the tape adds harmonics");
    }
}

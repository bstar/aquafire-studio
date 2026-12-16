//! Built-in devices: the guitar tone chain.
//!
//! ```text
//! guitar ─ input ─ comp ─ boost ─ phaser ─ pedal capture ─ amp capture ─ gate ─ EQ ─ cab A/B ─ output ─┬─ dry
//!            └──── gate detector (high-passed, so hum cannot hold it open) ┘          ├─ echo
//!                                                                                   └─ room
//! ```
//!
//! The dry path is where the spreader sits: it turns the mono guitar into a stereo pair (two
//! analog-delay voices, added on the left and subtracted on the right) before the echo and room.
//!
//! ```text
//! ```
//!
//! The chain is split in two. [`ToneHost`] lives with the engine: it loads captures and IRs,
//! turns a [`Tone`] into [`ToneParams`] (coefficients and gains, worked out off the audio
//! thread) and sends both over lock-free channels. [`ToneProcessor`] lives in the audio
//! callback, swaps in what arrives and renders; it never allocates, locks or frees (replaced
//! captures and IRs go back to the host to be dropped).

pub mod conv;
pub mod dsp;
pub mod fx;
pub mod pedals;
pub mod tuner;

use arc_swap::ArcSwap;
use conv::Convolver;
use dsp::{Biquad, Coefs, DcBlock, Ramp, db_to_gain};
use fx::{Delay, DelayParams, Reverb, ReverbParams, SpreadParams, Spreader};
use pedals::{CompParams, Compressor, Phaser, PhaserParams};
use aquafire_studio_model::eq::MAX_BANDS;
use aquafire_studio_model::tone::{CaptureLevel, NORMALIZE_TARGET_DB, Rig, Tone};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Largest chunk rendered at once (longer callbacks are split).
pub const MAX_BLOCK: usize = 2048;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}: {1}")]
    Nam(String, String),
    #[error("{file} was captured at {rate} Hz; Aquafire Studio runs at {want} Hz and cannot resample captures yet")]
    Rate { file: String, rate: f64, want: f32 },
    #[error(transparent)]
    Ir(#[from] conv::IrError),
    #[error("the audio thread is not taking changes (is audio running?)")]
    Busy,
}

/// What a capture says about itself (for the browser and for gain staging).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CaptureInfo {
    pub path: PathBuf,
    /// The author's name for it, else the file name.
    pub name: String,
    /// "Mesa/Boogie Mark IIC+", from the metadata when present.
    pub gear: Option<String>,
    pub gear_type: Option<String>,
    pub tone_type: Option<String>,
    pub modeled_by: Option<String>,
    pub loudness: Option<f32>,
    pub input_dbu: Option<f32>,
    pub output_dbu: Option<f32>,
    /// The capture already has a speaker cabinet in it (so a cab IR would be a second one).
    pub includes_cab: Option<bool>,
    pub architecture: String,
    pub sample_rate: f64,
}

impl CaptureInfo {
    pub fn calibrated(&self) -> bool {
        self.input_dbu.is_some()
    }
}

fn info_of(path: &Path, file: &nam_rs::NamModel) -> CaptureInfo {
    let m = file.metadata_typed();
    let gear = match (m.gear_make.as_deref(), m.gear_model.as_deref()) {
        (Some(a), Some(b)) => Some(format!("{a} {b}")),
        (Some(a), None) | (None, Some(a)) => Some(a.to_string()),
        _ => None,
    };
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    CaptureInfo {
        path: path.to_path_buf(),
        name: m.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or(stem),
        gear,
        gear_type: m.gear_type.clone(),
        tone_type: m.tone_type.clone(),
        modeled_by: m.modeled_by.clone(),
        loudness: m.loudness,
        input_dbu: m.input_level_dbu,
        output_dbu: m.output_level_dbu,
        includes_cab: m.includes_cab(),
        architecture: file.architecture.clone(),
        sample_rate: file.expected_sample_rate(),
    }
}

/// Reads a capture's metadata only (for the browser; no model is built).
pub fn probe_capture(path: &Path) -> Result<CaptureInfo, Error> {
    let file = nam_rs::NamModel::from_file(path).map_err(|e| Error::Nam(path.display().to_string(), e.to_string()))?;
    Ok(info_of(path, &file))
}

/// A capture built and warmed up, ready to swap in.
pub struct LoadedCapture {
    model: nam_rs::Model,
}

/// Loads and builds a `.nam` capture for `sr`, off the audio thread.
pub fn load_capture(path: &Path, sr: f32) -> Result<(Box<LoadedCapture>, CaptureInfo), Error> {
    let name = path.display().to_string();
    let file = nam_rs::NamModel::from_file(path).map_err(|e| Error::Nam(name.clone(), e.to_string()))?;
    let info = info_of(path, &file);
    if (info.sample_rate - sr as f64).abs() > 1.0 {
        return Err(Error::Rate { file: name, rate: info.sample_rate, want: sr });
    }
    let mut model = nam_rs::Model::from_nam(&file).map_err(|e| Error::Nam(name, e.to_string()))?;
    // Fill the receptive field so the first note does not start from a cold model.
    let mut warm = vec![0.0f32; model.receptive_field().max(1)];
    model.process_buffer(&mut warm);
    Ok((Box::new(LoadedCapture { model }), info))
}

/// Loads cab IRs and builds their convolvers: B is aligned to A when both are given.
/// Cab A and cab B, each loaded or empty.
pub type CabPair = (Option<Box<Convolver>>, Option<Box<Convolver>>);

pub fn load_cab(a: Option<&Path>, b: Option<&Path>, sr: u32) -> Result<CabPair, Error> {
    let ia = a.map(|p| conv::load_ir(p, sr)).transpose()?;
    let mut ib = b.map(|p| conv::load_ir(p, sr)).transpose()?;
    if let (Some(a), Some(b)) = (&ia, &mut ib) {
        conv::align(a, b);
    }
    Ok((ia.map(|h| Box::new(Convolver::new(&h))), ib.map(|h| Box::new(Convolver::new(&h)))))
}

/// What the audio thread swaps in. The replaced value comes back the same way to be dropped.
pub enum Swap {
    Pedal(Option<Box<LoadedCapture>>),
    Amp(Option<Box<LoadedCapture>>),
    CabA(Option<Box<Convolver>>),
    CabB(Option<Box<Convolver>>),
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SlotParams {
    pub on: bool,
    pub in_gain: f32,
    pub out_gain: f32,
}

/// A tone worked out for the audio thread.
#[derive(Debug, Clone, Copy, Default)]
pub struct ToneParams {
    pub input_gain: f32,
    pub gate_on: bool,
    pub gate_open: f32,
    pub gate_close: f32,
    pub gate_hold: u32,
    pub gate_release: f32,
    pub gate_attack: f32,
    /// How fast the detector's envelope falls (5 ms).
    pub gate_env: f32,
    pub detector: Coefs,
    pub comp: CompParams,
    pub phaser: PhaserParams,
    pub boost_on: bool,
    pub boost_gain: f32,
    pub boost_tight: Coefs,
    pub boost_mid: Coefs,
    pub pedal: SlotParams,
    pub amp: SlotParams,
    pub dc: f32,
    pub eq_on: bool,
    /// The bands, then the EQ's level out.
    pub eq: [Coefs; MAX_BANDS + 1],
    pub cab_on: bool,
    pub cab_a: f32,
    pub cab_b: f32,
    pub spread: SpreadParams,
    pub delay: DelayParams,
    pub reverb: ReverbParams,
    pub out_gain: f32,
    /// Monitoring level (0 when monitoring is off).
    pub monitor: f32,
}

/// The gear a tone is built on, as loaded now.
#[derive(Debug, Clone, Copy, Default)]
pub struct Loaded<'a> {
    pub pedal: Option<&'a CaptureInfo>,
    pub amp: Option<&'a CaptureInfo>,
    pub cab_a: bool,
    pub cab_b: bool,
}

/// dB a capture slot adds at its input: the rig's calibration against the capture's.
pub fn calibration_db(rig: &Rig, c: Option<&CaptureInfo>) -> f32 {
    match (rig.interface_dbu, c.and_then(|c| c.input_dbu)) {
        (Some(ours), Some(theirs)) => ours - theirs,
        _ => 0.0,
    }
}

/// dB a capture slot adds at its output for its level mode.
pub fn level_db(rig: &Rig, mode: CaptureLevel, c: Option<&CaptureInfo>) -> f32 {
    let Some(c) = c else { return 0.0 };
    match mode {
        CaptureLevel::Raw => 0.0,
        CaptureLevel::Normalized => c.loudness.map(|l| NORMALIZE_TARGET_DB - l).unwrap_or(0.0),
        CaptureLevel::Calibrated => match (c.output_dbu, rig.interface_dbu) {
            (Some(out), Some(ours)) => out - ours,
            _ => c.loudness.map(|l| NORMALIZE_TARGET_DB - l).unwrap_or(0.0),
        },
    }
}

impl ToneParams {
    pub fn build(tone: &Tone, rig: &Rig, gear: Loaded, bpm: f64, sr: f32) -> ToneParams {
        let slot = |s: &aquafire_studio_model::tone::Capture, info: Option<&CaptureInfo>| SlotParams {
            on: s.on,
            in_gain: db_to_gain(s.input_db + calibration_db(rig, info)),
            out_gain: db_to_gain(s.output_db + level_db(rig, s.level, info)),
        };
        let g = &tone.gate;
        let open = db_to_gain(g.threshold_db);
        let e = &tone.eq;
        let cab_blend = tone.cab.blend.clamp(0.0, 1.0);
        let (cab_a, cab_b) = match (gear.cab_a, gear.cab_b) {
            (true, true) => (1.0 - cab_blend, cab_blend),
            (true, false) => (1.0, 0.0),
            (false, true) => (0.0, 1.0),
            (false, false) => (0.0, 0.0),
        };
        let d = &tone.delay;
        let bpm = if bpm > 0.0 { bpm } else { 120.0 };
        let r = &tone.reverb;
        ToneParams {
            input_gain: db_to_gain(tone.input_db),
            gate_on: g.on,
            gate_open: open,
            // 6 dB of hysteresis so a note hovering at the threshold does not chatter.
            gate_close: open * 0.5,
            gate_hold: (g.hold_ms.max(0.0) * 0.001 * sr) as u32,
            gate_release: dsp::one_pole(sr, g.release_ms.max(1.0)),
            gate_attack: dsp::one_pole(sr, 0.3),
            gate_env: dsp::one_pole(sr, 5.0),
            detector: Coefs::highpass(sr, 120.0, 0.707),
            comp: CompParams::from(&tone.compressor, sr),
            phaser: PhaserParams::from(&tone.phaser, sr),
            boost_on: tone.boost.on,
            boost_gain: db_to_gain(tone.boost.level_db),
            boost_tight: Coefs::highpass(sr, tone.boost.tight_hz.clamp(20.0, 2000.0), 0.707),
            boost_mid: Coefs::peaking(sr, 720.0, 0.9, tone.boost.mid_db),
            pedal: slot(&tone.pedal, gear.pedal),
            amp: slot(&tone.amp, gear.amp),
            dc: dsp::dc_coef(sr),
            eq_on: e.on,
            eq: {
                // Each band keeps its place, so its filter keeps its state as others change.
                let mut eq = [Coefs::IDENTITY; MAX_BANDS + 1];
                if e.has_gain() {
                    eq[MAX_BANDS] = Coefs::gain(e.gain_db);
                }
                for (c, b) in eq.iter_mut().zip(&e.bands) {
                    if b.active() {
                        *c = dsp::band_coefs(&aquafire_studio_model::EqBand { hz: b.hz.min(sr * 0.45), ..*b }, sr);
                    }
                }
                eq
            },
            cab_on: tone.cab.on,
            cab_a,
            cab_b,
            spread: SpreadParams::from(&tone.spread, sr as f32),
            delay: DelayParams {
                on: d.on,
                samples: (d.beats.clamp(0.0625, 4.0) * 60.0 / bpm * sr as f64) as f32,
                feedback: d.feedback.clamp(0.0, 0.95),
                mix: d.mix.clamp(0.0, 1.0),
                tone: Coefs::lowpass(sr, d.high_cut_hz.clamp(500.0, 16_000.0), 0.707),
                stereo: false,
            },
            reverb: ReverbParams::from(r.on, r.size, r.damping, r.mix),
            out_gain: db_to_gain(tone.output_db),
            monitor: if rig.monitor { db_to_gain(rig.monitor_db) } else { 0.0 },
        }
    }
}

/// Levels for the UI, written by the audio thread (peaks since the last read, f32 bits).
#[derive(Debug)]
pub struct Meters {
    /// The tuner is listening: the audio thread sends the thinned input down the ring.
    tuner_on: AtomicBool,
    tuner_rx: std::sync::Mutex<rtrb::Consumer<f32>>,
    input: AtomicU32,
    output: AtomicU32,
    /// The amp capture's input (after Into the amp) and output (after Out of the amp).
    amp_in: AtomicU32,
    amp_out: AtomicU32,
    gate_open: AtomicBool,
    /// The compressor's gain reduction, dB (≤ 0, f32 bits of its magnitude).
    comp: AtomicU32,
    /// Callbacks that found the input port missing or silent are not errors; this just says
    /// whether the processor has run at all.
    running: AtomicBool,
}

impl Meters {
    /// The guitar's peak at the interface since the last call (linear, full scale = 1).
    pub fn take_input(&self) -> f32 {
        f32::from_bits(self.input.swap(0, Ordering::Relaxed))
    }

    pub fn take_output(&self) -> f32 {
        f32::from_bits(self.output.swap(0, Ordering::Relaxed))
    }

    /// Peaks into and out of the amp capture since the last call (linear; 0 when it's off).
    pub fn take_amp(&self) -> (f32, f32) {
        (f32::from_bits(self.amp_in.swap(0, Ordering::Relaxed)), f32::from_bits(self.amp_out.swap(0, Ordering::Relaxed)))
    }

    pub fn gate_open(&self) -> bool {
        self.gate_open.load(Ordering::Relaxed)
    }

    /// The compressor's deepest gain reduction since the last call, dB (≥ 0).
    pub fn take_compression(&self) -> f32 {
        f32::from_bits(self.comp.swap(0, Ordering::Relaxed))
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    /// Starts or stops sending the input to the tuner.
    pub fn listen_for_tuner(&self, on: bool) {
        self.tuner_on.store(on, Ordering::Relaxed);
    }

    /// Moves what the audio thread has sent for the tuner (the input at a quarter of the
    /// sample rate, see [`tuner::THIN`]) into `out`.
    pub fn drain_tuner(&self, out: &mut Vec<f32>) {
        out.clear();
        if let Ok(mut rx) = self.tuner_rx.lock() {
            while let Ok(v) = rx.pop() {
                out.push(v);
            }
        }
    }

    fn peak(slot: &AtomicU32, v: f32) {
        // Positive floats order like their bits.
        slot.fetch_max(v.to_bits(), Ordering::Relaxed);
    }
}

/// The engine's end.
pub struct ToneHost {
    tx: rtrb::Producer<Swap>,
    back: rtrb::Consumer<Swap>,
    params: Arc<ArcSwap<ToneParams>>,
    pub meters: Arc<Meters>,
    pub sample_rate: f32,
}

/// The audio thread's end.
pub struct ToneProcessor {
    rx: rtrb::Consumer<Swap>,
    back: rtrb::Producer<Swap>,
    params: Arc<ArcSwap<ToneParams>>,
    meters: Arc<Meters>,
    tuner_tx: rtrb::Producer<f32>,
    tuner_sum: f32,
    tuner_n: usize,
    pedal: Option<Box<LoadedCapture>>,
    amp: Option<Box<LoadedCapture>>,
    cab_a: Option<Box<Convolver>>,
    cab_b: Option<Box<Convolver>>,
    det: Biquad,
    env: f32,
    hold_left: u32,
    gate: f32,
    open: bool,
    comp: Compressor,
    phaser: Phaser,
    boost: [Biquad; 2],
    eq: [Biquad; MAX_BANDS + 1],
    dc: [DcBlock; 2],
    spread: Spreader,
    delay: Delay,
    reverb: Reverb,
    in_ramp: Ramp,
    out_ramp: Ramp,
    mon_l: Ramp,
    mon_r: Ramp,
    mono: Vec<f32>,
    gains: Vec<f32>,
    side: Vec<f32>,
}

/// Makes the two ends of a tone chain for a device running at `sr`.
pub fn tone_chain(sr: f32) -> (ToneHost, ToneProcessor) {
    let (tx, rx) = rtrb::RingBuffer::new(64);
    let (back_tx, back) = rtrb::RingBuffer::new(128);
    let params = Arc::new(ArcSwap::from_pointee(ToneParams::default()));
    let (tuner_tx, tuner_rx) = rtrb::RingBuffer::new(1 << 15);
    let meters = Arc::new(Meters {
        tuner_on: AtomicBool::new(false),
        tuner_rx: std::sync::Mutex::new(tuner_rx),
        input: AtomicU32::new(0),
        output: AtomicU32::new(0),
        amp_in: AtomicU32::new(0),
        amp_out: AtomicU32::new(0),
        gate_open: AtomicBool::new(false),
        comp: AtomicU32::new(0),
        running: AtomicBool::new(false),
    });
    let host = ToneHost { tx, back, params: params.clone(), meters: meters.clone(), sample_rate: sr };
    let proc = ToneProcessor {
        rx,
        back: back_tx,
        params,
        meters,
        tuner_tx,
        tuner_sum: 0.0,
        tuner_n: 0,
        pedal: None,
        amp: None,
        cab_a: None,
        cab_b: None,
        det: Biquad::default(),
        env: 0.0,
        hold_left: 0,
        gate: 0.0,
        open: false,
        comp: Compressor::default(),
        phaser: Phaser::default(),
        boost: Default::default(),
        eq: Default::default(),
        dc: Default::default(),
        spread: Spreader::new(sr),
        delay: Delay::new(sr),
        reverb: Reverb::new(sr),
        in_ramp: Ramp::new(0.0),
        out_ramp: Ramp::new(0.0),
        mon_l: Ramp::new(0.0),
        mon_r: Ramp::new(0.0),
        mono: vec![0.0; MAX_BLOCK],
        gains: vec![0.0; MAX_BLOCK],
        side: vec![0.0; MAX_BLOCK],
    };
    (host, proc)
}

impl ToneHost {
    pub fn set_params(&self, p: ToneParams) {
        self.params.store(Arc::new(p));
    }

    pub fn params(&self) -> ToneParams {
        **self.params.load()
    }

    /// Sends a capture or IR to the audio thread. What it replaced comes back to be dropped
    /// here, on a later call.
    pub fn send(&mut self, s: Swap) -> Result<(), Error> {
        self.collect();
        self.tx.push(s).map_err(|_| Error::Busy)
    }

    /// Drops what the audio thread handed back.
    pub fn collect(&mut self) {
        while self.back.pop().is_ok() {}
    }
}

impl ToneProcessor {
    fn take_swaps(&mut self) {
        while let Ok(s) = self.rx.pop() {
            let old = match s {
                Swap::Pedal(m) => {
                    self.dc[0] = DcBlock::default();
                    Swap::Pedal(std::mem::replace(&mut self.pedal, m))
                }
                Swap::Amp(m) => {
                    self.dc[1] = DcBlock::default();
                    Swap::Amp(std::mem::replace(&mut self.amp, m))
                }
                Swap::CabA(c) => Swap::CabA(std::mem::replace(&mut self.cab_a, c)),
                Swap::CabB(c) => Swap::CabB(std::mem::replace(&mut self.cab_b, c)),
            };
            // The return ring is twice the send ring, so this only fails if the host stopped
            // collecting; then leak rather than free on the audio thread.
            if let Err(rtrb::PushError::Full(v)) = self.back.push(old) {
                std::mem::forget(v);
            }
        }
    }

    /// Renders the guitar `input` through the tone into `l` and `r` (overwritten), at the
    /// monitoring level.
    pub fn process(&mut self, input: &[f32], l: &mut [f32], r: &mut [f32]) {
        self.take_swaps();
        self.meters.running.store(true, Ordering::Relaxed);
        if self.meters.tuner_on.load(Ordering::Relaxed) {
            for x in input {
                self.tuner_sum += x;
                self.tuner_n += 1;
                if self.tuner_n == tuner::THIN {
                    // A full ring means nobody is reading: the samples are simply dropped.
                    let _ = self.tuner_tx.push(self.tuner_sum / tuner::THIN as f32);
                    (self.tuner_sum, self.tuner_n) = (0.0, 0);
                }
            }
        }
        let p = **self.params.load();
        let mut i = 0;
        while i < input.len() {
            let n = (input.len() - i).min(MAX_BLOCK);
            self.chunk(&p, &input[i..i + n], &mut l[i..i + n], &mut r[i..i + n]);
            i += n;
        }
    }

    fn chunk(&mut self, p: &ToneParams, input: &[f32], l: &mut [f32], r: &mut [f32]) {
        let n = input.len();
        let mono = &mut self.mono[..n];
        let gains = &mut self.gains[..n];
        let mut peak = 0f32;
        // Input and the gate's detector (it listens before the chain, acts after the amp).
        for k in 0..n {
            let x = input[k];
            peak = peak.max(x.abs());
            mono[k] = x;
            let d = self.det.run(&p.detector, x * p.input_gain).abs();
            self.env = d.max(self.env * p.gate_env);
            if !p.gate_on || self.env > p.gate_open {
                self.open = true;
                self.hold_left = p.gate_hold;
            } else if self.env < p.gate_close {
                if self.hold_left > 0 {
                    self.hold_left -= 1;
                } else {
                    self.open = false;
                }
            }
            let (target, coef) = if self.open { (1.0, p.gate_attack) } else { (0.0, p.gate_release) };
            self.gate = target + (self.gate - target) * coef;
            gains[k] = self.gate;
        }
        Meters::peak(&self.meters.input, peak);
        self.meters.gate_open.store(self.open, Ordering::Relaxed);
        self.in_ramp.apply(p.input_gain, mono);
        self.comp.process(&p.comp, mono);
        // `0 - x`, not `-x`: −0.0 has its sign bit set and would beat every real value.
        Meters::peak(&self.meters.comp, 0.0 - self.comp.reduction_db);
        if p.boost_on {
            self.boost[0].process(&p.boost_tight, mono);
            self.boost[1].process(&p.boost_mid, mono);
            for s in mono.iter_mut() {
                *s *= p.boost_gain;
            }
        }
        self.phaser.process(&p.phaser, mono);
        let [dc0, dc1] = &mut self.dc;
        let peak_of = |m: &[f32]| m.iter().fold(0f32, |a, v| a.max(v.abs()));
        for (slot, cap, dc, meters) in [(&p.pedal, &mut self.pedal, dc0, None), (&p.amp, &mut self.amp, dc1, Some((&self.meters.amp_in, &self.meters.amp_out)))] {
            if let (true, Some(c)) = (slot.on, cap.as_mut()) {
                for s in mono.iter_mut() {
                    *s *= slot.in_gain;
                }
                if let Some((m, _)) = meters {
                    Meters::peak(m, peak_of(mono));
                }
                c.model.process_buffer(mono);
                dc.process(p.dc, mono);
                for s in mono.iter_mut() {
                    *s *= slot.out_gain;
                }
                if let Some((_, m)) = meters {
                    Meters::peak(m, peak_of(mono));
                }
            }
        }
        for (s, g) in mono.iter_mut().zip(gains.iter()) {
            *s *= g;
        }
        if p.eq_on {
            for (f, c) in self.eq.iter_mut().zip(&p.eq) {
                f.process(c, mono);
            }
        }
        if p.cab_on && (self.cab_a.is_some() || self.cab_b.is_some()) {
            let side = &mut self.side[..n];
            side.copy_from_slice(mono);
            match self.cab_a.as_mut() {
                Some(a) => {
                    a.process(mono);
                    for s in mono.iter_mut() {
                        *s *= p.cab_a;
                    }
                }
                None => mono.fill(0.0),
            }
            if let Some(b) = self.cab_b.as_mut() {
                b.process(side);
                for (m, s) in mono.iter_mut().zip(side.iter()) {
                    *m += s * p.cab_b;
                }
            }
        }
        self.out_ramp.apply(p.out_gain, mono);
        Meters::peak(&self.meters.output, mono.iter().fold(0f32, |a, v| a.max(v.abs())));
        l.copy_from_slice(mono);
        r.copy_from_slice(mono);
        self.spread.process(&p.spread, mono, l, r);
        self.delay.process(&p.delay, mono, l, r);
        self.reverb.process(&p.reverb, mono, l, r);
        self.mon_l.apply(p.monitor, l);
        self.mon_r.apply(p.monitor, r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aquafire_studio_model::tone::Rig;

    const SR: f32 = 48_000.0;

    fn run(proc: &mut ToneProcessor, input: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let (mut l, mut r) = (vec![0.0; input.len()], vec![0.0; input.len()]);
        for ((i, l), r) in input.chunks(64).zip(l.chunks_mut(64)).zip(r.chunks_mut(64)) {
            proc.process(i, l, r);
        }
        (l, r)
    }

    fn sine(n: usize, amp: f32) -> Vec<f32> {
        (0..n).map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / SR).sin() * amp).collect()
    }

    fn on() -> Rig {
        Rig { monitor: true, ..Default::default() }
    }

    fn quiet_tone() -> Tone {
        let mut t = Tone::default();
        t.eq.on = false;
        t
    }

    fn peak(v: &[f32]) -> f32 {
        v.iter().fold(0f32, |a, x| a.max(x.abs()))
    }

    #[test]
    fn compressor_turns_a_loud_note_down_and_reports_it() {
        let (host, mut proc) = tone_chain(SR);
        let mut t = quiet_tone();
        t.compressor = aquafire_studio_model::tone::Compressor { on: true, threshold_db: -30.0, ratio: 10.0, level_db: 0.0, ..Default::default() };
        host.set_params(ToneParams::build(&t, &on(), Loaded::default(), 120.0, SR));
        let (l, _) = run(&mut proc, &sine(24_000, 0.5));
        // −6 dBFS in, 24 dB over the threshold at 10:1: about −21.6 dB of reduction.
        let out = peak(&l[12_000..]);
        assert!(out < 0.5 * db_to_gain(-15.0), "peak {out}");
        assert!(host.meters.take_compression() > 15.0);
    }

    #[test]
    fn phaser_changes_the_sound_and_off_leaves_it_alone() {
        let x = sine(24_000, 0.2);
        let (host, mut proc) = tone_chain(SR);
        host.set_params(ToneParams::build(&quiet_tone(), &on(), Loaded::default(), 120.0, SR));
        let (dry, _) = run(&mut proc, &x);
        let (host2, mut proc2) = tone_chain(SR);
        let mut t = quiet_tone();
        t.phaser.on = true;
        t.phaser.rate_hz = 2.0;
        host2.set_params(ToneParams::build(&t, &on(), Loaded::default(), 120.0, SR));
        let (wet, _) = run(&mut proc2, &x);
        let diff = dry.iter().zip(&wet).skip(1000).fold(0f32, |a, (d, w)| a.max((d - w).abs()));
        assert!(diff > 0.02, "phaser did nothing: {diff}");
        assert!(wet.iter().all(|v| v.is_finite()) && peak(&wet) < 0.5);
    }

    #[test]
    fn the_spreader_makes_one_guitar_wide_and_off_leaves_it_in_the_middle() {
        // Several unrelated pitches, as a chord has: one pure tone can cancel against its own copy.
        let x: Vec<f32> = (0..48_000)
            .map(|i| [110.0f32, 277.0, 415.0, 659.0, 988.0].iter().map(|f| 0.05 * (std::f32::consts::TAU * f * i as f32 / SR).sin()).sum())
            .collect();
        let (host, mut proc) = tone_chain(SR);
        let mut t = quiet_tone();
        t.spread.on = true;
        host.set_params(ToneParams::build(&t, &on(), Loaded::default(), 120.0, SR));
        let (l, r) = run(&mut proc, &x);
        let side = l.iter().zip(&r).skip(8000).fold(0f32, |a, (l, r)| a.max((l - r).abs()));
        assert!(side > 0.05, "no width: {side}");
        assert!(l.iter().chain(&r).all(|v| v.is_finite()) && peak(&l) < 0.5 && peak(&r) < 0.5);
        // Both sides carry about the guitar's level: nothing got louder or thinner.
        let rms = |v: &[f32]| (v[8000..].iter().map(|s| s * s).sum::<f32>() / (v.len() - 8000) as f32).sqrt();
        let dry = rms(&x);
        for side in [rms(&l), rms(&r)] {
            assert!(side > dry * 0.5 && side < dry * 1.5, "{side} vs {dry}");
        }
        // In mono the voices cancel: what is left is the guitar, a little lower.
        let dry_gain = (0.6 * std::f32::consts::FRAC_PI_4).cos();
        for i in 8000..48_000 {
            assert!(((l[i] + r[i]) * 0.5 - x[i] * dry_gain).abs() < 2e-3, "{i}");
        }
        // Neither side leads: they are equally loud.
        assert!((rms(&l) - rms(&r)).abs() < dry * 0.25, "{} vs {}", rms(&l), rms(&r));
        // Off: mono again once it has faded out.
        t.spread.on = false;
        host.set_params(ToneParams::build(&t, &on(), Loaded::default(), 120.0, SR));
        let (l, r) = run(&mut proc, &x);
        assert_eq!(l[24_000..], r[24_000..]);
    }

    #[test]
    fn empty_chain_passes_the_guitar_and_the_gate_closes_on_silence() {
        let (host, mut proc) = tone_chain(SR);
        host.set_params(ToneParams::build(&quiet_tone(), &on(), Loaded::default(), 120.0, SR));
        let mut x = sine(24_000, 0.1);
        x.extend(std::iter::repeat_n(0.0, 24_000));
        // Hiss far below the threshold after the note.
        for (i, v) in x.iter_mut().enumerate().skip(24_000) {
            *v = if i % 2 == 0 { 1e-5 } else { -1e-5 };
        }
        let (l, r) = run(&mut proc, &x);
        assert_eq!(l, r);
        // After the ramps the note passes unchanged.
        for i in 2000..20_000 {
            assert!((l[i] - x[i]).abs() < 1e-3, "{i}: {} vs {}", l[i], x[i]);
        }
        // Well after the note ends, the gate has shut the hiss.
        assert!(l[46_500..].iter().all(|v| v.abs() < 1e-7));
        assert!(!host.meters.gate_open());
        assert!((host.meters.take_input() - 0.1).abs() < 1e-3);
    }

    #[test]
    fn monitoring_off_is_silent_and_level_follows_monitor_db() {
        let (host, mut proc) = tone_chain(SR);
        let rig = Rig { monitor: true, monitor_db: -6.0, ..Default::default() };
        host.set_params(ToneParams::build(&quiet_tone(), &rig, Loaded::default(), 120.0, SR));
        let x = sine(9600, 0.2);
        let (l, _) = run(&mut proc, &x);
        assert!((l[8000] - x[8000] * db_to_gain(-6.0)).abs() < 1e-3);
        let off = Rig { monitor: false, ..rig };
        host.set_params(ToneParams::build(&quiet_tone(), &off, Loaded::default(), 120.0, SR));
        let (l, _) = run(&mut proc, &x);
        assert!(l[200..].iter().all(|v| *v == 0.0));
    }

    #[test]
    fn cab_blend_mixes_two_irs_without_glitches() {
        let (mut host, mut proc) = tone_chain(SR);
        let a = Box::new(Convolver::new(&[1.0]));
        let b = Box::new(Convolver::new(&[0.0, 0.0, 0.0, 1.0]));
        host.send(Swap::CabA(Some(a))).unwrap();
        host.send(Swap::CabB(Some(b))).unwrap();
        let mut t = quiet_tone();
        t.cab.blend = 0.25;
        host.set_params(ToneParams::build(&t, &on(), Loaded { cab_a: true, cab_b: true, ..Default::default() }, 120.0, SR));
        let x = sine(4800, 0.3);
        let (l, _) = run(&mut proc, &x);
        for i in 1000..4800 {
            let want = 0.75 * x[i] + 0.25 * x[i - 3];
            assert!((l[i] - want).abs() < 1e-4);
        }
        // The swapped-out (empty) slots come back to the host to be dropped.
        host.send(Swap::CabB(None)).unwrap();
        run(&mut proc, &x[..64]);
        host.collect();
    }

    #[test]
    fn levels_follow_calibration_and_normalisation() {
        let info = CaptureInfo { loudness: Some(-8.0), input_dbu: Some(19.0), output_dbu: Some(10.0), ..Default::default() };
        let rig = Rig { interface_dbu: Some(12.0), ..Default::default() };
        assert_eq!(calibration_db(&rig, Some(&info)), -7.0);
        assert_eq!(level_db(&rig, CaptureLevel::Normalized, Some(&info)), -10.0);
        assert_eq!(level_db(&rig, CaptureLevel::Calibrated, Some(&info)), -2.0);
        assert_eq!(level_db(&rig, CaptureLevel::Raw, Some(&info)), 0.0);
        assert_eq!(calibration_db(&Rig::default(), Some(&info)), 0.0);
    }

    /// A one-cell LSTM: the smallest real `.nam` file.
    fn tiny_capture(dir: &Path) -> PathBuf {
        let weights: Vec<f32> = vec![0.5, 0.1, 0.5, 0.1, 0.5, 0.1, 0.5, 0.1, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let json = serde_json::json!({
            "version": "0.5.4",
            "architecture": "LSTM",
            "config": {"input_size": 1, "hidden_size": 1, "num_layers": 1},
            "weights": weights,
            "sample_rate": 48000,
            "metadata": {"name": "Tiny", "gear_make": "Test", "gear_model": "Cell", "gear_type": "amp", "loudness": -12.0}
        });
        let p = dir.join("tiny.nam");
        std::fs::write(&p, json.to_string()).unwrap();
        p
    }

    #[test]
    fn captures_load_with_their_metadata_and_run() {
        let dir = std::env::temp_dir().join(format!("aquafire-studio-nam-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = tiny_capture(&dir);
        let (cap, info) = match load_capture(&path, SR) {
            Ok(v) => v,
            Err(e) => panic!("{e}"),
        };
        assert_eq!(info.name, "Tiny");
        assert_eq!(info.gear.as_deref(), Some("Test Cell"));
        assert_eq!(info.includes_cab, Some(false));
        assert_eq!(probe_capture(&path).unwrap(), info);
        assert!(matches!(load_capture(&path, 44_100.0), Err(Error::Rate { .. })));
        let (mut host, mut proc) = tone_chain(SR);
        host.send(Swap::Amp(Some(cap))).unwrap();
        host.set_params(ToneParams::build(&quiet_tone(), &on(), Loaded { amp: Some(&info), ..Default::default() }, 120.0, SR));
        let x = sine(4800, 0.3);
        let (l, _) = run(&mut proc, &x);
        assert!(l.iter().all(|v| v.is_finite()));
        assert!(l[2000..].iter().any(|v| v.abs() > 1e-3));
        // The capture changed the sound.
        assert!(l[2000..].iter().zip(&x[2000..]).any(|(a, b)| (a - b).abs() > 1e-2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Opens every capture in the album library: `cargo test -p aquafire-studio-devices -- --ignored album_captures`.
    #[test]
    #[ignore]
    fn album_captures_open() {
        fn walk(d: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() { walk(&p, out) } else if p.extension().is_some_and(|x| x == "nam") { out.push(p) }
            }
        }
        let mut files = Vec::new();
        walk(&aquafire_studio_model::folders::library().join("amps"), &mut files);
        let mut bad = 0;
        for f in &files {
            match probe_capture(f) {
                Ok(i) => eprintln!("ok {} · {} · {} Hz · cab {:?}", i.name, i.architecture, i.sample_rate, i.includes_cab),
                Err(e) => { bad += 1; eprintln!("BAD {e}") }
            }
        }
        eprintln!("{} files, {bad} bad", files.len());
        assert_eq!(bad, 0);
    }

    /// Builds every album capture and times 64-frame blocks: `-- --ignored album_captures_run`.
    #[test]
    #[ignore]
    fn album_captures_run() {
        let root = aquafire_studio_model::folders::library().join("amps");
        for d in std::fs::read_dir(&root).unwrap().flatten() {
            let Some(f) = std::fs::read_dir(d.path()).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "nam")) else { continue };
            let (mut c, _) = load_capture(&f, 48000.0).unwrap();
            let mut buf = vec![0.1f32; 64];
            let t = std::time::Instant::now();
            for _ in 0..750 { c.model.process_buffer(&mut buf); } // 1 s of audio
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            eprintln!("{:>6.1}% of one core · {}", ms / 10.0, d.file_name().to_string_lossy());
            assert!(buf.iter().all(|x| x.is_finite()));
        }
    }
}

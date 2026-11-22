//! Audio I/O.
//!
//! STAR/FIRE is one JACK client on PipeWire's JACK. Its process callback renders the engine's
//! mix ([`starfire_engine::render::render_block`]) straight into the interface outputs.
//!
//! The Scarlett 2i2 must be in PipeWire's `pro-audio` profile: the default `HiFi` profile splits
//! input and output onto separate clocks, and the round trip then drifts 11–15 ms (see
//! `spikes/RESULTS.md`). [`ProfileGuard`] switches the card when the app starts and restores the
//! previous profile when it is dropped. The previous profile is also written to
//! `~/.local/state/starfire/card-profile`, so a crash can be undone on the next start.

pub mod diag;

use arc_swap::ArcSwap;
use starfire_devices::ToneProcessor;
use starfire_engine::record::Capture;
use starfire_engine::render::{RenderState, Transport, render_block_at, safety};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

pub const SCARLETT_CARD: &str = "alsa_card.usb-Focusrite_Scarlett_2i2_USB-00";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("JACK: {0}")]
    Jack(#[from] jack::Error),
    #[error("realtime time limit is 0 (would be killed); audio disabled, see the log")]
    RtLimit,
}

fn state_file() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).unwrap_or_else(|| std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".local/state"));
    base.join("starfire").join("card-profile")
}

/// The active profile of a PipeWire/Pulse card, from `pactl list cards`.
fn active_profile(card: &str) -> Option<String> {
    let out = Command::new("pactl").args(["list", "cards"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut in_card = false;
    for line in text.lines() {
        let l = line.trim();
        if let Some(name) = l.strip_prefix("Name: ") {
            in_card = name == card;
        } else if in_card
            && let Some(p) = l.strip_prefix("Active Profile: ") {
                return Some(p.to_string());
            }
    }
    None
}

fn set_profile(card: &str, profile: &str) -> bool {
    Command::new("pactl").args(["set-card-profile", card, profile]).status().map(|s| s.success()).unwrap_or(false)
}

/// Keeps a card in `pro-audio` while it lives.
pub struct ProfileGuard {
    card: String,
    restore: Option<String>,
}

impl ProfileGuard {
    /// Switches `card` to `pro-audio` if it is present and not already there.
    pub fn engage(card: &str) -> ProfileGuard {
        let mut guard = ProfileGuard { card: card.to_string(), restore: None };
        let Some(current) = active_profile(card) else {
            log::info!("{card} not present; leaving audio profiles alone");
            return guard;
        };
        let file = state_file();
        // A profile saved by a run that did not exit cleanly wins over "pro-audio".
        let saved = std::fs::read_to_string(&file).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let previous = if current == "pro-audio" { saved } else { Some(current.clone()) };
        if current != "pro-audio" {
            if set_profile(card, "pro-audio") {
                log::info!("{card}: {current} → pro-audio");
                // Give PipeWire a moment to create the new nodes.
                std::thread::sleep(Duration::from_millis(400));
            } else {
                log::warn!("{card}: could not switch to pro-audio; latency will drift");
                return guard;
            }
        }
        if let Some(p) = &previous {
            if let Some(dir) = file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&file, p);
        }
        guard.restore = previous;
        guard
    }

    pub fn is_pro_audio(&self) -> bool {
        active_profile(&self.card).as_deref() == Some("pro-audio")
    }
}

/// Puts back the profile saved by an earlier [`ProfileGuard::engage`] (for signal handlers and
/// crash recovery, where `Drop` does not run).
pub fn restore_saved_profile(card: &str) {
    if let Ok(p) = std::fs::read_to_string(state_file()) {
        let p = p.trim();
        if !p.is_empty() && set_profile(card, p) {
            let _ = std::fs::remove_file(state_file());
        }
    }
}

impl Drop for ProfileGuard {
    fn drop(&mut self) {
        if let Some(p) = &self.restore
            && set_profile(&self.card, p) {
                log::info!("{}: restored {p}", self.card);
                let _ = std::fs::remove_file(state_file());
            }
    }
}

/// The process's realtime CPU budget (RLIMIT_RTTIME, soft) in microseconds; `None` = unlimited.
/// PipeWire's realtime module sets it when it makes the audio thread realtime. If it is 0, the
/// kernel kills the app the first time the audio thread is caught running (see flake.nix).
pub fn rt_time_limit_us() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/limits").ok()?;
    let line = text.lines().find(|l| l.starts_with("Max realtime timeout"))?;
    line.split_whitespace().nth(3).and_then(|v| v.parse().ok())
}

/// What the status bar shows.
#[derive(Debug, Clone, Default)]
pub struct Status {
    pub running: bool,
    pub device: String,
    pub sample_rate: u32,
    pub buffer: u32,
    pub xruns: usize,
    /// Slowest callback since the last reset, microseconds.
    pub max_callback_us: u64,
    /// Callbacks that used more than 75% of their period since the last reset.
    pub late_callbacks: usize,
    pub callbacks: u64,
    pub error: Option<String>,
}

/// Round-trip latency (output jack → input jack, what a recording is shifted by).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Latency {
    pub buffer_frames: u32,
    pub round_trip_frames: u32,
    /// True when this buffer size was measured with a loopback cable; otherwise estimated.
    pub measured: bool,
}

impl Latency {
    /// PipeWire's JACK layer reports 1024 frames for every port whatever the buffer, so the
    /// numbers come from loopback measurements on the Scarlett in pro-audio
    /// (`starfire-cli glitch-test`, 2026-11-21): 64 → 165 frames, 128 → 299 frames. Other sizes
    /// use the fit: two buffers plus about 40 frames of converter and USB delay.
    pub fn for_buffer(buffer: u32) -> Latency {
        let (round_trip_frames, measured) = match buffer {
            64 => (165, true),
            128 => (299, true),
            b => (2 * b + 40, false),
        };
        Latency { buffer_frames: buffer, round_trip_frames, measured }
    }

    pub fn ms(frames: u32, rate: u32) -> f64 {
        frames as f64 / rate.max(1) as f64 * 1000.0
    }
}

struct Shared {
    xruns: AtomicUsize,
    buffer: AtomicU32,
    max_ns: AtomicU64,
    late: AtomicUsize,
    cycles: AtomicU64,
    rate: AtomicU32,
}

struct Notes(Arc<Shared>);

impl jack::NotificationHandler for Notes {
    fn xrun(&mut self, _: &jack::Client) -> jack::Control {
        self.0.xruns.fetch_add(1, Ordering::Relaxed);
        jack::Control::Continue
    }
}

impl jack::ProcessHandler for Process {
    fn process(&mut self, _: &jack::Client, ps: &jack::ProcessScope) -> jack::Control {
        let started = std::time::Instant::now();
        let state = self.render.load();
        let l = self.out_l.as_mut_slice(ps);
        let r = self.out_r.as_mut_slice(ps);
        let recording = self.capture.is_some() && self.guitar.is_some() && self.transport.recording() && l.len() <= self.positions.len();
        let n_out = l.len();
        render_block_at(&state, &self.transport, l, r, if recording { Some(&mut self.positions[..n_out]) } else { None });
        if !recording && let Some(c) = self.capture.as_mut() {
            c.idle();
        }
        if let (Some(tone), Some(port)) = (self.tone.as_mut(), self.guitar.as_ref()) {
            // Flush denormals: a gate tail or a decaying reverb would otherwise crawl.
            #[cfg(target_arch = "x86_64")]
            #[allow(deprecated)]
            // SAFETY: only sets the flush-to-zero and denormals-are-zero bits of this thread's MXCSR.
            unsafe {
                use std::arch::x86_64::{_mm_getcsr, _mm_setcsr};
                _mm_setcsr(_mm_getcsr() | 0x8040);
            }
            let input = port.as_slice(ps);
            let n = input.len().min(self.tone_l.len());
            let (tl, tr) = (&mut self.tone_l[..n], &mut self.tone_r[..n]);
            tone.process(&input[..n], tl, tr);
            if recording && let Some(c) = self.capture.as_mut() {
                let lat = Latency::for_buffer(n as u32).round_trip_frames as usize;
                c.push_block(&self.positions[..n], &input[..n], tl, tr, lat);
            }
            // The guitar is heard at the listening volume, after the mix's own limiter.
            let vol = self.transport.volume_gain();
            for i in 0..n {
                l[i] = safety(l[i] + tl[i] * vol);
                r[i] = safety(r[i] + tr[i] * vol);
            }
        }
        let ns = started.elapsed().as_nanos() as u64;
        let sh = &self.shared;
        sh.cycles.fetch_add(1, Ordering::Relaxed);
        if ns > sh.max_ns.load(Ordering::Relaxed) {
            sh.max_ns.store(ns, Ordering::Relaxed);
        }
        let period_ns = l.len() as u64 * 1_000_000_000 / sh.rate.load(Ordering::Relaxed).max(1) as u64;
        if ns * 4 > period_ns * 3 {
            sh.late.fetch_add(1, Ordering::Relaxed);
        }
        jack::Control::Continue
    }

    fn buffer_size(&mut self, _: &jack::Client, size: jack::Frames) -> jack::Control {
        self.shared.buffer.store(size, Ordering::Relaxed);
        jack::Control::Continue
    }
}

struct Process {
    out_l: jack::Port<jack::AudioOut>,
    out_r: jack::Port<jack::AudioOut>,
    guitar: Option<jack::Port<jack::AudioIn>>,
    tone: Option<ToneProcessor>,
    tone_l: Vec<f32>,
    tone_r: Vec<f32>,
    /// Recording: the song frame each output sample played, and where the input goes.
    positions: Vec<u64>,
    capture: Option<Capture>,
    render: Arc<ArcSwap<RenderState>>,
    transport: Arc<Transport>,
    shared: Arc<Shared>,
}

/// The running audio client. Dropping it stops audio.
pub struct Audio {
    client: Option<jack::AsyncClient<Notes, Process>>,
    shared: Arc<Shared>,
    device: String,
    sample_rate: u32,
    error: Option<String>,
    /// The capture port the guitar input is connected to, if any.
    guitar_port: Option<String>,
}

/// The guitar side of [`Audio::start`]: the tone chain and which capture port to listen to (a
/// regex over JACK port names).
pub struct Guitar {
    pub tone: ToneProcessor,
    pub port: String,
    /// Where recordings go (see [`starfire_engine::record`]).
    pub capture: Option<Capture>,
}

impl Audio {
    /// Starts the JACK client and connects it to the interface (Scarlett Pro Audio outputs when
    /// present, otherwise the first physical playback ports). Never fails: without audio the app
    /// still runs and the status says why.
    pub fn start(render: Arc<ArcSwap<RenderState>>, transport: Arc<Transport>, frames: u32, guitar: Option<Guitar>) -> Audio {
        let shared = Arc::new(Shared { xruns: AtomicUsize::new(0), buffer: AtomicU32::new(0), max_ns: AtomicU64::new(0), late: AtomicUsize::new(0), cycles: AtomicU64::new(0), rate: AtomicU32::new(48_000) });
        match Self::try_start(render, transport, frames, shared.clone(), guitar) {
            Ok((client, device, rate, guitar_port)) => Audio { client: Some(client), shared, device, sample_rate: rate, error: None, guitar_port },
            Err(e) => {
                log::error!("audio: {e}");
                Audio { client: None, shared, device: String::new(), sample_rate: 0, error: Some(e.to_string()), guitar_port: None }
            }
        }
    }

    #[allow(clippy::type_complexity)]
    fn try_start(render: Arc<ArcSwap<RenderState>>, transport: Arc<Transport>, frames: u32, shared: Arc<Shared>, guitar: Option<Guitar>) -> Result<(jack::AsyncClient<Notes, Process>, String, u32, Option<String>), Error> {
        // PipeWire's JACK takes the period from here when the client connects.
        // SAFETY: called once at startup before audio or other threads read the environment.
        unsafe { std::env::set_var("PIPEWIRE_QUANTUM", format!("{frames}/48000")) };
        let (client, _) = jack::Client::new("starfire", jack::ClientOptions::NO_START_SERVER)?;
        let rate = client.sample_rate();
        let out_l = client.register_port("out_L", jack::AudioOut::default())?;
        let out_r = client.register_port("out_R", jack::AudioOut::default())?;
        shared.buffer.store(client.buffer_size(), Ordering::Relaxed);
        let (guitar_in, tone, pattern, capture) = match guitar {
            Some(g) => (Some(client.register_port("guitar_in", jack::AudioIn::default())?), Some(g.tone), Some(g.port), g.capture),
            None => (None, None, None, None),
        };
        // Room for the largest period PipeWire will hand us; longer ones are cut (never seen).
        let process = Process { out_l, out_r, guitar: guitar_in, tone, tone_l: vec![0.0; 8192], tone_r: vec![0.0; 8192], positions: vec![0; 8192], capture, render, transport, shared: shared.clone() };
        let active = client.activate_async(Notes(shared), process)?;
        let c = active.as_client();
        let me = c.name().to_string();
        let audio_in = |p: &str| p.contains("audio");
        let mut targets: Vec<String> = c.ports(Some("Scarlett.*Pro:playback_AUX[01]"), None, jack::PortFlags::IS_INPUT).into_iter().filter(|p| audio_in(p) || p.contains("AUX")).collect();
        targets.sort();
        let device = if targets.len() >= 2 {
            "Scarlett 2i2 (Pro Audio)".to_string()
        } else {
            targets = c.ports(None, Some("32 bit float mono audio"), jack::PortFlags::IS_INPUT | jack::PortFlags::IS_PHYSICAL);
            targets.truncate(2);
            targets.first().map(|p| p.split(':').next().unwrap_or(p).to_string()).unwrap_or_else(|| "no output".into())
        };
        for (src, dst) in [format!("{me}:out_L"), format!("{me}:out_R")].iter().zip(targets.iter()) {
            if let Err(e) = c.connect_ports_by_name(src, dst) {
                log::warn!("connect {src} → {dst}: {e}");
            }
        }
        let mut guitar_port = None;
        if let Some(pattern) = pattern {
            let mut sources = c.ports(Some(&pattern), None, jack::PortFlags::IS_OUTPUT);
            if sources.is_empty() {
                sources = c.ports(None, Some("32 bit float mono audio"), jack::PortFlags::IS_OUTPUT | jack::PortFlags::IS_PHYSICAL);
            }
            sources.sort();
            if let Some(src) = sources.first() {
                match c.connect_ports_by_name(src, &format!("{me}:guitar_in")) {
                    Ok(()) => guitar_port = Some(src.clone()),
                    Err(e) => log::warn!("connect {src} → guitar_in: {e}"),
                }
            } else {
                log::warn!("no capture port for the guitar ({pattern})");
            }
        }
        // Give the realtime module a moment, then check it left a usable budget.
        std::thread::sleep(Duration::from_millis(300));
        if let Some(0) = rt_time_limit_us() {
            log::error!("the realtime time limit (RLIMIT_RTTIME) is 0: the kernel will kill STAR/FIRE; run it from `nix develop` (its PipeWire config fixes this)");
            return Err(Error::RtLimit);
        }
        Ok((active, device, rate, guitar_port))
    }

    pub fn status(&self) -> Status {
        Status {
            running: self.client.is_some(),
            device: self.device.clone(),
            sample_rate: self.sample_rate,
            buffer: self.shared.buffer.load(Ordering::Relaxed),
            xruns: self.shared.xruns.load(Ordering::Relaxed),
            max_callback_us: self.shared.max_ns.load(Ordering::Relaxed) / 1000,
            late_callbacks: self.shared.late.load(Ordering::Relaxed),
            callbacks: self.shared.cycles.load(Ordering::Relaxed),
            error: self.error.clone(),
        }
    }

    /// The capture port the guitar comes in on.
    pub fn guitar_port(&self) -> Option<&str> {
        self.guitar_port.as_deref()
    }

    /// Asks PipeWire for a different period (frames per callback).
    pub fn set_buffer(&self, frames: u32) {
        if let Some(c) = &self.client
            && let Err(e) = c.as_client().set_buffer_size(frames)
        {
            log::warn!("buffer size {frames}: {e}");
        }
    }

    /// Clears the xrun and timing counters.
    pub fn reset_counters(&self) {
        self.shared.xruns.store(0, Ordering::Relaxed);
        self.shared.max_ns.store(0, Ordering::Relaxed);
        self.shared.late.store(0, Ordering::Relaxed);
        self.shared.cycles.store(0, Ordering::Relaxed);
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        if let Some(c) = self.client.take() {
            let _ = c.deactivate();
        }
    }
}

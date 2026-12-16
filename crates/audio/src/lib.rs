//! Audio I/O.
//!
//! Aquafire Studio is one JACK client on PipeWire's JACK. Its process callback renders the engine's
//! mix ([`aquafire_studio_engine::render::render_block`]) straight into the interface outputs.
//!
//! The Scarlett 2i2 must be in PipeWire's `pro-audio` profile: the default `HiFi` profile splits
//! input and output onto separate clocks, and the round trip then drifts 11–15 ms (see
//! `spikes/RESULTS.md`). [`ProfileGuard`] switches the card when the app starts and restores the
//! previous profile when it is dropped. The previous profile is also written to
//! `~/.local/state/aquafire-studio/card-profile`, so a crash can be undone on the next start.

pub mod diag;

use arc_swap::ArcSwap;
use aquafire_studio_devices::ToneProcessor;
use aquafire_studio_engine::record::Capture;
use aquafire_studio_engine::render::{RenderState, Transport, render_block_full, safety};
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
    base.join("aquafire-studio").join("card-profile")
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
    /// (`aquafire-studio-cli glitch-test`, 2026-11-21): 64 → 165 frames, 128 → 299 frames. Other sizes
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
        // Keyboard MIDI: note-ons, as drum hits; a key coming up as velocity 0 (keyboard tracks
        // hold their notes, drums take no notice).
        self.midi_events.clear();
        if let Some(port) = &self.midi_in {
            for m in port.iter(ps) {
                if let [st, key, vel, ..] = *m.bytes
                    && (st & 0xf0 == 0x90 || st & 0xf0 == 0x80)
                    && self.midi_events.len() < self.midi_events.capacity()
                {
                    let vel = if st & 0xf0 == 0x80 { 0 } else { vel & 0x7f };
                    self.midi_events.push(aquafire_studio_plugins::Event { at: (m.time as usize).min(n_out.saturating_sub(1)) as u32, data: [0x99, key & 0x7f, vel] });
                }
            }
        }
        let want_positions = (recording || !state.midi.is_empty()) && n_out <= self.positions.len();
        render_block_full(&state, &self.transport, l, r, if want_positions { Some(&mut self.positions[..n_out]) } else { None }, &self.midi_events);
        // Recording a MIDI track: each note at the song frame the player heard when they hit it
        // (one round trip back: the block's input wait plus the output's way to the ears).
        if self.transport.recording() && want_positions && let Some(tx) = self.midi_rec.as_mut() {
            let lat = Latency::for_buffer(n_out as u32).round_trip_frames as u64;
            // A note played just before the pass starts is kept (see MidiPlacer).
            self.midi_placer.block(&self.positions[..n_out], self.midi_events.iter().map(|e| (e.at as usize, e.data[1], e.data[2])), lat, |f, key, vel| {
                let _ = tx.push((f, key, vel));
            });
        }
        if !self.transport.recording() {
            self.midi_placer.idle();
        }
        if !recording && let Some(c) = self.capture.as_mut() {
            c.idle();
        }
        let line = self.line.as_ref().filter(|_| self.transport.line_in() != 0);
        if let Some(port) = line {
            // A microphone or line: recorded and heard as it is, in the middle.
            let input = port.as_slice(ps);
            let n = input.len().min(self.tone_l.len());
            self.transport.line_peak(input[..n].iter().fold(0f32, |a, x| a.max(x.abs())));
            if recording && let Some(c) = self.capture.as_mut() {
                let lat = Latency::for_buffer(n as u32).round_trip_frames as usize;
                c.push_block(&self.positions[..n], &input[..n], &input[..n], &input[..n], lat);
            }
            let vol = self.transport.volume_gain() * self.transport.line_gain();
            if vol > 0.0 {
                for i in 0..n {
                    l[i] = safety(l[i] + input[i] * vol);
                    r[i] = safety(r[i] + input[i] * vol);
                }
            }
        } else if let (Some(tone), Some(port)) = (self.tone.as_mut(), self.guitar.as_ref()) {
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
        // The headphone tuning: last, on everything that is heard.
        self.transport.phones.run(state.sample_rate, l, r);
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
    /// The input recorded as it is (a microphone) while a track that asks for one is armed.
    line: Option<jack::Port<jack::AudioIn>>,
    tone: Option<ToneProcessor>,
    tone_l: Vec<f32>,
    tone_r: Vec<f32>,
    /// Recording: the song frame each output sample played, and where the input goes.
    positions: Vec<u64>,
    capture: Option<Capture>,
    midi_in: Option<jack::Port<jack::MidiIn>>,
    midi_events: Vec<aquafire_studio_plugins::Event>,
    midi_rec: Option<rtrb::Producer<(u64, u8, u8)>>,
    midi_placer: aquafire_studio_engine::record::MidiPlacer,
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
    /// The capture port the line input is connected to, and which interface input that is.
    line_port: Option<String>,
    line_n: Option<u8>,
    /// The MIDI devices connected to the MIDI input.
    midi_ports: Vec<String>,
    /// The MIDI devices that were there at the last look, connected or not.
    midi_seen: Vec<String>,
    /// The playback ports the outputs were last connected to (left, right).
    out_ports: Vec<String>,
}

/// The guitar side of [`Audio::start`]: the tone chain and which capture port to listen to (a
/// regex over JACK port names).
pub struct Guitar {
    pub tone: ToneProcessor,
    pub port: String,
    /// Where recordings go (see [`aquafire_studio_engine::record`]).
    pub capture: Option<Capture>,
}

/// The MIDI side of [`Audio::start`]: where notes played while recording go
/// ([`aquafire_studio_engine::Engine::midi_capture`]).
pub struct MidiIn {
    pub record: rtrb::Producer<(u64, u8, u8)>,
}

impl Audio {
    /// Starts the JACK client and connects it to the interface (Scarlett Pro Audio outputs when
    /// present, otherwise the first physical playback ports). Never fails: without audio the app
    /// still runs and the status says why.
    pub fn start(render: Arc<ArcSwap<RenderState>>, transport: Arc<Transport>, frames: u32, guitar: Option<Guitar>, midi: Option<MidiIn>) -> Audio {
        let shared = Arc::new(Shared { xruns: AtomicUsize::new(0), buffer: AtomicU32::new(0), max_ns: AtomicU64::new(0), late: AtomicUsize::new(0), cycles: AtomicU64::new(0), rate: AtomicU32::new(48_000) });
        match Self::try_start(render, transport, frames, shared.clone(), guitar, midi) {
            Ok((client, device, rate, guitar_port, midi_ports)) => {
                let mut a = Audio { client: Some(client), shared, device, sample_rate: rate, error: None, guitar_port, line_port: None, line_n: None, midi_seen: midi_ports.clone(), midi_ports, out_ports: Vec::new() };
                a.out_ports = a.connected_outputs();
                a
            }
            Err(e) => {
                log::error!("audio: {e}");
                Audio { client: None, shared, device: String::new(), sample_rate: 0, error: Some(e.to_string()), guitar_port: None, line_port: None, line_n: None, midi_seen: Vec::new(), midi_ports: Vec::new(), out_ports: Vec::new() }
            }
        }
    }

    #[allow(clippy::type_complexity)]
    fn try_start(render: Arc<ArcSwap<RenderState>>, transport: Arc<Transport>, frames: u32, shared: Arc<Shared>, guitar: Option<Guitar>, midi: Option<MidiIn>) -> Result<(jack::AsyncClient<Notes, Process>, String, u32, Option<String>, Vec<String>), Error> {
        // PipeWire's JACK takes the period from here when the client connects.
        // SAFETY: called once at startup before audio or other threads read the environment.
        unsafe { std::env::set_var("PIPEWIRE_QUANTUM", format!("{frames}/48000")) };
        let (client, _) = jack::Client::new("aquafire-studio", jack::ClientOptions::NO_START_SERVER)?;
        let rate = client.sample_rate();
        let out_l = client.register_port("out_L", jack::AudioOut::default())?;
        let out_r = client.register_port("out_R", jack::AudioOut::default())?;
        shared.buffer.store(client.buffer_size(), Ordering::Relaxed);
        let (guitar_in, tone, pattern, capture) = match guitar {
            Some(g) => (Some(client.register_port("guitar_in", jack::AudioIn::default())?), Some(g.tone), Some(g.port), g.capture),
            None => (None, None, None, None),
        };
        let line_in = match guitar_in {
            Some(_) => Some(client.register_port("line_in", jack::AudioIn::default())?),
            None => None,
        };
        let midi_in = match client.register_port("midi_in", jack::MidiIn::default()) {
            Ok(p) => Some(p),
            Err(e) => {
                log::warn!("MIDI input: {e}");
                None
            }
        };
        // Room for the largest period PipeWire will hand us; longer ones are cut (never seen).
        let process = Process {
            out_l,
            out_r,
            guitar: guitar_in,
            line: line_in,
            tone,
            tone_l: vec![0.0; 8192],
            tone_r: vec![0.0; 8192],
            positions: vec![0; 8192],
            capture,
            midi_in,
            midi_events: Vec::with_capacity(256),
            midi_rec: midi.map(|m| m.record),
            midi_placer: aquafire_studio_engine::record::MidiPlacer::new(rate as u32),
            render,
            transport,
            shared: shared.clone(),
        };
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
        // Every MIDI device (keyboards, pads) plays into the MIDI input.
        let mut midi_ports = Vec::new();
        for src in c.ports(None, Some("8 bit raw midi"), jack::PortFlags::IS_OUTPUT | jack::PortFlags::IS_PHYSICAL) {
            let l = src.to_lowercase();
            if l.contains("through") || l.contains("aquafire-studio") {
                continue;
            }
            match c.connect_ports_by_name(&src, &format!("{me}:midi_in")) {
                Ok(()) => midi_ports.push(src),
                Err(e) => log::warn!("connect {src} → midi_in: {e}"),
            }
        }
        // Give the realtime module a moment, then check it left a usable budget.
        std::thread::sleep(Duration::from_millis(300));
        if let Some(0) = rt_time_limit_us() {
            log::error!("the realtime time limit (RLIMIT_RTTIME) is 0: the kernel will kill Aquafire Studio; run it from `nix develop` (its PipeWire config fixes this)");
            return Err(Error::RtLimit);
        }
        Ok((active, device, rate, guitar_port, midi_ports))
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

    /// The MIDI devices playing into Aquafire Studio.
    pub fn midi_ports(&self) -> &[String] {
        &self.midi_ports
    }

    /// The capture port the guitar comes in on.
    pub fn guitar_port(&self) -> Option<&str> {
        self.guitar_port.as_deref()
    }

    /// Every playback device: JACK client name and its first two physical audio inputs.
    pub fn outputs(&self) -> Vec<Device> {
        let Some(c) = &self.client else { return Vec::new() };
        let ports = c.as_client().ports(None, Some(AUDIO), jack::PortFlags::IS_INPUT | jack::PortFlags::IS_PHYSICAL);
        let mut out: Vec<Device> = Vec::new();
        for p in ports {
            let (dev, short) = p.split_once(':').unwrap_or((&p, ""));
            if short.starts_with("monitor") {
                continue;
            }
            match out.iter_mut().find(|d| d.name == dev) {
                Some(d) => d.ports.push(p.clone()),
                None => out.push(Device { name: dev.to_string(), label: pretty(dev), ports: vec![p.clone()] }),
            }
        }
        for d in &mut out {
            d.ports.sort();
            d.ports.truncate(2);
        }
        out
    }

    /// Every physical capture port, each one a choice for the guitar input.
    pub fn inputs(&self) -> Vec<Device> {
        let Some(c) = &self.client else { return Vec::new() };
        let mut ports = c.as_client().ports(None, Some(AUDIO), jack::PortFlags::IS_OUTPUT | jack::PortFlags::IS_PHYSICAL);
        ports.retain(|p| !p.split_once(':').is_some_and(|(_, s)| s.starts_with("monitor")));
        ports.sort();
        ports
            .into_iter()
            .map(|p| {
                let (dev, short) = p.split_once(':').unwrap_or((&p, ""));
                Device { name: p.clone(), label: format!("{} · {}", pretty(dev), channel(short)), ports: vec![p.clone()] }
            })
            .collect()
    }

    /// The playback device the outputs go to now (its JACK client name), if any.
    pub fn output_device(&self) -> Option<String> {
        let c = self.client.as_ref()?.as_client();
        let p = c.port_by_name(&format!("{}:out_L", c.name()))?;
        p.get_connections().ok()?.first().and_then(|d| d.split_once(':').map(|(d, _)| d.to_string()))
    }

    /// Moves the outputs to another playback device (a name from [`Audio::outputs`]), live.
    pub fn set_output(&mut self, device: &str) -> Result<(), String> {
        let d = self.outputs().into_iter().find(|d| d.name == device).ok_or_else(|| format!("no playback device “{device}”"))?;
        let c = self.client.as_ref().ok_or("audio is not running")?.as_client();
        let me = c.name().to_string();
        for (i, side) in ["out_L", "out_R"].iter().enumerate() {
            let src = format!("{me}:{side}");
            let dst = d.ports.get(i).or(d.ports.first()).ok_or("the device has no ports")?;
            reconnect(c, &src, dst, true)?;
        }
        self.device = d.label;
        self.out_ports = self.connected_outputs();
        log::info!("playback device → {device}");
        Ok(())
    }

    /// The ports our outputs are connected to now (left, right).
    fn connected_outputs(&self) -> Vec<String> {
        let Some(c) = self.client.as_ref().map(|c| c.as_client()) else { return Vec::new() };
        ["out_L", "out_R"]
            .iter()
            .filter_map(|side| c.port_by_name(&format!("{}:{side}", c.name()))?.get_connections().ok()?.into_iter().next())
            .collect()
    }

    /// Puts back connections that were lost: an interface that was unplugged or switched off
    /// and came back takes its ports with it, and nothing else would connect them again.
    /// Says what it reconnected, if anything. Cheap enough to call once a second.
    pub fn heal(&mut self) -> Option<String> {
        let c = self.client.as_ref()?.as_client();
        let me = c.name().to_string();
        let lost = |ours: &str| c.port_by_name(ours).is_some_and(|p| p.get_connections().is_ok_and(|v| v.is_empty()));
        let there = |theirs: &str| c.port_by_name(theirs).is_some();
        let mut healed = Vec::new();
        let guitar = format!("{me}:guitar_in");
        if let Some(src) = self.guitar_port.as_deref()
            && lost(&guitar)
            && there(src)
            && c.connect_ports_by_name(src, &guitar).is_ok()
        {
            healed.push("guitar input");
        }
        let line = format!("{me}:line_in");
        if let (Some(src), Some(_)) = (self.line_port.as_deref(), self.line_n)
            && lost(&line)
            && there(src)
            && c.connect_ports_by_name(src, &line).is_ok()
        {
            healed.push("microphone input");
        }
        if self.out_ports.len() == 2 {
            let mut any = false;
            for (side, dst) in ["out_L", "out_R"].iter().zip(self.out_ports.iter()) {
                let ours = format!("{me}:{side}");
                if lost(&ours) && there(dst) && c.connect_ports_by_name(&ours, dst).is_ok() {
                    any = true;
                }
            }
            if any {
                healed.push("playback");
            }
        }
        // A MIDI keyboard plugged in (or switched on) after the start plays in too. Only a
        // port that has just appeared is connected, so one disconnected by hand stays so.
        let midi_in = format!("{me}:midi_in");
        let now: Vec<String> = c
            .ports(None, Some("8 bit raw midi"), jack::PortFlags::IS_OUTPUT | jack::PortFlags::IS_PHYSICAL)
            .into_iter()
            .filter(|p| {
                let l = p.to_lowercase();
                !l.contains("through") && !l.contains("aquafire-studio")
            })
            .collect();
        let mut new_midi = false;
        for src in now.iter().filter(|p| !self.midi_seen.contains(p)) {
            if c.connect_ports_by_name(src, &midi_in).is_ok() {
                new_midi = true;
            }
        }
        let linked = c.port_by_name(&midi_in).and_then(|p| p.get_connections().ok()).unwrap_or_default();
        let midi_ports: Vec<String> = now.iter().filter(|p| linked.contains(p)).cloned().collect();
        if new_midi {
            healed.push("MIDI keyboard");
        }
        self.midi_seen = now;
        self.midi_ports = midi_ports;
        if healed.is_empty() {
            return None;
        }
        if healed == ["MIDI keyboard"] {
            log::info!("a MIDI keyboard was connected: {}", self.midi_ports.join(", "));
            return Some("MIDI keyboard".into());
        }
        let what = healed.join(" and ");
        log::info!("reconnected the {what} (the interface came back)");
        Some(what)
    }

    /// Moves the guitar input to another capture port (a name from [`Audio::inputs`]), live.
    pub fn set_input(&mut self, port: &str) -> Result<(), String> {
        let c = self.client.as_ref().ok_or("audio is not running")?.as_client();
        let me = c.name().to_string();
        reconnect(c, &format!("{me}:guitar_in"), port, false)?;
        self.guitar_port = Some(port.to_string());
        log::info!("guitar input → {port}");
        Ok(())
    }

    /// Connects the line input (recorded as it is) to the interface's input `n` (1, 2, …):
    /// the nth capture port of the device the guitar input is on. `None` leaves it be.
    pub fn set_line(&mut self, n: Option<u8>) -> Result<(), String> {
        let Some(n) = n.filter(|n| *n > 0) else {
            self.line_n = None;
            return Ok(());
        };
        let dev = self.guitar_port.as_deref().and_then(|p| p.split_once(':')).map(|(d, _)| d.to_string());
        let ins: Vec<String> = self.inputs().into_iter().map(|d| d.name).filter(|p| dev.as_deref().is_none_or(|d| p.split_once(':').is_some_and(|(pd, _)| pd == d))).collect();
        let port = ins.get(n as usize - 1).cloned().ok_or_else(|| format!("the interface has no input {n}"))?;
        let c = self.client.as_ref().ok_or("audio is not running")?.as_client();
        let me = c.name().to_string();
        reconnect(c, &format!("{me}:line_in"), &port, false)?;
        log::info!("line input → {port}");
        self.line_port = Some(port);
        self.line_n = Some(n);
        Ok(())
    }

    /// The interface input the line input is connected to, and its port.
    pub fn line(&self) -> Option<(u8, &str)> {
        Some((self.line_n?, self.line_port.as_deref()?))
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

const AUDIO: &str = "32 bit float mono audio";

/// A playback device (its ports, left and right) or a capture port, by JACK name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub label: String,
    pub ports: Vec<String>,
}

/// Connects our port `ours` to `theirs` alone, dropping what it was connected to first.
/// `ours_out` says which way the audio flows.
fn reconnect(c: &jack::Client, ours: &str, theirs: &str, ours_out: bool) -> Result<(), String> {
    let p = c.port_by_name(ours).ok_or_else(|| format!("no port {ours}"))?;
    for other in p.get_connections().unwrap_or_default() {
        let r = if ours_out { c.disconnect_ports_by_name(ours, &other) } else { c.disconnect_ports_by_name(&other, ours) };
        if let Err(e) = r {
            log::warn!("disconnect {ours} / {other}: {e}");
        }
    }
    let r = if ours_out { c.connect_ports_by_name(ours, theirs) } else { c.connect_ports_by_name(theirs, ours) };
    r.map_err(|e| format!("connect {ours} / {theirs}: {e}"))
}

/// A regex that matches exactly `port` (for the rig's saved input).
pub fn exact(port: &str) -> String {
    let mut s = String::from("^");
    for ch in port.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(ch) {
            s.push('\\');
        }
        s.push(ch);
    }
    s.push('$');
    s
}

/// A readable name for a JACK client ("alsa_output.usb-Schiit_Audio_Schiit_Modi_-00.analog-stereo"
/// → "Schiit Audio Schiit Modi analog stereo"); descriptions pass through as they are.
pub fn pretty(dev: &str) -> String {
    if !dev.starts_with("alsa_") {
        return dev.to_string();
    }
    let s = dev.split_once('.').map(|(_, s)| s).unwrap_or(dev);
    let s = s.strip_prefix("usb-").or_else(|| s.strip_prefix("pci-")).unwrap_or(s);
    let s = s.replace("-00.", " ").replace(['_', '-', '.'], " ");
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "capture_AUX0" → "input 1", "playback_FL" → "left".
fn channel(short: &str) -> String {
    let s = short.split_once('_').map(|(_, s)| s).unwrap_or(short);
    match s {
        "FL" => "left".into(),
        "FR" => "right".into(),
        "MONO" => "mono".into(),
        _ => s.strip_prefix("AUX").and_then(|n| n.parse::<u32>().ok()).map(|n| format!("input {}", n + 1)).unwrap_or_else(|| s.to_string()),
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        if let Some(c) = self.client.take() {
            let _ = c.deactivate();
        }
    }
}

#[cfg(test)]
mod device_tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(pretty("alsa_output.usb-Schiit_Audio_Schiit_Modi_-00.analog-stereo"), "Schiit Audio Schiit Modi analog stereo");
        assert_eq!(pretty("Scarlett 2i2 USB Pro"), "Scarlett 2i2 USB Pro");
        assert_eq!(channel("capture_AUX0"), "input 1");
        assert_eq!(channel("capture_FL"), "left");
        assert_eq!(exact("Scarlett 2i2 USB Pro:capture_AUX1"), "^Scarlett 2i2 USB Pro:capture_AUX1$");
        assert_eq!(exact("a.b(c)"), "^a\\.b\\(c\\)$");
    }
}

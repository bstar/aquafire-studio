//! Tone and kit changes heard while the song plays.
//!
//! A take is kept as audio through its track's tone, and a drum part as audio through its kit
//! mix; both are made again in the background when the settings change. Until that is done,
//! the audio thread makes the sound itself: a recorded guitar's clean signal goes through a
//! chain of its own with the track's tone as it is now ([`LiveTone`]), and a drum part's raw
//! mics go through the kit mix as it is now ([`LiveDrums`]). A knob is heard on the next
//! block, and the kept audio takes over again once it matches.
//!
//! The audio thread only ever `try_lock`s a slot: a block where the engine holds it plays the
//! kept audio instead. Neither is ever dropped on the audio thread ([`retire`]).

use crate::instrument::Raw;
use crate::render::{PartGain, Pick, RenderClip, RenderState, fade_curve, mix_tracks};
use crate::tone::{DEVICE_RATE, ToneRig};
use starfire_devices::ToneProcessor;
use starfire_model::tone::{Rig, Tone};
use starfire_plugins::drumgizmo::{MAX_BLOCK, MIX_GAIN};
use starfire_plugins::drummix::{Control, DrumMix};
use starfire_project::Audio;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

/// Frames made at a time on the audio thread.
const CHUNK: usize = 1024;
/// Frames over which the live sound takes over from the kept audio.
const FADE: f32 = 480.0;

struct ToneRun {
    chain: ToneProcessor,
    /// How much of the live sound is in (0 = the kept audio still plays, 1 = all live).
    w: f32,
}

/// A track's own tone chain, run by the audio thread over its takes' clean guitar.
pub struct LiveTone {
    slot: Mutex<Option<ToneRun>>,
}

impl std::fmt::Debug for LiveTone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LiveTone")
    }
}

/// One clip of a take as the live chain plays it.
#[derive(Debug, Clone)]
pub struct LiveClip {
    pub clip: RenderClip,
    /// The take's clean guitar: frame for frame with the take's audio.
    pub di: Arc<Audio>,
    /// How loud the take is heard (linear), after the chain.
    pub level: f32,
}

/// A recorded track playing through its tone live.
#[derive(Debug, Clone)]
pub struct RenderTone {
    pub owner: usize,
    pub gain: f32,
    pub pan: [f32; 2],
    /// The tracks in [`RenderState::tracks`] this stands in for, as bits by index.
    pub covers: u64,
    pub clips: Vec<LiveClip>,
    pub run: Arc<LiveTone>,
}

struct DrumRun {
    mix: DrumMix,
    buf: Vec<Vec<f32>>,
    w: f32,
}

/// A drum part's raw mics, mixed by the audio thread.
pub struct LiveDrums {
    raw: Arc<Raw>,
    slot: Mutex<DrumRun>,
    pub control: Arc<Control>,
}

impl std::fmt::Debug for LiveDrums {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LiveDrums")
    }
}

impl LiveDrums {
    pub(crate) fn new(raw: Arc<Raw>, sample_rate: u32) -> Arc<LiveDrums> {
        let control = Control::new();
        let mix = DrumMix::new(&raw.channels, sample_rate as f32, control.clone());
        let buf = vec![vec![0.0f32; MAX_BLOCK]; raw.mics.len()];
        log::info!("live kit mix: {} raw mics are mixed as they play until the part is rendered again", raw.mics.len());
        Arc::new(LiveDrums { raw, slot: Mutex::new(DrumRun { mix, buf, w: 0.0 }), control })
    }

    pub(crate) fn plays(&self, raw: &Arc<Raw>) -> bool {
        Arc::ptr_eq(&self.raw, raw)
    }
}

/// A drum part playing through its kit mix live.
#[derive(Debug, Clone)]
pub struct RenderDrums {
    pub owner: usize,
    pub gain: f32,
    pub pan: [f32; 2],
    pub covers: u64,
    pub run: Arc<LiveDrums>,
}

/// Adds what plays live for song frames `p0..p0 + left.len()`, and returns the tracks (bits
/// by index in [`RenderState::tracks`]) it stood in for: the caller leaves those out.
/// Realtime-safe; called once per run of frames, in playing order, at normal speed only.
pub(crate) fn mix(state: &RenderState, p0: u64, left: &mut [f32], right: &mut [f32], part: Option<PartGain>) -> u64 {
    let mut covered = 0u64;
    let total = left.len();
    for t in &state.live_tones {
        let Ok(mut guard) = t.run.slot.try_lock() else { continue };
        let Some(run) = guard.as_mut() else { continue };
        covered |= t.covers;
        if t.gain == 0.0 {
            continue;
        }
        let mut i = 0;
        while i < total {
            let n = CHUNK.min(total - i);
            let p = p0 + i as u64;
            let (mut di, mut env, mut l, mut r) = ([0f32; CHUNK], [0f32; CHUNK], [0f32; CHUNK], [0f32; CHUNK]);
            for c in &t.clips {
                let (a, b) = (p.max(c.clip.start), (p + n as u64).min(c.clip.start + c.clip.len));
                if a >= b {
                    continue;
                }
                let src = &c.di.channels[0];
                for f in a..b {
                    let k = f - c.clip.start;
                    let at = (f - p) as usize;
                    di[at] = src.get((c.clip.src + k) as usize).copied().unwrap_or(0.0);
                    env[at] = c.level * clip_gain(&c.clip, k);
                }
            }
            run.chain.process(&di[..n], &mut l[..n], &mut r[..n]);
            for k in 0..n {
                l[k] *= env[k];
                r[k] *= env[k];
            }
            add(state, t.owner, t.gain, t.pan, t.covers, &mut run.w, p, &l[..n], &r[..n], &mut left[i..i + n], &mut right[i..i + n], part.map(|g| g.at(i)));
            i += n;
        }
    }
    for t in &state.live_drums {
        let Ok(mut guard) = t.run.slot.try_lock() else { continue };
        let run = &mut *guard;
        covered |= t.covers;
        let mut i = 0;
        while i < total {
            let n = CHUNK.min(total - i);
            let p = (p0 + i as u64) as usize;
            for (b, src) in run.buf.iter_mut().zip(&t.run.raw.mics) {
                let have = src.len().saturating_sub(p).min(n);
                b[..have].copy_from_slice(&src[p..p + have]);
                b[have..n].fill(0.0);
            }
            let (mut l, mut r) = ([0f32; CHUNK], [0f32; CHUNK]);
            // The mix runs even when the track is silent, so its reverb and compressors are
            // where they would be when it is heard again.
            run.mix.run(&mut run.buf, &mut l[..n], &mut r[..n], MIX_GAIN);
            add(state, t.owner, t.gain, t.pan, t.covers, &mut run.w, p as u64, &l[..n], &r[..n], &mut left[i..i + n], &mut right[i..i + n], part.map(|g| g.at(i)));
            i += n;
        }
    }
    covered
}

/// A clip's gain `k` frames in: its level and its fades (as [`mix_tracks`] plays it).
fn clip_gain(c: &RenderClip, k: u64) -> f32 {
    let mut g = c.gain;
    if k < c.fade_in {
        g *= fade_curve(k as f32 / c.fade_in as f32);
    }
    let left_to_end = c.len - k;
    if left_to_end <= c.fade_out {
        g *= fade_curve((left_to_end - 1) as f32 / c.fade_out as f32);
    }
    g
}

/// Adds a live track's frames to the mix with its level and pan. While it is still coming in
/// (`w` below 1), the kept audio it stands in for fades out under it.
#[allow(clippy::too_many_arguments)]
fn add(state: &RenderState, owner: usize, gain: f32, pan: [f32; 2], covers: u64, w: &mut f32, p: u64, l: &[f32], r: &[f32], out_l: &mut [f32], out_r: &mut [f32], part: Option<PartGain>) {
    let n = l.len();
    let pg = part.filter(|x| x.idx == owner);
    if *w >= 1.0 {
        for k in 0..n {
            let mut g = gain;
            if let Some(x) = pg {
                g *= (x.g0 + x.step * k as f32).max(0.0);
            }
            out_l[k] += l[k] * g * pan[0];
            out_r[k] += r[k] * g * pan[1];
        }
        return;
    }
    let (mut kept_l, mut kept_r) = ([0f32; CHUNK], [0f32; CHUNK]);
    mix_tracks(state, p, &mut kept_l[..n], &mut kept_r[..n], part, Pick::Only(covers));
    for k in 0..n {
        let mut g = gain;
        if let Some(x) = pg {
            g *= (x.g0 + x.step * k as f32).max(0.0);
        }
        out_l[k] += l[k] * g * pan[0] * *w + kept_l[k] * (1.0 - *w);
        out_r[k] += r[k] * g * pan[1] * *w + kept_r[k] * (1.0 - *w);
        *w = (*w + 1.0 / FADE).min(1.0);
    }
}

/// Lets go of something the audio thread may still be playing: a moment later, on a thread
/// of its own, so it is never freed on the audio thread.
pub(crate) fn retire<T: Send + 'static>(what: T) {
    let _ = std::thread::Builder::new().name("live-drop".into()).spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(2));
        drop(what);
    });
}

/// What a track's live chain is made from, off the engine's thread: its gear loaded, the
/// chain warmed up, and each take's clean guitar read.
type Built = Result<(ToneRig, ToneProcessor, HashMap<u32, Arc<Audio>>), String>;

/// The engine's end of a track's live chain.
pub(crate) struct ToneLive {
    pub run: Arc<LiveTone>,
    rig: Option<ToneRig>,
    building: Option<Receiver<Built>>,
    /// The takes whose clean guitar it has (or is reading), with their files.
    takes: Vec<(u32, PathBuf)>,
    pub di: HashMap<u32, Arc<Audio>>,
    pub failed: bool,
    /// The tone it was started with.
    pub made_for: Tone,
    started: std::time::Instant,
}

impl ToneLive {
    /// Starts making a chain for `tone`, and reads `takes`' clean guitar (take id, file).
    pub fn start(album: &Path, rig: &Rig, tone: &Tone, bpm: f64, takes: Vec<(u32, PathBuf)>) -> ToneLive {
        let (tx, rx) = channel();
        let tone = tone.clone();
        let (album, rig, for_tone, files) = (album.to_path_buf(), rig.clone(), tone.clone(), takes.clone());
        let spawned = std::thread::Builder::new().name("live-tone".into()).spawn(move || {
            let _ = tx.send(build(&album, rig, &for_tone, bpm, &files));
        });
        let failed = spawned.is_err();
        ToneLive { run: Arc::new(LiveTone { slot: Mutex::new(None) }), rig: None, building: (!failed).then_some(rx), takes, di: HashMap::new(), failed, made_for: tone, started: std::time::Instant::now() }
    }

    /// It was made for these takes.
    pub fn has(&self, takes: &[(u32, PathBuf)]) -> bool {
        self.takes == takes
    }

    /// Takes the chain in once it is made. True when it just arrived.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.building else { return false };
        match rx.try_recv() {
            Ok(Ok((rig, chain, di))) => {
                log::info!("live tone: a chain for {} take(s) is ready in {:.0} ms", di.len(), self.started.elapsed().as_secs_f64() * 1000.0);
                self.rig = Some(rig);
                self.di = di;
                if let Ok(mut s) = self.run.slot.lock() {
                    *s = Some(ToneRun { chain, w: 0.0 });
                }
                self.building = None;
                true
            }
            Ok(Err(e)) => {
                log::warn!("live tone: {e} (takes play as they were until they are made again)");
                self.failed = true;
                self.building = None;
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(_) => {
                self.failed = true;
                self.building = None;
                false
            }
        }
    }

    /// The chain is there to play.
    pub fn ready(&self) -> bool {
        self.rig.is_some() && !self.failed
    }

    pub fn building(&self) -> bool {
        self.building.is_some()
    }

    /// Follows the track's tone: heard on the next block.
    pub fn set(&mut self, tone: &Tone, bpm: f64) {
        let Some(rig) = &mut self.rig else { return };
        rig.set_bpm(bpm);
        if rig.tone != *tone {
            rig.adopt(tone.clone(), true);
            if let Some(p) = rig.problems.first() {
                log::warn!("live tone: {p}");
                self.failed = true;
            }
        }
    }
}

impl Drop for ToneLive {
    fn drop(&mut self) {
        let chain = self.run.slot.lock().ok().and_then(|mut s| s.take());
        retire((chain.map(|c| c.chain), self.rig.take(), std::mem::take(&mut self.di)));
    }
}

fn build(album: &Path, rig: Rig, tone: &Tone, bpm: f64, takes: &[(u32, PathBuf)]) -> Built {
    // Level 0 dB: each take's own level is applied after the chain.
    let (rig, mut chain) = ToneRig::offline(album, rig, tone, bpm, 0.0);
    if let Some(p) = rig.problems.first() {
        return Err(p.clone());
    }
    // Silence first, so the chain's fades and gate are where they are mid-song.
    let (mut l, mut r) = ([0f32; 512], [0f32; 512]);
    for _ in 0..(DEVICE_RATE as usize / 2 / 512) {
        chain.process(&[0.0; 512], &mut l, &mut r);
    }
    let mut di = HashMap::new();
    for (id, file) in takes {
        let a = starfire_project::read_wav(file).map_err(|e| format!("{}: {e}", file.display()))?;
        if a.sample_rate != DEVICE_RATE || a.channels.is_empty() {
            return Err(format!("{}: the clean guitar is at {} Hz, the tone runs at {DEVICE_RATE}", file.display(), a.sample_rate));
        }
        di.insert(*id, Arc::new(a));
    }
    Ok((rig, chain, di))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{RenderTrack, Transport, render_block};

    #[test]
    fn a_changed_kit_mix_is_mixed_live_and_takes_over_from_the_kept_audio() {
        let n = 4096usize;
        let hit: Vec<f32> = (0..n).map(|i| if i % 1024 < 200 { 0.5 * (i as f32 * 0.2).sin() } else { 0.0 }).collect();
        let raw = Arc::new(Raw { channels: vec!["Kick".into(), "Snare top".into()], mics: vec![hit.clone(), hit.iter().map(|x| -x * 0.5).collect()] });
        let mut mix = starfire_plugins::drummix::Settings::default();
        mix.parts[0][0] = -6.0;
        // What an offline render of this mix gives, in the same blocks.
        let (mut want_l, mut want_r) = (vec![0.0f32; n], vec![0.0f32; n]);
        {
            let c = Control::new();
            c.set_all(mix);
            let mut m = DrumMix::new(&raw.channels, 48_000.0, c);
            let mut buf = vec![vec![0.0f32; MAX_BLOCK]; 2];
            for i in (0..n).step_by(256) {
                for (b, src) in buf.iter_mut().zip(&raw.mics) {
                    b[..256].copy_from_slice(&src[i..i + 256]);
                }
                m.run(&mut buf, &mut want_l[i..i + 256], &mut want_r[i..i + 256], MIX_GAIN);
            }
        }
        let run = LiveDrums::new(raw, 48_000);
        run.control.set_all(mix);
        // The kept audio (the mix before) is a steady 1.0, so its fade shows.
        let kept = Arc::new(Audio { sample_rate: 48_000, channels: vec![vec![1.0; n], vec![1.0; n]] });
        let state = RenderState {
            sample_rate: 48_000,
            length_frames: n as u64,
            master_gain: 1.0,
            tracks: vec![RenderTrack { audio: kept, gain: 0.5, clips: vec![RenderClip::whole(n as u64)], owner: 0, pan: [1.0, 1.0] }],
            live_drums: vec![RenderDrums { owner: 0, gain: 0.5, pan: [1.0, 1.0], covers: 1, run }],
            ..Default::default()
        };
        let t = Transport::default();
        t.set_playing(true);
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        for i in (0..n).step_by(256) {
            render_block(&state, &t, &mut l[i..i + 256], &mut r[i..i + 256]);
        }
        assert!((l[0] - 0.5).abs() < 1e-3, "it starts from the kept audio: {}", l[0]);
        for i in 600..n {
            assert!((l[i] - want_l[i] * 0.5).abs() < 1e-5 && (r[i] - want_r[i] * 0.5).abs() < 1e-5, "frame {i}: {} for {}", l[i], want_l[i] * 0.5);
        }
        assert!(want_l.iter().any(|x| x.abs() > 0.01), "the mix made a sound");
    }

    #[test]
    fn slowed_playback_plays_the_kept_audio_not_the_live_mix() {
        let n = 8192usize;
        let raw = Arc::new(Raw { channels: vec!["Kick".into()], mics: vec![vec![0.0; n]] });
        let kept = Arc::new(Audio { sample_rate: 48_000, channels: vec![vec![0.25; n], vec![0.25; n]] });
        let state = RenderState {
            sample_rate: 48_000,
            length_frames: n as u64,
            master_gain: 1.0,
            speed: 0.5,
            tracks: vec![RenderTrack { audio: kept, gain: 1.0, clips: vec![RenderClip::whole(n as u64)], owner: 0, pan: [1.0, 1.0] }],
            live_drums: vec![RenderDrums { owner: 0, gain: 1.0, pan: [1.0, 1.0], covers: 1, run: LiveDrums::new(raw, 48_000) }],
            ..Default::default()
        };
        let t = Transport::default();
        t.set_playing(true);
        let (mut l, mut r) = (vec![0.0f32; 4096], vec![0.0f32; 4096]);
        for i in (0..4096).step_by(256) {
            render_block(&state, &t, &mut l[i..i + 256], &mut r[i..i + 256]);
        }
        assert!(l[3000..].iter().all(|x| (x - 0.25).abs() < 0.02), "the kept audio plays: {}", l[3500]);
    }
}

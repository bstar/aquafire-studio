//! The realtime side: transport atomics and the mix renderer the audio callback calls.
//!
//! [`render_block`] never allocates, locks or blocks. It reads one `RenderState` snapshot per
//! block (an `ArcSwap` guard), mixes the stems with their gains, adds the click, and advances the
//! transport, wrapping at the loop end.

use aquafire_studio_devices::dsp::{Biquad, Coefs};
use aquafire_studio_project::Audio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

#[derive(Debug, Clone, Default)]
pub struct RenderState {
    pub sample_rate: u32,
    pub length_frames: u64,
    /// Linear master gain (applied after the tracks and the click).
    pub master_gain: f32,
    /// The master section (EQ, limiter, loudness meter). Without it the master is the level
    /// alone: single tracks, merges and tests.
    pub master: Option<crate::master::Bus>,
    pub tracks: Vec<RenderTrack>,
    pub click: Option<ClickParams>,
    /// Practice: the track being learnt (index into `tracks`) and its level while practising
    /// (on top of its mix gain). Changes ramp across a block instead of clicking.
    pub part: Option<(usize, f32)>,
    /// Practice: playback speed (pitch kept). Anything outside 0.25..1 plays at normal speed.
    pub speed: f64,
    /// Practice: click before playback starts (and, if asked, before every loop pass).
    pub count_in: Option<CountIn>,
    /// MIDI tracks: their notes and the instruments that play them.
    pub midi: Vec<RenderMidi>,
    /// Kit view's Focus: one drum's phrase looping while the song is stopped.
    pub focus: Option<Arc<crate::focus::Play>>,
    /// Recorded tracks whose tone changed: they play through it live until their takes are
    /// made again (see [`crate::live`]).
    pub live_tones: Vec<crate::live::RenderTone>,
    /// Drum parts whose kit mix changed: their raw mics are mixed live until the part is
    /// rendered again.
    pub live_drums: Vec<crate::live::RenderDrums>,
    /// Tracks whose stack (tape, EQ, compressor, send) changed: the audio thread runs it
    /// until their audio is made again (see [`crate::strip`]).
    pub live_strips: Vec<crate::strip::RenderStrip>,
    /// Each track's volume rides, by its index (`owner`); a track past the end has none.
    pub rides: Vec<Rides>,
}

/// A track's volume rides as the mixer reads them: (song frame, dB) in frame order.
#[derive(Debug, Clone, Default)]
pub struct Rides(pub Arc<Vec<(u64, f32)>>);

impl Rides {
    pub fn new(strip: &aquafire_studio_model::Strip, sample_rate: u32) -> Rides {
        Rides(Arc::new(strip.rides.iter().map(|r| ((r.t_s.max(0.0) * sample_rate as f64).round() as u64, r.db)).collect()))
    }

    /// The ride's gain at `frame` (1 with no rides): a straight line in dB between points,
    /// held outside them, silent at the bottom.
    pub fn at(&self, frame: u64) -> f32 {
        let r = &self.0;
        let i = r.partition_point(|p| p.0 <= frame);
        let db = match (i.checked_sub(1).map(|k| r[k]), r.get(i)) {
            (None, None) => return 1.0,
            (Some(a), None) => a.1,
            (None, Some(b)) => b.1,
            (Some(a), Some(b)) => a.1 + (b.1 - a.1) * ((frame - a.0) as f32 / (b.0 - a.0).max(1) as f32),
        };
        if db <= aquafire_studio_model::RIDE_OFF_DB { 0.0 } else { 10f32.powf(db / 20.0) }
    }
}

impl RenderState {
    /// Track `owner`'s ride over `n` frames from `p0`: its gain on the first and how much it
    /// changes per frame. `None` without rides.
    pub(crate) fn ride(&self, owner: usize, p0: u64, n: usize) -> Option<(f32, f32)> {
        let r = self.rides.get(owner).filter(|r| !r.0.is_empty())?;
        let (a, b) = (r.at(p0), r.at(p0 + n as u64));
        Some((a, (b - a) / n.max(1) as f32))
    }
}

/// A MIDI track as the audio thread plays it.
#[derive(Debug, Clone)]
pub struct RenderMidi {
    pub owner: usize,
    /// Linear gain with mute and solo applied (the instrument still runs at 0, so pads and
    /// tails keep their timing).
    pub gain: f32,
    pub pan: [f32; 2],
    /// (song frame, key, velocity), in frame order.
    pub notes: Arc<Vec<(u64, u8, u8)>>,
    pub kit: std::path::PathBuf,
    /// A keyboard track: its synth and sound (`kit` is empty). Its notes are keys held for
    /// their length, and it always plays live.
    pub keys: Option<Arc<crate::instrument::KeysSpec>>,
    /// The live instrument (absent while rendering offline).
    pub player: Option<Arc<crate::instrument::Player>>,
    /// MIDI from the keyboard or pads plays this track.
    pub input: bool,
    /// The part plays from its render (a track in [`RenderState::tracks`]): the live
    /// instrument plays only the pads and the keyboard.
    pub frozen: bool,
    /// The musician's level and EQ per drum.
    pub mix: crate::instrument::Mix,
    /// The track's EQ, for an offline render (played back, the part's render carries it).
    pub eq: aquafire_studio_model::Eq,
    /// The track's tape machine, for an offline render.
    pub tape: aquafire_studio_model::Tape,
    /// Its compressor, spread and reverb send, for an offline render.
    pub post: crate::eq::Post,
    /// Its stack while its instrument plays live: after the instrument, before the fader.
    pub strip: Option<crate::strip::Attached>,
}

impl RenderMidi {
    /// Indexes of the notes in song frames `a..b`.
    fn notes_in(&self, a: u64, b: u64) -> std::ops::Range<usize> {
        let i = self.notes.partition_point(|n| n.0 < a);
        let j = self.notes.partition_point(|n| n.0 < b);
        i..j.max(i)
    }
}

/// Plays the MIDI tracks for one block and adds them into `left`/`right` (before the master).
/// `positions` is the song frame of each output sample ([`crate::record::NONE`] where the song
/// isn't playing); `input` is MIDI from the keyboard, at offsets in the block.
fn play_midi(state: &RenderState, transport: &Transport, left: &mut [f32], right: &mut [f32], positions: Option<&[u64]>, input: &[aquafire_studio_plugins::Event]) {
    let n = left.len();
    let clock = transport.clock.load(Ordering::Relaxed);
    for m in &state.midi {
        let Some(player) = &m.player else { continue };
        let Ok(mut guard) = player.slot.try_lock() else { continue };
        let Some(live) = guard.as_mut() else { continue };
        // Loaded for another block length: the engine is loading one for this.
        if live.l.len() < n || player.block != n {
            continue;
        }
        live.events.clear();
        let keys = m.keys.is_some();
        while let Ok((knob, v)) = live.tweaks.pop() {
            live.inst.tweak(knob, v);
        }
        let mut moving = false;
        if let Some(ps) = positions {
            let mut i = 0;
            while i < n {
                if ps[i] >= crate::record::LEAD {
                    i += 1;
                    continue;
                }
                // A run of consecutive song frames.
                let p0 = ps[i];
                let mut j = i + 1;
                while j < n && ps[j] == p0 + (j - i) as u64 {
                    j += 1;
                }
                moving = true;
                // The song jumped (a loop's end, a locate): the part's keys come up.
                if keys && (p0 + 2 < live.next || p0 > live.next + 64) {
                    release(live, i as u32);
                }
                live.next = p0 + (j - i) as u64;
                for k in m.notes_in(p0, p0 + (j - i) as u64) {
                    let (f, key, vel) = m.notes[k];
                    if m.frozen {
                        // Heard from the render; still light the pad (a choke is no hit).
                        if vel > 0 {
                            player.mark(key, clock + i as u64 + f - p0);
                        }
                    } else if keys {
                        if live.events.len() < crate::instrument::MAX_EVENTS {
                            live.events.push(aquafire_studio_plugins::Event::key((i as u64 + f - p0) as u32, key, vel));
                            let (w, b) = ((key >> 6) as usize & 1, 1u64 << (key & 63));
                            if vel > 0 { live.held[w] |= b } else { live.held[w] &= !b }
                        }
                    } else if live.events.len() < crate::instrument::MAX_EVENTS {
                        live.events.push(aquafire_studio_plugins::Event::drum((i as u64 + f - p0) as u32, key, vel));
                    }
                }
                i = j;
            }
        }
        if keys && !moving {
            // Stopped: nothing of the part rings on.
            release(live, 0);
        }
        if m.input {
            for e in input {
                // The keyboard's notes come as drum hits, with a key coming up as velocity 0.
                let up = e.data[2] == 0;
                if live.events.len() < crate::instrument::MAX_EVENTS && (keys || !up) {
                    live.events.push(if keys { aquafire_studio_plugins::Event::key(e.at, e.data[1], e.data[2]) } else { *e });
                }
            }
        }
        while let Ok(d) = live.pads.pop() {
            if live.events.len() < crate::instrument::MAX_EVENTS {
                live.events.push(aquafire_studio_plugins::Event { at: 0, data: d });
            }
        }
        live.events.sort_unstable_by_key(|e| e.at);
        for e in &live.events {
            if e.data[0] & 0xf0 == 0x90 && e.data[2] > 0 {
                player.mark(e.data[1], clock + e.at as u64);
            }
        }
        let (l, r) = (&mut live.l[..n], &mut live.r[..n]);
        live.inst.run(&live.events, l, r);
        if let Some(s) = &m.strip
            && let Ok(mut run) = s.run.slot.try_lock()
        {
            run.enter(s.epoch);
            for (a, b) in l.chunks_mut(1024).zip(r.chunks_mut(1024)) {
                run.process(&s.params, false, a, b);
            }
        }
        if m.gain > 0.0 {
            let (gl, gr) = (m.gain * m.pan[0], m.gain * m.pan[1]);
            // Its ride follows the song: where this block plays from, or the playhead.
            let at = positions.and_then(|ps| ps.first().copied()).unwrap_or_else(|| transport.position());
            let (r0, step) = state.ride(m.owner, at, if moving { n } else { 0 }).unwrap_or((1.0, 0.0));
            for i in 0..n {
                let g = r0 + step * i as f32;
                left[i] += l[i] * gl * g;
                right[i] += r[i] * gr * g;
            }
        }
    }
}

/// Lets go of every key of the part a keyboard track holds, at `at` in the block.
fn release(live: &mut crate::instrument::Live, at: u32) {
    for w in 0..2 {
        while live.held[w] != 0 {
            let b = live.held[w].trailing_zeros();
            live.held[w] &= live.held[w] - 1;
            if live.events.len() < crate::instrument::MAX_EVENTS {
                live.events.push(aquafire_studio_plugins::Event::key(at, (w as u32 * 64 + b) as u8, 0));
            }
        }
    }
}

/// Renders MIDI tracks offline into stereo, song frames `start..end`, with instruments of their
/// own (DrumGizmo in its offline mode, which never skips a hit).
fn render_midi_offline(state: &RenderState, start: u64, end: u64, block: usize) -> Vec<(usize, Vec<f32>, Vec<f32>)> {
    let n = end.saturating_sub(start) as usize;
    let mut out = Vec::new();
    for m in &state.midi {
        if m.gain == 0.0 {
            continue;
        }
        let opened = match &m.keys {
            Some(k) => aquafire_studio_plugins::keys::open(k.synth, &k.sound, &k.set, state.sample_rate, true),
            None => aquafire_studio_plugins::open_kit(&m.kit, state.sample_rate, block, true),
        };
        let mut inst = match opened {
            Ok(i) => i,
            Err(e) => {
                log::warn!("bounce: {}: {e}", m.keys.as_ref().map_or_else(|| m.kit.display().to_string(), |k| k.synth.label().to_string()));
                continue;
            }
        };
        if let Some(c) = inst.mix_control() {
            c.set_all(m.mix);
        }
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        let mut events = Vec::with_capacity(crate::instrument::MAX_EVENTS);
        let mut i = 0usize;
        while i < n {
            let c = block.min(n - i);
            let p0 = start + i as u64;
            events.clear();
            for k in m.notes_in(p0, p0 + c as u64) {
                let (f, key, vel) = m.notes[k];
                events.push(if m.keys.is_some() { aquafire_studio_plugins::Event::key((f - p0) as u32, key, vel) } else { aquafire_studio_plugins::Event::drum((f - p0) as u32, key, vel) });
            }
            inst.run(&events, &mut l[i..i + c], &mut r[i..i + c]);
            i += c;
        }
        if m.tape.active()
            && let Err(e) = crate::tape::run(&m.tape, state.sample_rate, &mut l, &mut r)
        {
            log::warn!("bounce: tape: {e}");
        }
        if m.eq.active() {
            let coefs = aquafire_studio_devices::dsp::eq_coefs(&m.eq, state.sample_rate as f32);
            aquafire_studio_devices::dsp::eq_run(&coefs, &mut l);
            aquafire_studio_devices::dsp::eq_run(&coefs, &mut r);
        }
        if m.post.active() {
            let mut both = vec![std::mem::take(&mut l), std::mem::take(&mut r)];
            m.post.run(state.sample_rate, &mut both);
            r = both.pop().unwrap_or_default();
            l = both.pop().unwrap_or_default();
        }
        let (gl, gr) = (m.gain * m.pan[0], m.gain * m.pan[1]);
        let rides = state.rides.get(m.owner).filter(|r| !r.0.is_empty());
        for (k, (a, b)) in l.chunks_mut(256).zip(r.chunks_mut(256)).enumerate() {
            let p = start + k as u64 * 256;
            let (r0, r1) = rides.map_or((1.0, 1.0), |r| (r.at(p), r.at(p + a.len() as u64)));
            let step = (r1 - r0) / a.len() as f32;
            for (i, (x, y)) in a.iter_mut().zip(b.iter_mut()).enumerate() {
                let g = r0 + step * i as f32;
                *x *= gl * g;
                *y *= gr * g;
            }
        }
        out.push((m.owner, l, r));
    }
    out
}

impl Transport {
    /// Frames rendered since the app started.
    pub fn clock(&self) -> u64 {
        self.clock.load(Ordering::Relaxed)
    }
    /// The audio thread's block length (0 before audio runs).
    pub fn block(&self) -> usize {
        self.block.load(Ordering::Relaxed) as usize
    }
}

impl RenderState {
    fn speed(&self) -> f64 {
        if (0.25..0.999).contains(&self.speed) { self.speed } else { 1.0 }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CountIn {
    /// Length in song frames (whole bars).
    pub frames: f64,
    /// Song frames of click before every later pass of a loop (0 = the loop goes straight
    /// round): the whole count-in again, or a short gap to get ready.
    pub wrap: f64,
    /// Song frames at the end of each count-in or gap that are recorded as the start of the
    /// take (0 = none), so a slide or pick-up into the first note is kept.
    pub lead: f64,
    /// The grid it clicks on (its gain is the click's), whether or not the click is on.
    pub grid: ClickParams,
}

/// The practice part's gain over a run of frames: `g0` at its first frame, `step` per frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PartGain {
    pub(crate) idx: usize,
    pub(crate) g0: f32,
    pub(crate) step: f32,
}

/// Which of [`RenderState::tracks`] a mix takes, as bits by index (tracks past the 64th are
/// always in `Not` and never in `Only`).
#[derive(Debug, Clone, Copy)]
pub(crate) enum Pick {
    All,
    Not(u64),
    Only(u64),
}

impl Pick {
    fn takes(self, i: usize) -> bool {
        let bit = if i < 64 { 1u64 << i } else { 0 };
        match self {
            Pick::All => true,
            Pick::Not(m) => m & bit == 0,
            Pick::Only(m) => m & bit != 0,
        }
    }
}

impl PartGain {
    /// The part at its target level (no ramp).
    fn steady(state: &RenderState) -> Option<PartGain> {
        state.part.map(|(idx, g)| PartGain { idx, g0: g, step: 0.0 })
    }
    pub(crate) fn at(self, frames: usize) -> PartGain {
        PartGain { g0: self.g0 + self.step * frames as f32, ..self }
    }
}

#[derive(Debug, Clone)]
pub struct RenderTrack {
    pub audio: Arc<Audio>,
    /// Linear gain with mute and solo already applied (0 = silent).
    pub gain: f32,
    /// What plays, in time order, never overlapping; muted clips are left out.
    pub clips: Vec<RenderClip>,
    /// Which song track this is (a recorded track plays as one of these per take).
    pub owner: usize,
    /// Left and right gains from the track's pan ([`pan_gains`]); `[1, 1]` is centre.
    pub pan: [f32; 2],
}

/// Left/right gains for a pan position (−1 left … +1 right), both 1 at centre so centred
/// tracks sound as they always did. A stereo file is balanced: the far side fades out, the
/// near side stays. A mono file is panned at constant power (−3 dB law, normalised to centre),
/// so it keeps its loudness as it moves.
pub fn pan_gains(pan: f32, mono: bool) -> [f32; 2] {
    let p = if pan.is_finite() { pan.clamp(-1.0, 1.0) } else { 0.0 };
    if mono {
        let a = (p + 1.0) * std::f32::consts::FRAC_PI_4;
        [a.cos() * std::f32::consts::SQRT_2, a.sin() * std::f32::consts::SQRT_2]
    } else {
        [(1.0 - p).min(1.0), (1.0 + p).min(1.0)]
    }
}

/// A clip in frames: `len` frames of the file from `src`, placed at song frame `start`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderClip {
    pub start: u64,
    pub src: u64,
    pub len: u64,
    pub fade_in: u64,
    pub fade_out: u64,
    pub gain: f32,
    /// The fade in (out) is one half of a crossfade with the clip before (after): shaped to
    /// keep the loudness level through the join, where a plain fade keeps the amplitude.
    pub cross_in: bool,
    pub cross_out: bool,
}

impl RenderClip {
    /// The fades' gain at frame `k` of the clip.
    #[inline]
    pub fn fade_gain(&self, k: u64) -> f32 {
        let mut g = 1.0;
        if k < self.fade_in {
            let x = fade_curve(k as f32 / self.fade_in as f32);
            g *= if self.cross_in { x.sqrt() } else { x };
        }
        let left_to_end = self.len - k;
        if left_to_end <= self.fade_out {
            let x = fade_curve((left_to_end - 1) as f32 / self.fade_out as f32);
            g *= if self.cross_out { x.sqrt() } else { x };
        }
        g
    }
    pub fn whole(frames: u64) -> RenderClip {
        RenderClip { start: 0, src: 0, len: frames, fade_in: 0, fade_out: 0, gain: 1.0, cross_in: false, cross_out: false }
    }
}

/// Fade curve: smoothstep, so fades start and end without a corner.
#[inline]
pub(crate) fn fade_curve(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Renders song frames `start..end` offline (for a bounce): the tracks, the master gain and the
/// safety limiter, as playback does at normal speed, without the click, the count-in, the
/// practice part or the listening volume. Returns left, right and how many frames the limiter
/// caught. Without `limit` the safety limiter is left out (for merging tracks into a float file,
/// which can hold peaks over full scale). `progress` gets the frames done so far.
pub fn render_offline(state: &RenderState, start: u64, end: u64, limit: bool, progress: &mut dyn FnMut(u64)) -> (Vec<f32>, Vec<f32>, u64) {
    const BLOCK: usize = 8192;
    let n = end.saturating_sub(start) as usize;
    let (mut left, mut right) = (vec![0.0f32; n], vec![0.0f32; n]);
    for (_, ml, mr) in render_midi_offline(state, start, end, BLOCK) {
        left.iter_mut().zip(&ml).for_each(|(a, b)| *a += b);
        right.iter_mut().zip(&mr).for_each(|(a, b)| *a += b);
    }
    let mut overs = 0u64;
    let mut i = 0usize;
    while i < n {
        let c = BLOCK.min(n - i);
        let (l, r) = (&mut left[i..i + c], &mut right[i..i + c]);
        mix_tracks(state, start + i as u64, l, r, None, Pick::All);
        let stats = state.master.as_ref().and_then(|m| m.process(state.master_gain, state.sample_rate, l, r));
        let g = if stats.is_some() { 1.0 } else { state.master_gain };
        // The master's limiter already holds its ceiling: the safety limiter stays out of it.
        let limit = limit && !stats.is_some_and(|s| s.limited);
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            let (x, y) = (*a * g, *b * g);
            if x.abs() > 1.0 || y.abs() > 1.0 {
                overs += 1;
            }
            (*a, *b) = if limit { (safety(x), safety(y)) } else { (x, y) };
        }
        i += c;
        progress(i as u64);
    }
    (left, right, overs)
}

/// Adds every track's clips for song frames `p0..p0 + out.len()` into `left`/`right`.
pub(crate) fn mix_tracks(state: &RenderState, p0: u64, left: &mut [f32], right: &mut [f32], part: Option<PartGain>, pick: Pick) {
    let p1 = p0 + left.len() as u64;
    for (ti, t) in state.tracks.iter().enumerate() {
        let pg = part.filter(|p| p.idx == t.owner);
        if !pick.takes(ti) || t.gain == 0.0 || pg.is_some_and(|p| p.g0 <= 0.0 && p.step == 0.0) {
            continue;
        }
        let ch = &t.audio.channels;
        let (l_src, r_src) = (&ch[0], ch.get(1).unwrap_or(&ch[0]));
        let ride = state.ride(t.owner, p0, left.len());
        for c in &t.clips {
            let (a, b) = (p0.max(c.start), p1.min(c.start + c.len));
            if a >= b {
                if c.start >= p1 {
                    break;
                }
                continue;
            }
            for f in a..b {
                let k = f - c.start;
                let mut g = t.gain * c.gain;
                if let Some(p) = pg {
                    g *= (p.g0 + p.step * (f - p0) as f32).max(0.0);
                }
                g *= c.fade_gain(k);
                if let Some((r0, step)) = ride {
                    g *= r0 + step * (f - p0) as f32;
                }
                let s = (c.src + k) as usize;
                let i = (f - p0) as usize;
                if let Some(&x) = l_src.get(s) {
                    left[i] += x * g * t.pan[0];
                    right[i] += r_src.get(s).copied().unwrap_or(x) * g * t.pan[1];
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ClickParams {
    pub bar1_frame: f64,
    pub beat_frames: f64,
    pub beats_per_bar: u32,
    pub gain: f32,
    /// Stretches with their own tempo: (first frame, end frame, frames per beat). Their first
    /// beat is on their first frame. An empty slot has no length.
    pub sections: [(f64, f64, f64); aquafire_studio_model::MAX_TEMPO_SECTIONS],
}

impl ClickParams {
    pub fn new(bar1_frame: f64, beat_frames: f64, beats_per_bar: u32, gain: f32) -> Self {
        ClickParams { bar1_frame, beat_frames, beats_per_bar, gain, sections: [(0.0, 0.0, 0.0); aquafire_studio_model::MAX_TEMPO_SECTIONS] }
    }
    /// The grid a count-in into `frame` clicks on: where its beats count from and how long
    /// they are. A stretch with its own tempo that starts within a beat counts as begun.
    fn grid_toward(&self, frame: f64) -> (f64, f64) {
        self.sections.iter().find(|(a, b, beat)| b > a && frame >= *a - *beat && frame < *b).map_or((self.bar1_frame, self.beat_frames), |(a, _, beat)| (*a, *beat))
    }
    /// How much longer a beat of that grid is than one on the song's own tempo.
    pub fn stretch_toward(&self, frame: f64) -> f64 {
        self.grid_toward(frame).1 / self.beat_frames
    }
}

/// The headphone tuning in use (model `headphones`): an EQ on what is heard and nothing
/// else. It runs last, after the master, its meter, the listening volume and the monitored
/// guitar, and never in a bounce.
#[derive(Debug, Default)]
pub struct Phones {
    on: AtomicBool,
    run: std::sync::Mutex<PhonesRun>,
}

const PHONE_BANDS: usize = aquafire_studio_model::headphones::MAX_BANDS;

#[derive(Debug)]
struct PhonesRun {
    bands: Vec<aquafire_studio_model::EqBand>,
    gain: f32,
    /// The rate `coefs` are for; 0: to be worked out.
    sr: u32,
    coefs: [Coefs; PHONE_BANDS],
    z: [[Biquad; PHONE_BANDS]; 2],
}

impl Default for PhonesRun {
    fn default() -> PhonesRun {
        PhonesRun { bands: Vec::new(), gain: 1.0, sr: 0, coefs: [Coefs::IDENTITY; PHONE_BANDS], z: Default::default() }
    }
}

impl Phones {
    /// Hear through `eq` from the next block on; `None`: no tuning.
    pub fn set(&self, eq: Option<&aquafire_studio_model::Eq>) {
        let eq = eq.filter(|e| e.active());
        // Each band keeps its place, so its filter keeps its state while another is moved.
        let mut bands: Vec<_> = eq.map(|e| e.bands.iter().take(PHONE_BANDS).copied().collect()).unwrap_or_default();
        let gain = eq.map_or(1.0, |e| crate::db_to_gain(e.gain_db));
        {
            let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::swap(&mut run.bands, &mut bands);
            run.gain = gain;
            run.sr = 0;
            if eq.is_none() {
                run.z = Default::default();
            }
        }
        self.on.store(eq.is_some(), Ordering::Relaxed);
    }

    /// Whether a tuning is being heard.
    pub fn on(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    /// One block of what goes to the ears, at `sr`.
    pub fn run(&self, sr: u32, left: &mut [f32], right: &mut [f32]) {
        if !self.on() {
            return;
        }
        // Busy for an instant while a band is moved: this block plays as it is.
        let Ok(mut guard) = self.run.try_lock() else { return };
        let run = &mut *guard;
        if run.sr != sr {
            run.sr = sr;
            run.coefs = [Coefs::IDENTITY; PHONE_BANDS];
            for (c, b) in run.coefs.iter_mut().zip(&run.bands) {
                if b.active() {
                    *c = aquafire_studio_devices::dsp::band_coefs(&aquafire_studio_model::EqBand { hz: b.hz.min(sr as f32 * 0.45), ..*b }, sr as f32);
                }
            }
        }
        for i in 0..run.bands.len().min(PHONE_BANDS) {
            if run.bands[i].active() {
                run.z[0][i].process(&run.coefs[i], left);
                run.z[1][i].process(&run.coefs[i], right);
            }
        }
        let g = run.gain;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            (*l, *r) = (safety(*l * g), safety(*r * g));
        }
    }
}

/// Playback position and loop, shared between the UI and the audio thread.
#[derive(Debug, Default)]
pub struct Transport {
    /// The headphone tuning being heard.
    pub phones: Phones,
    playing: AtomicBool,
    position: AtomicU64,
    /// Set by `locate`; the audio thread takes it at the next block.
    pending_locate: AtomicU64,
    has_pending: AtomicBool,
    loop_start: AtomicU64,
    loop_end: AtomicU64,
    /// Frames that would have gone over full scale before the safety limiter caught them.
    overs: AtomicU64,
    /// Peak of the master output since the UI last read it, in 1/10000ths of full scale.
    peak: AtomicU64,
    /// The most the master's limiter turned the mix down since the UI last read it (f32 bits,
    /// dB), and the loudness of the last 3 s (f32 bits, LUFS; 0 bits = not measured yet).
    reduction: AtomicU32,
    /// The same for the master's compressor.
    squeeze: AtomicU32,
    lufs: AtomicU32,
    /// App (listening) volume as f32 bits of its attenuation in dB, so the all-zero default is
    /// 0 dB. It is applied after the meter and the safety limiter: it changes what you hear and
    /// nothing else, never the mix, the meter or a bounce.
    volume_cut_db: AtomicU32,
    /// The interface input being recorded as it is (0: the guitar input, through the tone),
    /// and how loud it is heard (a gain as bits; 0 is not at all).
    line_in: AtomicU32,
    line_gain: AtomicU32,
    /// The loudest sample that input has had since it was last asked, as bits.
    line_peak: AtomicU32,
    /// 1 − the linear volume the last block ended on (f32 bits, so the default is full volume).
    /// Changes ramp from it across a block instead of clicking.
    volume_applied_cut: AtomicU32,
    /// Scrubbing: the UI holds the playhead and moves it; the audio follows like tape.
    scrub: AtomicBool,
    /// Where the UI has the playhead while scrubbing, frames.
    scrub_target: AtomicU64,
    /// Audio-thread state of a scrub: the read head (f64 bits, frames) and its level (f32 bits).
    scrub_live: AtomicBool,
    scrub_head: AtomicU64,
    scrub_gain: AtomicU32,
    /// Frames rendered since the scrub began (drives the grain windows) and where each of the
    /// two overlapping grains started reading, frames.
    scrub_phase: AtomicU64,
    scrub_grain: [AtomicU64; 2],
    /// The hand's motion: the last target the UI sent, when it came (scrub frames), after how
    /// long without a new one the hand counts as still, and its speed (f64 bits, frames/frame).
    scrub_last_target: AtomicU64,
    scrub_last_step: AtomicU64,
    scrub_still_after: AtomicU64,
    scrub_vel: AtomicU64,
    /// Whether the last block played (a start is when this was false), audio thread only.
    was_playing: AtomicBool,
    /// Song frames of count-in still to click (f64 bits; 0 = none).
    count_in_left: AtomicU64,
    /// 1 − the practice part gain the last block ended on (f32 bits, so the default is full).
    part_applied: AtomicU32,
    /// Slowed playback: the read head (f64 bits, song frames), frames rendered (drives the grain
    /// windows) and where each of the two overlapping grains started reading.
    stretch_live: AtomicBool,
    stretch_head: AtomicU64,
    stretch_phase: AtomicU64,
    stretch_grain: [AtomicU64; 2],
    /// Frames rendered since the app started (pads light from it).
    clock: AtomicU64,
    /// The audio thread's block length (instruments load for it).
    block: AtomicU32,
    /// Recording: the audio thread hands what it hears to the recorder.
    recording: AtomicBool,
    /// Repeat: at the end of the song, carry on from the beginning instead of stopping.
    repeat: AtomicBool,
}

impl Transport {
    pub fn recording(&self) -> bool {
        self.recording.load(Ordering::Acquire)
    }
    pub fn set_recording(&self, on: bool) {
        self.recording.store(on, Ordering::Release);
    }
    /// Repeat: a song that reaches its end starts again from the beginning. Off, it goes back
    /// to the beginning and stops.
    pub fn repeat(&self) -> bool {
        self.repeat.load(Ordering::Relaxed)
    }
    pub fn set_repeat(&self, on: bool) {
        self.repeat.store(on, Ordering::Relaxed);
    }
    pub fn playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }
    pub fn set_playing(&self, on: bool) {
        self.playing.store(on, Ordering::Relaxed);
    }
    /// Current position in frames.
    pub fn position(&self) -> u64 {
        if self.has_pending.load(Ordering::Acquire) { self.pending_locate.load(Ordering::Relaxed) } else { self.position.load(Ordering::Relaxed) }
    }
    pub fn locate(&self, frame: u64) {
        self.pending_locate.store(frame, Ordering::Relaxed);
        self.has_pending.store(true, Ordering::Release);
    }
    /// Start or continue a scrub: the playhead is held at `frame`. Audio plays while it moves,
    /// at the speed and in the direction it moves, and fades out when it stops.
    pub fn scrub_to(&self, frame: u64) {
        self.scrub_target.store(frame, Ordering::Relaxed);
        self.scrub.store(true, Ordering::Release);
    }
    /// Let go of the playhead at `frame`. If the transport is playing, it carries on from there
    /// at normal speed; if not, it stays stopped there.
    pub fn end_scrub(&self, frame: u64) {
        self.locate(frame);
        self.scrub.store(false, Ordering::Release);
    }
    pub fn scrubbing(&self) -> bool {
        self.scrub.load(Ordering::Acquire)
    }
    /// `end == 0` turns the loop off.
    pub fn set_loop(&self, start: u64, end: u64) {
        self.loop_start.store(start, Ordering::Relaxed);
        self.loop_end.store(end, Ordering::Relaxed);
    }
    /// Frames the safety limiter had to catch (0 means the mix stayed clean).
    pub fn overs(&self) -> u64 {
        self.overs.load(Ordering::Relaxed)
    }
    pub fn reset_overs(&self) {
        self.overs.store(0, Ordering::Relaxed);
    }
    /// Master peak (0..1) since the last call; resets it.
    pub fn take_peak(&self) -> f32 {
        self.peak.swap(0, Ordering::Relaxed) as f32 / 10_000.0
    }
    /// The most the master's limiter turned the mix down since the last call, dB; resets it.
    pub fn take_reduction_db(&self) -> f32 {
        f32::from_bits(self.reduction.swap(0, Ordering::Relaxed))
    }
    /// The most the master's compressor turned the mix down since the last call, dB; resets it.
    pub fn take_squeeze_db(&self) -> f32 {
        f32::from_bits(self.squeeze.swap(0, Ordering::Relaxed))
    }
    /// Loudness of the last 3 s of the master's output, LUFS (None until something has played).
    pub fn lufs(&self) -> Option<f32> {
        match self.lufs.load(Ordering::Relaxed) {
            0 => None,
            b => Some(f32::from_bits(b)),
        }
    }
    /// App volume in dB (0 = full, [`VOLUME_OFF_DB`] or lower = silent).
    pub fn volume_db(&self) -> f32 {
        -f32::from_bits(self.volume_cut_db.load(Ordering::Relaxed))
    }
    pub fn set_volume_db(&self, db: f32) {
        let cut = (-db).clamp(0.0, -VOLUME_OFF_DB);
        self.volume_cut_db.store(cut.to_bits(), Ordering::Relaxed);
    }
    /// Which interface input is recorded as it is (0: none, the guitar plays through the
    /// tone), and the gain it is heard at.
    pub fn set_line(&self, input: u8, gain: f32) {
        self.line_in.store(input as u32, Ordering::Relaxed);
        self.line_gain.store(gain.max(0.0).to_bits(), Ordering::Relaxed);
    }
    pub fn line_in(&self) -> u8 {
        self.line_in.load(Ordering::Relaxed) as u8
    }
    pub fn line_gain(&self) -> f32 {
        f32::from_bits(self.line_gain.load(Ordering::Relaxed))
    }
    /// Audio thread: the loudest sample of a block of that input.
    pub fn line_peak(&self, peak: f32) {
        if peak > f32::from_bits(self.line_peak.load(Ordering::Relaxed)) {
            self.line_peak.store(peak.to_bits(), Ordering::Relaxed);
        }
    }
    /// The loudest sample of that input since the last call; resets it.
    pub fn take_line_peak(&self) -> f32 {
        f32::from_bits(self.line_peak.swap(0, Ordering::Relaxed))
    }
    /// The app volume as a linear gain.
    pub fn volume_gain(&self) -> f32 {
        let db = self.volume_db();
        if db <= VOLUME_OFF_DB { 0.0 } else { 10f32.powf(db / 20.0) }
    }
    /// Song frames of count-in still to come before the music starts, while counting in.
    pub fn counting_in(&self) -> Option<f64> {
        let left = f64::from_bits(self.count_in_left.load(Ordering::Relaxed));
        (self.playing() && left > 0.0).then_some(left)
    }
    pub fn loop_range(&self) -> Option<(u64, u64)> {
        let (a, b) = (self.loop_start.load(Ordering::Relaxed), self.loop_end.load(Ordering::Relaxed));
        (b > a).then_some((a, b))
    }
}

/// The bottom of the app volume: at or below this it is silent.
pub const VOLUME_OFF_DB: f32 = -60.0;

/// Click sound: a 15 ms decaying sine, 1.5 kHz on beat 1, 1 kHz on the others.
fn click_sample(frames_since_beat: f64, accent: bool, sample_rate: f64) -> f32 {
    let t = frames_since_beat / sample_rate;
    if !(0.0..0.06).contains(&t) {
        return 0.0;
    }
    let f = if accent { 1500.0 } else { 1000.0 };
    ((2.0 * std::f64::consts::PI * f * t).sin() * (-t / 0.015).exp() * if accent { 0.9 } else { 0.6 }) as f32
}

/// The master's safety limiter: transparent below −1 dBFS, then a soft knee that can never
/// exceed full scale. It is a guard against crackle, not a mastering limiter.
#[inline]
pub fn safety(x: f32) -> f32 {
    const T: f32 = 0.891; // −1 dBFS
    let a = x.abs();
    if a <= T {
        x
    } else {
        let y = T + (1.0 - T) * ((a - T) / (1.0 - T)).tanh();
        y.copysign(x)
    }
}

/// Scrub chunk: the read-head speed is constant within one.
const SCRUB_CHUNK: usize = 256;
/// Fastest scrub, times normal speed.
const SCRUB_MAX_SPEED: f64 = 4.0;
/// The held playhead arrives in steps (one per UI frame, and a screen pixel is ~0.1 s of song),
/// so the head moves at the hand's speed, measured from how far and how often the steps come,
/// plus a pull towards the target with this time constant (seconds) so it never drifts away.
const SCRUB_PULL_S: f64 = 0.05;
/// The hand counts as still once no step has come for 1.5 step intervals, kept between these
/// (seconds). Still means silent: the playback is 100% the hand's.
const SCRUB_STILL_MIN_S: f64 = 0.04;
const SCRUB_STILL_MAX_S: f64 = 0.2;
/// Fade in/out time when the hand starts or stops (seconds): quick, but no click.
const SCRUB_FADE_S: f64 = 0.008;

/// Scrub grain length, frames (≈43 ms at 48 kHz). Grains overlap by half, so a new one starts
/// every `SCRUB_GRAIN / 2` frames.
const SCRUB_GRAIN: u64 = 2048;

/// How far a new grain may move from where the head is to line up with the old one (WSOLA),
/// frames (10 ms at 48 kHz: a full cycle of anything above 100 Hz).
const SCRUB_SEEK: usize = 480;
/// How much of the overlap is compared when lining a grain up, frames.
const SCRUB_MATCH: usize = 512;

/// WSOLA: the start near `nominal` whose audio best matches what the fading-out grain is
/// about to play (from `cont`), so the crossfade adds in phase instead of cancelling.
fn wsola_start(state: &RenderState, nominal: u64, cont: u64) -> u64 {
    const W: usize = SCRUB_MATCH + 2 * SCRUB_SEEK;
    let lo = nominal.saturating_sub(SCRUB_SEEK as u64);
    if nominal.abs_diff(cont) == 0 {
        return nominal;
    }
    let (mut rl, mut rr) = ([0f32; SCRUB_MATCH], [0f32; SCRUB_MATCH]);
    mix_tracks(state, cont, &mut rl, &mut rr, PartGain::steady(state), Pick::All);
    let (mut cl, mut cr) = ([0f32; W], [0f32; W]);
    mix_tracks(state, lo, &mut cl, &mut cr, PartGain::steady(state), Pick::All);
    let (mut best, mut best_lag) = (f32::MIN, (nominal - lo) as usize);
    // Coarse (every 2nd lag and sample) is plenty to find the right cycle.
    let mut lag = 0;
    while lag + SCRUB_MATCH <= W {
        let (mut dot, mut en) = (0f32, 1e-9f32);
        let mut j = 0;
        while j < SCRUB_MATCH {
            let c = cl[lag + j] + cr[lag + j];
            dot += c * (rl[j] + rr[j]);
            en += c * c;
            j += 2;
        }
        let score = dot / en.sqrt();
        if score > best {
            (best, best_lag) = (score, lag);
        }
        lag += 2;
    }
    if best <= 0.0 {
        return nominal; // silence or nothing alike: stay where the head is
    }
    lo + best_lag as u64
}

/// A grain that plays nothing (slowed playback starting from silence).
const SILENT_GRAIN: u64 = u64::MAX;

/// Adds the two overlapping grains' audio for the next `l.len()` frames (≤ [`SCRUB_CHUNK`], not
/// crossing a grain start) into `l`/`r`. `phase` is frames since the grains began: grain
/// `(phase / H) % 2` started most recently. Hann windows at half overlap sum to exactly 1.
fn overlap_add(state: &RenderState, grain: [u64; 2], phase: u64, l: &mut [f32], r: &mut [f32], part: Option<PartGain>) {
    const G: u64 = SCRUB_GRAIN;
    const H: u64 = G / 2;
    let c = l.len();
    let offs = [phase % G, (phase + G - H) % G];
    let (mut gl, mut gr) = ([0f32; SCRUB_CHUNK], [0f32; SCRUB_CHUNK]);
    for v in 0..2 {
        if grain[v] == SILENT_GRAIN {
            continue;
        }
        gl[..c].fill(0.0);
        gr[..c].fill(0.0);
        mix_tracks(state, grain[v] + offs[v], &mut gl[..c], &mut gr[..c], part, Pick::All);
        for j in 0..c {
            let w = (std::f64::consts::PI * (offs[v] + j as u64) as f64 / G as f64).sin().powi(2) as f32;
            l[j] += gl[j] * w;
            r[j] += gr[j] * w;
        }
    }
}

/// The click at song frame `x` (fractional), with the song playing at `speed`: the click
/// itself is never slowed, only spaced out.
///
/// The grid runs back before bar 1 as well, so a lead-in (a pickup, a part that starts
/// early) has its click on the same beats.
///
/// A stretch with its own tempo clicks on its own beats, the first where it starts.
fn click_at(c: &ClickParams, frame: f64, speed: f64, sr: f64) -> f32 {
    for (a, b, beat) in c.sections.iter().filter(|(a, b, _)| b > a && frame >= *a) {
        // Its last click rings out past its end.
        let start = a + ((frame - a) / beat).floor() * beat;
        if start < *b && (frame < *b || (frame - start) / speed < 0.06 * sr) {
            return click_on(c, (*a, *beat), frame, speed, sr);
        }
    }
    // A beat of the song's grid just before such a stretch would stumble into its first.
    let start = c.bar1_frame + ((frame - c.bar1_frame) / c.beat_frames).floor() * c.beat_frames;
    if c.sections.iter().any(|(a, b, _)| b > a && start < *a && a - start < 0.1 * sr) {
        return 0.0;
    }
    click_on(c, (c.bar1_frame, c.beat_frames), frame, speed, sr)
}

/// The click at `frame` on the grid that holds at `at`, carried on past that grid's own ends:
/// what a count-in into `at` clicks on.
fn click_toward(c: &ClickParams, at: f64, frame: f64, speed: f64, sr: f64) -> f32 {
    click_on(c, c.grid_toward(at), frame, speed, sr)
}

fn click_on(c: &ClickParams, (first, beat_frames): (f64, f64), frame: f64, speed: f64, sr: f64) -> f32 {
    let x = frame - first;
    let beat = (x / beat_frames).floor();
    let since = (x - beat * beat_frames) / speed;
    let accent = (beat as i64).rem_euclid(c.beats_per_bar.max(1) as i64) == 0;
    click_sample(since, accent, sr) * c.gain
}

/// One block of scrub audio, pitch kept. The read head chases the held playhead; the sound is
/// made of short overlapping grains that each play the audio at normal speed from where the
/// head was when the grain began (Hann windows, which sum to exactly 1 at half overlap). Moving
/// faster or backwards changes where the grains come from, never their pitch.
fn render_scrub(state: &RenderState, transport: &Transport, left: &mut [f32], right: &mut [f32]) {
    const G: u64 = SCRUB_GRAIN;
    const H: u64 = G / 2;
    let sr = state.sample_rate as f64;
    if !transport.scrub_live.swap(true, Ordering::Relaxed) {
        let p = transport.position.load(Ordering::Relaxed);
        transport.scrub_head.store((p as f64).to_bits(), Ordering::Relaxed);
        transport.scrub_gain.store(0f32.to_bits(), Ordering::Relaxed);
        transport.scrub_phase.store(0, Ordering::Relaxed);
        // Grain 1 is mid-way through at the start; it reads the same spot as grain 0.
        transport.scrub_grain[1].store(p.saturating_sub(H), Ordering::Relaxed);
        // Where it was grabbed counts as the last step, long ago: the hand starts still.
        // The first target is the grab itself, not a move (the UI's playhead is a frame or so
        // behind the audio, and the section map grabs by jumping): it is silent.
        let grab = transport.scrub_target.load(Ordering::Relaxed);
        transport.scrub_last_target.store(grab, Ordering::Relaxed);
        transport.scrub_last_step.store(0, Ordering::Relaxed);
        transport.scrub_still_after.store(0, Ordering::Relaxed);
        transport.scrub_vel.store(0f64.to_bits(), Ordering::Relaxed);
    }
    let mut head = f64::from_bits(transport.scrub_head.load(Ordering::Relaxed));
    let mut gain = f32::from_bits(transport.scrub_gain.load(Ordering::Relaxed));
    let mut phase = transport.scrub_phase.load(Ordering::Relaxed);
    let mut grain = [0, 1].map(|v| transport.scrub_grain[v].load(Ordering::Relaxed));
    let target_u = transport.scrub_target.load(Ordering::Relaxed).min(state.length_frames);
    let target = target_u as f64;
    // A new step from the UI: the hand's speed is its size over the time since the last one.
    let mut vel = f64::from_bits(transport.scrub_vel.load(Ordering::Relaxed));
    let mut last_step = transport.scrub_last_step.load(Ordering::Relaxed);
    let mut still_after = transport.scrub_still_after.load(Ordering::Relaxed);
    let last_target = transport.scrub_last_target.load(Ordering::Relaxed);
    if target_u != last_target {
        // The first step after holding still is timed as one screen frame (60 Hz); the time it
        // was held says nothing about how fast it is now moving.
        let was_moving = phase - last_step < still_after;
        let dt = if was_moving { phase - last_step } else { (sr / 60.0) as u64 };
        let dt = dt.clamp(left.len().max(1) as u64, (SCRUB_STILL_MAX_S * sr) as u64);
        vel = (target - last_target as f64) / dt as f64;
        still_after = ((1.5 * dt as f64) as u64).clamp((SCRUB_STILL_MIN_S * sr) as u64, (SCRUB_STILL_MAX_S * sr) as u64);
        last_step = phase;
        transport.scrub_last_target.store(target_u, Ordering::Relaxed);
    }
    let vol = transport.volume_gain();
    transport.volume_applied_cut.store((1.0 - vol).to_bits(), Ordering::Relaxed);
    let mut src = [[0f32; SCRUB_CHUNK]; 2]; // L/R
    let mut block_peak = 0f32;
    let n = left.len();
    let mut i = 0;
    while i < n {
        // A chunk never crosses a grain start.
        let c = (n - i).min(SCRUB_CHUNK).min((H - phase % H) as usize);
        if phase.is_multiple_of(H) {
            let v = ((phase / H) % 2) as usize;
            // The other grain is half-way and fading out; it plays on from here.
            let cont = grain[1 - v] + H;
            grain[v] = wsola_start(state, head.max(0.0).round() as u64, cont);
        }
        let moving = phase - last_step < still_after;
        let max = SCRUB_MAX_SPEED * c as f64;
        let adv = if moving {
            (vel * c as f64 + (target - head) * (c as f64 / (SCRUB_PULL_S * sr)).min(1.0)).clamp(-max, max)
        } else if gain == 0.0 {
            target - head // still and faded out: the head can just sit on the target
        } else {
            0.0 // still, fading out: hold where the hand stopped
        };
        let fade = (1.0 / (SCRUB_FADE_S * sr)) as f32;
        let g_step = (if moving { 1.0 - gain } else { -gain }).clamp(-fade, fade);
        let [sl, sr_] = &mut src;
        sl[..c].fill(0.0);
        sr_[..c].fill(0.0);
        overlap_add(state, grain, phase, &mut sl[..c], &mut sr_[..c], PartGain::steady(state));
        for j in 0..c {
            let (l, r) = (sl[j], sr_[j]);
            gain = (gain + g_step).clamp(0.0, 1.0);
            let (l, r) = (safety(l * state.master_gain * gain), safety(r * state.master_gain * gain));
            block_peak = block_peak.max(l.abs()).max(r.abs());
            left[i + j] = l * vol;
            right[i + j] = r * vol;
        }
        head += adv;
        phase += c as u64;
        i += c;
    }
    transport.scrub_head.store(head.to_bits(), Ordering::Relaxed);
    transport.scrub_gain.store(gain.to_bits(), Ordering::Relaxed);
    transport.scrub_phase.store(phase, Ordering::Relaxed);
    transport.scrub_vel.store(vel.to_bits(), Ordering::Relaxed);
    transport.scrub_last_step.store(last_step, Ordering::Relaxed);
    transport.scrub_still_after.store(still_after, Ordering::Relaxed);
    for (slot, g) in transport.scrub_grain.iter().zip(grain) {
        slot.store(g, Ordering::Relaxed);
    }
    transport.position.store(head.max(0.0).round() as u64, Ordering::Relaxed);
    let p = (block_peak * 10_000.0) as u64;
    if p > transport.peak.load(Ordering::Relaxed) {
        transport.peak.store(p, Ordering::Relaxed);
    }
}

/// Renders one block into `left`/`right` (same length) and advances the transport.
pub fn render_block(state: &RenderState, transport: &Transport, left: &mut [f32], right: &mut [f32]) {
    render_block_at(state, transport, left, right, None);
}

/// [`render_block`], also writing the song frame each output sample played into `positions`
/// ([`crate::record::NONE`] while stopped, counting in or slowed), for recording.
pub fn render_block_at(state: &RenderState, transport: &Transport, left: &mut [f32], right: &mut [f32], positions: Option<&mut [u64]>) {
    render_block_full(state, transport, left, right, positions, &[]);
}

/// [`render_block_at`] with MIDI from the keyboard (`input`, offsets in this block), which
/// plays the MIDI track that takes input.
pub fn render_block_full(state: &RenderState, transport: &Transport, left: &mut [f32], right: &mut [f32], mut positions: Option<&mut [u64]>, input: &[aquafire_studio_plugins::Event]) {
    transport.block.store(left.len() as u32, Ordering::Relaxed);
    if render_song(state, transport, left, right, positions.as_deref_mut()) {
        transport.clock.fetch_add(left.len() as u64, Ordering::Relaxed);
        return;
    }
    if !state.midi.is_empty() {
        play_midi(state, transport, left, right, positions.as_deref(), input);
    }
    if let Some(f) = &state.focus
        && !transport.playing()
    {
        f.run(left, right);
    }
    master(state, transport, left, right);
    transport.clock.fetch_add(left.len() as u64, Ordering::Relaxed);
}

/// The song itself (clips, click, count-in), before the master, advancing the transport.
/// True when it was a scrub, which does its own master stage.
fn render_song(state: &RenderState, transport: &Transport, left: &mut [f32], right: &mut [f32], mut positions: Option<&mut [u64]>) -> bool {
    if let Some(ps) = positions.as_deref_mut() {
        ps.fill(crate::record::NONE);
    }
    left.fill(0.0);
    right.fill(0.0);
    if transport.has_pending.swap(false, Ordering::AcqRel) {
        transport.position.store(transport.pending_locate.load(Ordering::Relaxed), Ordering::Relaxed);
        transport.stretch_live.store(false, Ordering::Relaxed);
    }
    if state.sample_rate == 0 {
        return false;
    }
    if transport.scrub.load(Ordering::Acquire) {
        transport.stretch_live.store(false, Ordering::Relaxed);
        render_scrub(state, transport, left, right);
        return true;
    }
    transport.scrub_live.store(false, Ordering::Relaxed);
    let playing = transport.playing();
    let started = playing && !transport.was_playing.swap(playing, Ordering::Relaxed);
    if !playing {
        transport.was_playing.store(false, Ordering::Relaxed);
        transport.count_in_left.store(0f64.to_bits(), Ordering::Relaxed);
        return false;
    }
    let n = left.len();
    // Repeat is a loop of the whole song (never while recording: a take ends with the song).
    let rolling = transport.recording();
    let lp = transport.loop_range().or_else(|| (transport.repeat() && !rolling && state.length_frames > 0).then_some((0, state.length_frames)));
    let sr = state.sample_rate as f64;
    let speed = state.speed();
    let mut count = f64::from_bits(transport.count_in_left.load(Ordering::Relaxed));
    let mut live = transport.stretch_live.load(Ordering::Relaxed) && speed < 1.0;
    if started {
        count = state.count_in.map(|c| c.frames * c.grid.stretch_toward(transport.position.load(Ordering::Relaxed) as f64)).unwrap_or(0.0);
        live = false;
    }
    if state.count_in.is_none() {
        count = 0.0;
    }
    // Where the song is, in song frames (fractional only while slowed).
    let mut head = if live { f64::from_bits(transport.stretch_head.load(Ordering::Relaxed)) } else { transport.position.load(Ordering::Relaxed) as f64 };
    let mut phase = transport.stretch_phase.load(Ordering::Relaxed);
    let mut grain = [0, 1].map(|v| transport.stretch_grain[v].load(Ordering::Relaxed));
    // The practice part's level ramps from where the last block left it.
    let part = state.part.map(|(idx, target)| {
        let g0 = 1.0 - f32::from_bits(transport.part_applied.load(Ordering::Relaxed));
        transport.part_applied.store((1.0 - target).to_bits(), Ordering::Relaxed);
        PartGain { idx, g0, step: (target - g0) / n.max(1) as f32 }
    });
    if state.part.is_none() {
        transport.part_applied.store(0f32.to_bits(), Ordering::Relaxed);
    }
    let mut stopped = false;
    let mut i = 0usize;
    'block: while i < n {
        if count > 0.0 {
            // Count-in: only the click, on the grid, ending where the song starts.
            let out = ((count / speed).ceil() as usize).clamp(1, n - i);
            // The last of it is the take's lead-in: those frames stand just before the start.
            if let (Some(ci), Some(ps), true) = (state.count_in.filter(|c| c.lead > 0.0), positions.as_deref_mut(), speed >= 1.0) {
                let (p0, left_now, lead) = (head.round() as u64, count.ceil() as u64, ci.lead.ceil() as u64);
                for j in 0..out {
                    let before = left_now.saturating_sub(j as u64);
                    if before >= 1 && before <= lead && before <= p0 {
                        ps[i + j] = (p0 - before) | crate::record::LEAD;
                    }
                }
            }
            if let Some(ci) = state.count_in {
                for j in 0..out {
                    let v = click_toward(&ci.grid, head, head - count + j as f64 * speed, speed, sr);
                    left[i + j] += v;
                    right[i + j] += v;
                }
            }
            count -= out as f64 * speed;
            if count < 1e-6 {
                count = 0.0;
            }
            live = false;
            i += out;
            continue;
        }
        if speed >= 1.0 {
            // Normal speed: straight from the clips, in runs that don't cross the loop end or the
            // end of the song.
            let mut p = head.round() as u64;
            while i < n {
                if let Some((a, b)) = lp
                    && p >= b
                {
                    p = a;
                    if let Some(ci) = state.count_in.filter(|c| c.wrap > 0.0) {
                        count = ci.wrap * ci.grid.stretch_toward(p as f64);
                        head = p as f64;
                        continue 'block;
                    }
                }
                let room = match lp {
                    Some((_, b)) => b - p,
                    None if p >= state.length_frames => {
                        stopped = true;
                        break;
                    }
                    None => state.length_frames - p,
                };
                let run = ((n - i) as u64).min(room) as usize;
                // What plays live first (a changed tone, kit mix or stack); the rest from audio.
                let live = if state.live_tones.is_empty() && state.live_drums.is_empty() && state.live_strips.is_empty() { 0 } else { crate::live::mix(state, p, &mut left[i..i + run], &mut right[i..i + run], part.map(|g| g.at(i))) };
                mix_tracks(state, p, &mut left[i..i + run], &mut right[i..i + run], part.map(|g| g.at(i)), Pick::Not(live));
                if let Some(ps) = positions.as_deref_mut() {
                    for (j, slot) in ps.iter_mut().skip(i).take(run).enumerate() {
                        *slot = p + j as u64;
                    }
                }
                if let Some(c) = state.click {
                    for j in 0..run {
                        let v = click_at(&c, (p + j as u64) as f64, 1.0, sr);
                        left[i + j] += v;
                        right[i + j] += v;
                    }
                }
                i += run;
                p += run as u64;
            }
            head = p as f64;
            if lp.is_none() && p >= state.length_frames {
                stopped = true;
            }
            break;
        }
        // Slowed: overlapping grains, each playing the audio at normal speed from where the head
        // was when it began, lined up with the one before (WSOLA). The head moves at `speed`.
        const H: u64 = SCRUB_GRAIN / 2;
        if !live {
            phase = 0;
            grain = [SILENT_GRAIN; 2];
            live = true;
        }
        while i < n {
            if let Some((a, b)) = lp
                && head >= b as f64
            {
                if let Some(ci) = state.count_in.filter(|c| c.wrap > 0.0) {
                    head = a as f64;
                    count = ci.wrap * ci.grid.stretch_toward(head);
                    live = false;
                    continue 'block;
                }
                head = a as f64 + (head - b as f64);
            }
            if lp.is_none() && head >= state.length_frames as f64 {
                stopped = true;
                break 'block;
            }
            let c = (n - i).min(SCRUB_CHUNK).min((H - phase % H) as usize);
            if phase.is_multiple_of(H) {
                let v = ((phase / H) % 2) as usize;
                let at = head.max(0.0).round() as u64;
                grain[v] = if grain[1 - v] == SILENT_GRAIN { at } else { wsola_start(state, at, grain[1 - v] + H) };
            }
            overlap_add(state, grain, phase, &mut left[i..i + c], &mut right[i..i + c], part.map(|g| g.at(i)));
            if let Some(ck) = state.click {
                for j in 0..c {
                    let v = click_at(&ck, head + j as f64 * speed, speed, sr);
                    left[i + j] += v;
                    right[i + j] += v;
                }
            }
            head += c as f64 * speed;
            phase += c as u64;
            i += c;
        }
    }
    if stopped {
        transport.set_playing(false);
        transport.was_playing.store(false, Ordering::Relaxed);
        // A finished song goes back to the beginning (a take keeps its end until it is filed).
        if !rolling {
            head = 0.0;
            live = false;
        }
    }
    transport.position.store(head.max(0.0).round() as u64, Ordering::Relaxed);
    transport.count_in_left.store(count.to_bits(), Ordering::Relaxed);
    transport.stretch_live.store(live && speed < 1.0, Ordering::Relaxed);
    transport.stretch_head.store(head.to_bits(), Ordering::Relaxed);
    transport.stretch_phase.store(phase, Ordering::Relaxed);
    for (slot, g) in transport.stretch_grain.iter().zip(grain) {
        slot.store(g, Ordering::Relaxed);
    }
    false
}

/// Master, safety limiter, meter, then the listening volume (ramped from the last block's).
fn master(state: &RenderState, transport: &Transport, left: &mut [f32], right: &mut [f32]) {
    let n = left.len();
    let target = transport.volume_gain();
    let mut vol = 1.0 - f32::from_bits(transport.volume_applied_cut.load(Ordering::Relaxed));
    let vol_step = (target - vol) / n.max(1) as f32;
    transport.volume_applied_cut.store((1.0 - target).to_bits(), Ordering::Relaxed);
    let mut overs = 0u64;
    let mut block_peak = 0.0f32;
    let stats = state.master.as_ref().and_then(|m| m.process(state.master_gain, state.sample_rate, left, right));
    let g = if stats.is_some() { 1.0 } else { state.master_gain };
    let limited = stats.is_some_and(|s| s.limited);
    if let Some(st) = stats {
        transport.lufs.store(st.lufs.to_bits(), Ordering::Relaxed);
        if st.squeeze_db > f32::from_bits(transport.squeeze.load(Ordering::Relaxed)) {
            transport.squeeze.store(st.squeeze_db.to_bits(), Ordering::Relaxed);
        }
        if st.reduction_db > f32::from_bits(transport.reduction.load(Ordering::Relaxed)) {
            transport.reduction.store(st.reduction_db.to_bits(), Ordering::Relaxed);
        }
    }
    for i in 0..n {
        let (l, r) = (left[i] * g, right[i] * g);
        if l.abs() > 1.0 || r.abs() > 1.0 {
            overs += 1;
        }
        let (l, r) = if limited { (l, r) } else { (safety(l), safety(r)) };
        block_peak = block_peak.max(l.abs()).max(r.abs());
        vol += vol_step;
        left[i] = l * vol;
        right[i] = r * vol;
    }
    if overs > 0 {
        transport.overs.fetch_add(overs, Ordering::Relaxed);
    }
    let p = (block_peak * 10_000.0) as u64;
    if p > transport.peak.load(Ordering::Relaxed) {
        transport.peak.store(p, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_headphone_tuning_is_heard_only_when_one_is_set() {
        use aquafire_studio_model::{BandKind, Eq, EqBand};
        let sine = || -> Vec<f32> { (0..9600).map(|i| 0.1 * (i as f32 * 1000.0 * std::f32::consts::TAU / 48_000.0).sin()).collect() };
        let peak = |v: &[f32]| v[4800..].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        let p = Phones::default();
        let (mut l, mut r) = (sine(), sine());
        p.run(48_000, &mut l, &mut r);
        assert_eq!(l, sine(), "no tuning: the block is as it was");
        let mut eq = Eq { on: true, bands: vec![EqBand::new(BandKind::Bell, 1000.0, 6.0)], gain_db: -2.0 };
        p.set(Some(&eq));
        assert!(p.on());
        p.run(48_000, &mut l, &mut r);
        let want = 0.1 * 10f32.powf(4.0 / 20.0);
        assert!((peak(&l) - want).abs() < 0.003 && (peak(&r) - want).abs() < 0.003, "+6 dB at 1 kHz less 2 dB of preamp: {} for {want}", peak(&l));
        // Off keeps the bands and plays the headphones as they are.
        eq.on = false;
        p.set(Some(&eq));
        let mut l = sine();
        p.run(48_000, &mut l, &mut r);
        assert!(!p.on() && l == sine());
    }

    fn state(frames: usize) -> RenderState {
        let audio = Arc::new(Audio { sample_rate: 48_000, channels: vec![vec![0.5; frames], vec![0.25; frames]] });
        RenderState { master: None, sample_rate: 48_000, length_frames: frames as u64, master_gain: 1.0, tracks: vec![RenderTrack { audio, gain: 0.5, clips: vec![RenderClip::whole(frames as u64)], owner: 0, pan: [1.0, 1.0] }], click: None, ..Default::default() }
    }

    /// A ramp, so where the read head is can be told from the sample values.
    #[test]
    fn a_ride_moves_a_tracks_level_through_the_song() {
        let mut s = state(48_000);
        // Full level to 0.25 s, down to −20 dB by 0.5 s, silent from 0.75 s.
        let strip = aquafire_studio_model::Strip { rides: [(0.25, 0.0), (0.5, -20.0), (0.74, -20.0), (0.75, -60.0)].map(|(t_s, db)| aquafire_studio_model::Ride { t_s, db }).to_vec(), ..Default::default() };
        s.rides = vec![Rides::new(&strip, 48_000)];
        let plain = state(48_000);
        let at = |s: &RenderState, f: u64| {
            let (mut l, mut r) = ([0.0f32; 64], [0.0f32; 64]);
            mix_tracks(s, f, &mut l, &mut r, None, Pick::All);
            l.iter().map(|v| v.abs()).fold(0.0f32, f32::max)
        };
        assert_eq!(at(&s, 4_800), at(&plain, 4_800));
        // Half way down in dB is −10 dB.
        let mid = at(&s, 18_000 - 32) / at(&plain, 18_000);
        assert!((mid - 0.316).abs() < 0.02, "{mid}");
        let low = at(&s, 30_000) / at(&plain, 30_000);
        assert!((low - 0.1).abs() < 0.005, "{low}");
        assert_eq!(at(&s, 40_000), 0.0);
        // A track without rides is not touched by another's.
        assert_eq!(s.ride(1, 0, 64), None);
    }

    fn ramp_state(frames: usize) -> RenderState {
        let ch: Vec<f32> = (0..frames).map(|i| i as f32 / frames as f32).collect();
        let audio = Arc::new(Audio { sample_rate: 48_000, channels: vec![ch.clone(), ch] });
        RenderState { master: None, sample_rate: 48_000, length_frames: frames as u64, master_gain: 1.0, tracks: vec![RenderTrack { audio, gain: 1.0, clips: vec![RenderClip::whole(frames as u64)], owner: 0, pan: [1.0, 1.0] }], ..Default::default() }
    }

    #[test]
    fn scrub_follows_the_held_playhead_then_fades_when_it_stops() {
        let s = ramp_state(480_000);
        let t = Transport::default();
        t.locate(100_000);
        let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
        render_block(&s, &t, &mut l, &mut r);
        // Grab it, then move it 0.25 s further on: the head moves there, forwards, with sound.
        t.scrub_to(100_000);
        render_block(&s, &t, &mut l, &mut r);
        t.scrub_to(112_000);
        let mut heard = 0f32;
        let mut last = t.position();
        for _ in 0..200 {
            render_block(&s, &t, &mut l, &mut r);
            let pk = l.iter().fold(0f32, |m, x| m.max(x.abs()));
            heard = heard.max(pk);
            assert!(t.position() >= last, "forwards");
            // Once the hand is still (silent) the head may jump straight to it.
            assert!(pk < 1e-6 || t.position() - last <= 4 * 256 + 1, "at most 4x speed while heard");
            last = t.position();
        }
        assert!(heard > 0.1);
        assert!((t.position() as i64 - 112_000).abs() < 50, "at {}", t.position());
        // Held still: silent, no hum.
        render_block(&s, &t, &mut l, &mut r);
        assert!(l.iter().all(|x| x.abs() < 1e-3), "still: {}", l[0]);
        // Backwards plays backwards.
        t.scrub_to(104_000);
        render_block(&s, &t, &mut l, &mut r);
        render_block(&s, &t, &mut l, &mut r);
        assert!(t.position() < 112_000 && t.position() > 104_000, "moves back");
        // Let go while playing: normal speed from where it was dropped.
        t.set_playing(true);
        t.end_scrub(200_000);
        render_block(&s, &t, &mut l, &mut r);
        assert_eq!(t.position(), 200_256);
        assert!((l[0] - 200_000.0 / 480_000.0).abs() < 1e-4);
    }

    /// Counts upward zero crossings → frequency in Hz.
    fn pitch_hz(x: &[f32], sr: f64) -> f64 {
        let ups = x.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        ups as f64 * sr / x.len() as f64
    }

    #[test]
    fn scrub_keeps_pitch_at_any_speed() {
        let frames = 480_000;
        let ch: Vec<f32> = (0..frames).map(|i| (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 48_000.0).sin() as f32 * 0.5).collect();
        let audio = Arc::new(Audio { sample_rate: 48_000, channels: vec![ch.clone(), ch] });
        let s = RenderState { master: None, sample_rate: 48_000, length_frames: frames as u64, master_gain: 1.0, tracks: vec![RenderTrack { audio, gain: 1.0, clips: vec![RenderClip::whole(frames as u64)], owner: 0, pan: [1.0, 1.0] }], ..Default::default() };
        // `every`: the UI sends a new playhead every that many blocks, the way a drag arrives
        // (one jump per screen frame, or per pixel when moving slowly).
        for (speed, dir, every) in [(0.6, 1i64, 1), (2.0, 1, 1), (1.0, -1, 1), (1.0, 1, 3), (0.5, 1, 6)] {
            let t = Transport::default();
            let start = 200_000i64;
            t.locate(start as u64);
            let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
            render_block(&s, &t, &mut l, &mut r);
            let mut out = Vec::new();
            for b in 1..160 {
                if b % every == 0 {
                    let at = start + dir * (b as f64 * 256.0 * speed) as i64;
                    t.scrub_to(at as u64);
                }
                render_block(&s, &t, &mut l, &mut r);
                if b > 40 {
                    let rms = (l.iter().map(|x| x * x).sum::<f32>() / 256.0).sqrt();
                    assert!(rms > 0.2, "{speed}x every {every}: gap at block {b} ({rms:.2})");
                    out.extend_from_slice(&l);
                }
            }
            let hz = pitch_hz(&out, 48_000.0);
            assert!((hz - 440.0).abs() < 440.0 * 0.01, "{speed}x dir {dir} every {every}: {hz:.0} Hz");
            let peak = out.iter().fold(0f32, |m, x| m.max(x.abs()));
            assert!(peak > 0.3 && peak <= 0.5 * 1.2, "{speed}x level {peak}");
            let want = start + dir * (159.0 * 256.0 * speed) as i64;
            assert!((t.position() as i64 - want).abs() < 4_000, "{speed}x every {every}: at {} want {want}", t.position());
        }
    }

    #[test]
    fn grabbing_the_playhead_while_playing_freezes_it_until_moved() {
        let s = ramp_state(480_000);
        let t = Transport::default();
        t.set_playing(true);
        let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
        for _ in 0..100 {
            render_block(&s, &t, &mut l, &mut r);
        }
        // Grab it where it is and hold still: no sound, no movement, while still playing.
        let at = t.position();
        t.scrub_to(at);
        for _ in 0..100 {
            render_block(&s, &t, &mut l, &mut r);
            assert!(l.iter().all(|x| x.abs() < 1e-6), "held still is silent");
            assert_eq!(t.position(), at, "held still does not move");
        }
        // Move, then stop: silent within 50 ms of the last move.
        t.scrub_to(at + 2_000);
        render_block(&s, &t, &mut l, &mut r);
        assert!(l.iter().any(|x| x.abs() > 0.01), "moving is heard");
        for _ in 0..10 {
            render_block(&s, &t, &mut l, &mut r);
        }
        assert!(l.iter().all(|x| x.abs() < 1e-6), "stopped is silent again");
        assert_eq!(t.position(), at + 2_000);
        // Let go: normal playback from there.
        t.end_scrub(at + 2_000);
        render_block(&s, &t, &mut l, &mut r);
        assert_eq!(t.position(), at + 2_256);
    }

    #[test]
    fn mixes_with_gain_and_advances() {
        let s = state(1000);
        let t = Transport::default();
        t.set_playing(true);
        let (mut l, mut r) = (vec![0.0; 64], vec![0.0; 64]);
        render_block(&s, &t, &mut l, &mut r);
        assert_eq!(l[0], 0.25);
        assert_eq!(r[0], 0.125);
        assert_eq!(t.position(), 64);
    }

    #[test]
    fn app_volume_ramps_and_leaves_the_meter_alone() {
        let s = state(10_000);
        let t = Transport::default();
        t.set_playing(true);
        let (mut l, mut r) = (vec![0.0; 64], vec![0.0; 64]);
        t.set_volume_db(-20.0);
        render_block(&s, &t, &mut l, &mut r);
        // The first block ramps from full volume down to the new one, no step.
        assert!(l[0] > 0.24 && l[63] < 0.026 && l[63] > 0.024);
        assert!((t.take_peak() - 0.25).abs() < 1e-3, "the meter shows the mix, not the listening level");
        render_block(&s, &t, &mut l, &mut r);
        assert!((l[0] - 0.025).abs() < 1e-4);
        t.set_volume_db(VOLUME_OFF_DB);
        render_block(&s, &t, &mut l, &mut r);
        render_block(&s, &t, &mut l, &mut r);
        assert!(l.iter().all(|v| *v == 0.0));
    }

    #[test]
    fn clips_place_audio_and_leave_gaps_silent() {
        let mut s = state(1000);
        // File frames 500.. played at song frame 100, for 50 frames; nothing else.
        s.tracks[0].clips = vec![RenderClip { start: 100, src: 500, len: 50, fade_in: 0, fade_out: 0, gain: 1.0, cross_in: false, cross_out: false }];
        let t = Transport::default();
        t.set_playing(true);
        let (mut l, mut r) = (vec![0.0; 200], vec![0.0; 200]);
        render_block(&s, &t, &mut l, &mut r);
        assert!(l[..100].iter().all(|v| *v == 0.0));
        assert!(l[100..150].iter().all(|v| *v == 0.25));
        assert!(l[150..].iter().all(|v| *v == 0.0));
    }

    #[test]
    fn fades_ramp_smoothly_from_and_to_silence() {
        let mut s = state(1000);
        s.tracks[0].clips = vec![RenderClip { start: 0, src: 0, len: 200, fade_in: 100, fade_out: 50, gain: 1.0, cross_in: false, cross_out: false }];
        let t = Transport::default();
        t.set_playing(true);
        let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
        render_block(&s, &t, &mut l, &mut r);
        assert_eq!(l[0], 0.0);
        assert!(l[1] > 0.0 && l[1] < 0.001);
        assert!(l[..100].windows(2).all(|w| w[1] >= w[0]), "fade in rises");
        assert_eq!(l[120], 0.25);
        assert!(l[150..200].windows(2).all(|w| w[1] <= w[0]), "fade out falls");
        assert_eq!(l[199], 0.0, "ends at silence");
    }

    #[test]
    fn clips_play_across_a_loop_wrap() {
        let mut s = state(10_000);
        s.tracks[0].clips = vec![RenderClip { start: 0, src: 0, len: 120, fade_in: 0, fade_out: 0, gain: 1.0, cross_in: false, cross_out: false }];
        let t = Transport::default();
        t.set_playing(true);
        t.set_loop(100, 200);
        t.locate(150);
        let (mut l, mut r) = (vec![0.0; 64], vec![0.0; 64]);
        render_block(&s, &t, &mut l, &mut r);
        // 150..200 is past the clip (silent), then 100..114 after the wrap plays.
        assert!(l[..50].iter().all(|v| *v == 0.0));
        assert!(l[50..64].iter().all(|v| *v == 0.25));
    }

    #[test]
    fn loops_and_locates() {
        let s = state(10_000);
        let t = Transport::default();
        t.set_playing(true);
        t.set_loop(100, 164);
        t.locate(150);
        let (mut l, mut r) = (vec![0.0; 64], vec![0.0; 64]);
        render_block(&s, &t, &mut l, &mut r);
        // 150..164 then wraps to 100..150.
        assert_eq!(t.position(), 150);
    }

    #[test]
    fn stops_at_the_end_without_a_loop() {
        let s = state(100);
        let t = Transport::default();
        t.set_playing(true);
        let (mut l, mut r) = (vec![0.0; 128], vec![0.0; 128]);
        render_block(&s, &t, &mut l, &mut r);
        assert!(!t.playing());
        assert_eq!(l[127], 0.0);
        assert_eq!(t.position(), 0, "a finished song goes back to the beginning");
    }

    #[test]
    fn repeat_starts_the_song_again_at_its_end() {
        let s = state(100);
        let t = Transport::default();
        t.set_repeat(true);
        t.set_playing(true);
        let (mut l, mut r) = (vec![0.0; 128], vec![0.0; 128]);
        render_block(&s, &t, &mut l, &mut r);
        assert!(t.playing());
        assert_eq!(t.position(), 28);
    }

    #[test]
    fn safety_limiter_never_exceeds_full_scale_and_counts_overs() {
        let audio = Arc::new(Audio { sample_rate: 48_000, channels: vec![vec![0.9; 256], vec![-0.9; 256]] });
        // Two loud tracks: 1.8 before the limiter.
        let s = RenderState { master: None, sample_rate: 48_000, length_frames: 256, master_gain: 1.0, tracks: vec![RenderTrack { audio: audio.clone(), gain: 1.0, clips: vec![RenderClip::whole(256)], owner: 0, pan: [1.0, 1.0] }, RenderTrack { audio, gain: 1.0, clips: vec![RenderClip::whole(256)], owner: 1, pan: [1.0, 1.0] }], click: None, ..Default::default() };
        let t = Transport::default();
        t.set_playing(true);
        let (mut l, mut r) = (vec![0.0; 64], vec![0.0; 64]);
        render_block(&s, &t, &mut l, &mut r);
        assert!(l.iter().chain(r.iter()).all(|v| v.abs() <= 1.0));
        assert!(l[0] > 0.95);
        assert_eq!(t.overs(), 64, "one count per frame that went over");
        // Below −1 dBFS the limiter does nothing.
        assert_eq!(safety(0.5), 0.5);
    }

    #[test]
    fn click_accents_bar_starts() {
        let mut s = state(48_000 * 3);
        s.tracks.clear();
        s.click = Some(ClickParams::new(0.0, 24_000.0, 4, 1.0));
        let t = Transport::default();
        t.set_playing(true);
        let (mut l, mut r) = (vec![0.0; 48_000], vec![0.0; 48_000]);
        render_block(&s, &t, &mut l, &mut r);
        let peak = |a: usize| l[a..a + 2000].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak(0) > 0.5 && peak(24_000) > 0.3 && peak(24_000) < peak(0));
        assert!(peak(12_000) < 1e-6);
    }

    fn grid() -> ClickParams {
        ClickParams::new(0.0, 24_000.0, 4, 1.0)
    }

    #[test]
    fn count_in_clicks_a_bar_then_plays_from_the_playhead() {
        let mut s = state(480_000);
        s.count_in = Some(CountIn { frames: 96_000.0, wrap: 0.0, lead: 0.0, grid: grid() });
        let t = Transport::default();
        t.locate(192_000); // bar 3
        t.set_playing(true);
        let (mut l, mut r) = (vec![0.0; 96_000], vec![0.0; 96_000]);
        render_block(&s, &t, &mut l, &mut r);
        // A bar of click (accent first), no stems, playhead held.
        let peak = |l: &[f32], a: usize| l[a..a + 2000].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak(&l, 0) > 0.5 && peak(&l, 24_000) > 0.3 && peak(&l, 24_000) < peak(&l, 0));
        assert!(l[12_000].abs() < 1e-6, "no stems during the count-in");
        assert_eq!(t.position(), 192_000);
        assert!(t.counting_in().is_none(), "the count-in is over");
        let (mut l, mut r) = (vec![0.0; 64], vec![0.0; 64]);
        render_block(&s, &t, &mut l, &mut r);
        assert_eq!(l[10], 0.25, "then the song");
        assert_eq!(t.position(), 192_064);
        // A locate while playing does not count in again; stopping and starting does.
        t.locate(0);
        render_block(&s, &t, &mut l, &mut r);
        assert_eq!(l[10], 0.25);
        t.set_playing(false);
        render_block(&s, &t, &mut l, &mut r);
        t.set_playing(true);
        render_block(&s, &t, &mut l, &mut r);
        assert!(t.counting_in().is_some());
    }

    #[test]
    fn a_gap_between_passes_without_a_count_in() {
        let mut s = state(480_000);
        s.count_in = Some(CountIn { frames: 0.0, wrap: 300.0, lead: 0.0, grid: grid() });
        let t = Transport::default();
        t.set_loop(100, 600);
        t.locate(100);
        t.set_playing(true);
        let (mut l, mut r) = (vec![0.0; 1_000], vec![0.0; 1_000]);
        render_block(&s, &t, &mut l, &mut r);
        // 500 song straight away, 300 of gap, then the loop again from its start.
        assert_eq!(l[200], 0.25);
        assert_eq!(l[650], 0.0);
        assert_eq!(l[900], 0.25);
        assert_eq!(t.position(), 300);
    }

    #[test]
    fn the_gap_is_the_next_takes_lead_in() {
        use crate::record::{LEAD, NONE};
        let mut s = state(480_000);
        s.count_in = Some(CountIn { frames: 400.0, wrap: 300.0, lead: 300.0, grid: grid() });
        let t = Transport::default();
        t.set_loop(1_000, 1_500);
        t.locate(1_000);
        t.set_playing(true);
        let (mut l, mut r, mut ps) = (vec![0.0; 1_400], vec![0.0; 1_400], vec![0u64; 1_400]);
        render_block_at(&s, &t, &mut l, &mut r, Some(&mut ps));
        // 400 of count-in (the last 300 are lead-in), 500 of song, 300 of gap (all lead-in), song.
        assert_eq!(ps[99], NONE);
        assert_eq!(ps[100], 700 | LEAD);
        assert_eq!(ps[399], 999 | LEAD);
        assert_eq!(ps[400], 1_000);
        assert_eq!(ps[899], 1_499);
        assert_eq!(ps[900], 700 | LEAD);
        assert_eq!(ps[1_199], 999 | LEAD);
        assert_eq!(ps[1_200], 1_000);
    }

    #[test]
    fn count_in_before_every_pass_when_asked() {
        let mut s = state(480_000);
        s.count_in = Some(CountIn { frames: 1_000.0, wrap: 1_000.0, lead: 0.0, grid: grid() });
        let t = Transport::default();
        t.set_loop(100, 600);
        t.locate(100);
        t.set_playing(true);
        let (mut l, mut r) = (vec![0.0; 2_000], vec![0.0; 2_000]);
        render_block(&s, &t, &mut l, &mut r);
        // 1000 count-in, 500 song, wrap → 500 more count-in.
        assert_eq!(l[1_200], 0.25);
        assert_eq!(l[1_700], 0.0);
        assert_eq!(t.position(), 100);
        assert!(t.counting_in().is_some_and(|f| (f - 500.0).abs() < 1.0));
    }

    #[test]
    fn slowed_playback_keeps_pitch_and_moves_at_the_speed() {
        let frames = 480_000;
        let ch: Vec<f32> = (0..frames).map(|i| (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 48_000.0).sin() as f32 * 0.5).collect();
        let audio = Arc::new(Audio { sample_rate: 48_000, channels: vec![ch.clone(), ch] });
        for speed in [0.5, 0.75, 0.9] {
            let s = RenderState { master: None, sample_rate: 48_000, length_frames: frames as u64, master_gain: 1.0, tracks: vec![RenderTrack { audio: audio.clone(), gain: 1.0, clips: vec![RenderClip::whole(frames as u64)], owner: 0, pan: [1.0, 1.0] }], speed, ..Default::default() };
            let t = Transport::default();
            t.locate(100_000);
            t.set_playing(true);
            let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
            let mut out = Vec::new();
            for b in 0..400 {
                render_block(&s, &t, &mut l, &mut r);
                if b > 10 {
                    let rms = (l.iter().map(|x| x * x).sum::<f32>() / 256.0).sqrt();
                    assert!(rms > 0.25, "{speed}x: dip at block {b} ({rms:.2})");
                    out.extend_from_slice(&l);
                }
            }
            let hz = pitch_hz(&out, 48_000.0);
            assert!((hz - 440.0).abs() < 440.0 * 0.01, "{speed}x: {hz:.0} Hz");
            let want = 100_000.0 + 400.0 * 256.0 * speed;
            assert!((t.position() as f64 - want).abs() < 2.0, "{speed}x: at {} want {want}", t.position());
        }
    }

    #[test]
    fn slowed_click_is_spaced_out_not_stretched() {
        let mut s = state(480_000);
        s.tracks.clear();
        s.click = Some(grid());
        s.speed = 0.5;
        let t = Transport::default();
        t.set_playing(true);
        let (mut l, mut r) = (vec![0.0; 96_000], vec![0.0; 96_000]);
        render_block(&s, &t, &mut l, &mut r);
        let peak = |a: usize| l[a..a + 1500].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        // Beats every 48 000 output frames at half speed; nothing at the normal-speed beat.
        assert!(peak(0) > 0.5 && peak(48_000) > 0.3);
        assert!(peak(24_000) < 1e-6);
        // The click is still 15 ms long: silent 0.1 s after a beat.
        assert!(peak(4_800) < 1e-3);
    }

    #[test]
    fn practice_part_level_ramps_instead_of_stepping() {
        let mut s = state(480_000);
        s.part = Some((0, 1.0));
        let t = Transport::default();
        t.set_playing(true);
        let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
        render_block(&s, &t, &mut l, &mut r);
        assert_eq!(l[100], 0.25);
        s.part = Some((0, 0.0));
        render_block(&s, &t, &mut l, &mut r);
        assert!(l[0] > 0.24 && l[255] < 0.002, "ramps down over the block");
        assert!(l.windows(2).all(|w| w[1] <= w[0]));
        render_block(&s, &t, &mut l, &mut r);
        assert!(l.iter().all(|v| *v == 0.0), "then silent");
    }

    #[test]
    fn pan_keeps_centre_and_moves_sides() {
        assert_eq!(pan_gains(0.0, false), [1.0, 1.0]);
        let m = pan_gains(0.0, true);
        assert!((m[0] - 1.0).abs() < 1e-6 && (m[1] - 1.0).abs() < 1e-6, "{m:?}");
        assert_eq!(pan_gains(-1.0, false), [1.0, 0.0]);
        assert_eq!(pan_gains(0.5, false), [0.5, 1.0]);
        let r = pan_gains(1.0, true);
        assert!(r[0].abs() < 1e-6 && (r[1] - std::f32::consts::SQRT_2).abs() < 1e-5, "{r:?}");
        // Constant power for mono: L² + R² stays 2 everywhere.
        for p in [-0.7f32, -0.2, 0.3, 0.9] {
            let g = pan_gains(p, true);
            assert!((g[0] * g[0] + g[1] * g[1] - 2.0).abs() < 1e-5);
        }
        assert_eq!(pan_gains(f32::NAN, false), [1.0, 1.0]);
    }

    #[test]
    fn a_stretch_with_its_own_tempo_clicks_on_its_own_beats() {
        // Song beats every 24 000 frames; from 50 ms after beat 10, three beats of 36 000.
        let mut c = ClickParams::new(0.0, 24_000.0, 4, 1.0);
        let a = 242_400.0;
        c.sections[0] = (a, a + 108_000.0, 36_000.0);
        let on = |f: f64| click_at(&c, f + 1.0, 1.0, 48_000.0).abs() > 0.0;
        assert!(on(216_000.0), "the song's own beat before it");
        assert!(on(a) && on(a + 36_000.0) && on(a + 72_000.0), "its beats count from where it starts");
        assert!(!on(264_000.0) && !on(288_000.0), "the song's beats are silent inside it");
        assert!(!on(240_000.0), "a song beat 50 ms before its first beat would stumble into it");
        assert_eq!(click_at(&c, a + 1.0, 1.0, 48_000.0), click_at(&c, 1.0, 1.0, 48_000.0), "its first beat is an accent");
        assert!(on(360_000.0) && on(384_000.0), "the song's grid again after it");
        // A count-in into it is on its tempo, so as many beats long.
        assert_eq!(c.stretch_toward(a), 1.5);
        assert_eq!(c.stretch_toward(a - 30_000.0), 1.5, "starting within a beat of it counts as starting in it");
        assert_eq!(c.stretch_toward(100_000.0), 1.0);
        assert!(click_toward(&c, a, a - 36_000.0 + 1.0, 1.0, 48_000.0).abs() > 0.0, "the beat before its first, on its tempo");
    }

    #[test]
    fn the_click_runs_through_the_lead_in_on_the_same_beats() {
        // Bar 1 is two and a half beats in: the beats before it click too, and the one a
        // whole bar before bar 1 would be the accent.
        let c = ClickParams::new(2500.0, 1000.0, 4, 1.0);
        assert!(click_at(&c, 500.0, 1.0, 48_000.0).abs() > 0.0 || click_at(&c, 501.0, 1.0, 48_000.0).abs() > 0.0, "no click on the beat two before bar 1");
        assert_eq!(click_at(&c, 1500.0, 1.0, 48_000.0), click_at(&c, 3500.0, 1.0, 48_000.0), "a lead-in beat sounds like the same beat of a later bar");
        assert_eq!(click_at(&c, 2500.0 - 4000.0, 1.0, 48_000.0), click_at(&c, 2500.0, 1.0, 48_000.0), "a bar before bar 1 is an accent");
    }
}

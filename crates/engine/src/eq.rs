//! Track tape, EQ, compressor and reverb send as the engine plays them. A track's audio (its file, each take, a drum
//! part's render) is run through its tape machine and then its EQ once, in the background,
//! and the result is what the audio thread plays: so both are heard the same in playback,
//! scrubbing, slowed practice and bounces, and cost nothing while playing. While a copy is
//! behind the settings, playback runs the strip itself ([`crate::strip`]), so a change is
//! heard at once; scrubbing and slowed practice hear it when the copy is ready (a fraction
//! of a second for EQ, a few seconds for tape).

use crate::render::RenderTrack;
use aquafire_studio_devices::dsp;
use aquafire_studio_devices::fx::{Delay, DelayParams};
use aquafire_studio_model::strip::{DeEss, Echo, Gate};
use aquafire_studio_model::{Compressor, Eq, Reverb, Song, Tape, Track};
use aquafire_studio_project::Audio;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

struct Entry {
    /// The audio as it is without EQ (kept so its address stays this entry's).
    src: Arc<Audio>,
    /// The newest copy made, and the EQ ([`Eq::sound_key`]) it was made with.
    out: Option<(u64, Arc<Audio>)>,
    /// The EQ a copy is being made for right now.
    running: Option<u64>,
    /// The EQ last asked for that there is no copy of, and since when.
    want: Option<(u64, Instant)>,
    seen: bool,
}

/// A copy that replaces another is started once its settings have rested this long: until
/// then the track plays through them live ([`crate::strip`]), and a knob that is still
/// moving does not have a whole track made again for every step.
const SETTLE: Duration = Duration::from_millis(400);

pub struct EqCache {
    map: HashMap<usize, Entry>,
    tx: Sender<(usize, u64, Audio)>,
    rx: Receiver<(usize, u64, Audio)>,
    /// When the next copy that is waiting for its settings to rest can be started.
    due: Option<Instant>,
}

impl Default for EqCache {
    fn default() -> EqCache {
        let (tx, rx) = channel();
        EqCache { map: HashMap::new(), tx, rx, due: None }
    }
}

/// What a track's strip does to its audio before the fader: its group's stack (tape, EQ,
/// compressor) when the group has one, then its own tape, EQ and compressor, and the reverb
/// its send feeds (added to the track, so it follows the fader, mute and rides).
#[derive(Debug, Clone, Default)]
pub struct Chain {
    pub group: Option<Stage>,
    pub tape: Tape,
    pub eq: Eq,
    pub post: Post,
}

/// One stack's effects, in the order they run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stage {
    pub tape: Tape,
    pub eq: Eq,
    pub comp: Compressor,
}

impl Stage {
    pub fn active(&self) -> bool {
        self.tape.active() || self.eq.active() || self.comp.on
    }

    fn key(&self) -> u64 {
        let post = Post { comp: self.comp, ..Default::default() };
        self.eq.sound_key() ^ self.tape.sound_key().rotate_left(17) ^ post.key().rotate_left(31)
    }
}

/// The part of the strip after the EQ.
#[derive(Debug, Clone, Default)]
pub struct Post {
    pub comp: Compressor,
    /// The send (linear) and the song's reverb.
    pub send: Option<(f32, Reverb)>,
    /// How wide the track is made, 0 to 1 (before the send).
    pub spread: f32,
    /// The track's echo and the song's tempo (before the spread).
    /// The send changing through the audio (a reverb swell): (frame of the audio, gain on
    /// top of the send) in frame order, a straight line in dB between them. Empty: steady.
    pub swell: Vec<(u64, f32)>,
    pub echo: Option<(Echo, f64)>,
    /// The de-esser (after the compressor, before the echo).
    pub deess: Option<DeEss>,
    /// The gate (before the compressor).
    pub gate: Option<Gate>,
}

/// A gate's state: the track's level, held a moment so the gaps between a word's sounds do
/// not close it, and how far it is turned down now.
#[derive(Debug, Clone, Default)]
pub struct Gater {
    level: f32,
    down_db: f32,
}

impl Gater {
    pub fn clear(&mut self) {
        *self = Gater::default();
    }

    /// In place; `r` for a second channel. Realtime-safe.
    pub fn run(&mut self, p: &Gate, sample_rate: u32, l: &mut [f32], mut r: Option<&mut [f32]>) {
        let sr = sample_rate.max(8_000) as f32;
        let coef = |ms: f32| 1.0 - (-1.0 / (ms * 0.001 * sr)).exp();
        let (fall, open, close) = (coef(60.0), coef(1.5), coef(120.0));
        for i in 0..l.len() {
            let peak = l[i].abs().max(r.as_ref().map_or(0.0, |r| r[i].abs()));
            self.level = if peak > self.level { peak } else { self.level + fall * (peak - self.level) };
            let under = p.threshold_db - 20.0 * self.level.max(1e-6).log10();
            let want = under.clamp(0.0, p.range_db);
            self.down_db += if want < self.down_db { open } else { close } * (want - self.down_db);
            let g = 10f32.powf(-self.down_db / 20.0);
            l[i] *= g;
            if let Some(r) = r.as_mut() {
                r[i] *= g;
            }
        }
    }
}

/// A de-esser's state. The sound is split in two at the de-esser's frequency (the two
/// halves add up to the sound exactly); the top is turned down while it is most of the
/// sound, which is what an "s" is and a sung vowel is not.
#[derive(Debug, Clone, Default)]
pub struct DeEsser {
    low: [[f32; 2]; 2],
    top: f32,
    all: f32,
    down_db: f32,
}

impl DeEsser {
    pub fn clear(&mut self) {
        *self = DeEsser::default();
    }

    /// In place; `r` for a second channel. Realtime-safe.
    pub fn run(&mut self, p: &DeEss, sample_rate: u32, l: &mut [f32], mut r: Option<&mut [f32]>) {
        let sr = sample_rate.max(8_000) as f32;
        let a = 1.0 - (-std::f32::consts::TAU * p.freq_hz / sr).exp();
        let coef = |ms: f32| 1.0 - (-1.0 / (ms * 0.001 * sr)).exp();
        let (rise, fall, quick, slow) = (coef(0.5), coef(30.0), coef(2.0), coef(50.0));
        for i in 0..l.len() {
            let x = [l[i], r.as_ref().map_or(l[i], |r| r[i])];
            let mut top = [0.0f32; 2];
            for c in 0..2 {
                self.low[c][0] += a * (x[c] - self.low[c][0]);
                self.low[c][1] += a * (self.low[c][0] - self.low[c][1]);
                top[c] = x[c] - self.low[c][1];
            }
            let (t, m) = (((top[0] + top[1]) * 0.5).abs(), ((x[0] + x[1]) * 0.5).abs());
            self.top += if t > self.top { rise } else { fall } * (t - self.top);
            self.all += if m > self.all { rise } else { fall } * (m - self.all);
            // How much of the sound is its top, dB: an "s" is near 0, a vowel far under.
            let share = if self.top > 1e-4 { 20.0 * (self.top / self.all.max(1e-6)).log10() } else { -60.0 };
            let k = ((share + 9.0) / 6.0).clamp(0.0, 1.0);
            let want = p.amount_db * k * k * (3.0 - 2.0 * k);
            self.down_db += if want > self.down_db { quick } else { slow } * (want - self.down_db);
            let g = 10f32.powf(-self.down_db / 20.0);
            l[i] = self.low[0][1] + top[0] * g;
            if let Some(r) = r.as_mut() {
                r[i] = self.low[1][1] + top[1] * g;
            }
        }
    }
}

/// An echo as the delay line takes it.
pub fn echo_params(e: &Echo, bpm: f64, sample_rate: u32) -> DelayParams {
    let e = e.clamped();
    DelayParams {
        on: true,
        samples: (e.beats * 60.0 / bpm.max(20.0) * sample_rate as f64) as f32,
        feedback: e.feedback,
        mix: 10f32.powf(e.level_db / 20.0),
        tone: aquafire_studio_devices::dsp::Coefs::lowpass(sample_rate as f32, e.high_cut_hz, 0.707),
        stereo: e.stereo,
    }
}

/// Makes a track wider: its sides are turned up, and its middle above the bass is put on the
/// two sides a moment later with opposite signs, so a mono sound gets width too. Left plus
/// right is the same as before.
pub struct Spread {
    buf: Vec<f32>,
    w: usize,
    low: f32,
    a: f32,
}

impl Spread {
    pub fn new(sample_rate: u32) -> Spread {
        let sr = sample_rate.max(8_000) as f32;
        Spread { buf: vec![0.0; (sr * 0.013) as usize], w: 0, low: 0.0, a: 1.0 - (-std::f32::consts::TAU * 250.0 / sr).exp() }
    }

    /// In place; `amount` 0 to 1. Realtime-safe.
    pub fn run(&mut self, amount: f32, l: &mut [f32], r: &mut [f32]) {
        let (side, k) = (1.0 + amount, 0.6 * amount);
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            let (m, s) = ((*a + *b) * 0.5, (*a - *b) * 0.5);
            self.low += self.a * (m - self.low);
            let d = self.buf[self.w];
            self.buf[self.w] = m - self.low;
            self.w = (self.w + 1) % self.buf.len();
            let s = s * side + k * d;
            *a = m + s;
            *b = m - s;
        }
    }
}

impl Post {
    pub fn of(song: &Song, t: &Track) -> Post {
        Post { comp: t.strip.comp, send: t.strip.send_db.map(|db| (10f32.powf(db / 20.0), song.reverb.clamped())), spread: t.strip.spread.clamp(0.0, 1.0), echo: t.strip.echo.map(|e| (e.clamped(), song.bpm)), swell: Vec::new(), deess: t.strip.deess.map(DeEss::clamped), gate: t.strip.gate.map(Gate::clamped) }
    }

    pub fn active(&self) -> bool {
        self.comp.on || self.send.is_some() || self.spread > 0.0 || self.echo.is_some() || self.deess.is_some() || self.gate.is_some()
    }

    fn key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        if self.comp.on {
            let c = self.comp.clamped();
            for v in [c.threshold_db, c.ratio, c.attack_ms, c.release_ms, c.makeup_db] {
                v.to_bits().hash(&mut h);
            }
        }
        if let Some((g, r)) = &self.send {
            (g.to_bits(), r.sound_key()).hash(&mut h);
            for (at, g) in &self.swell {
                (at, g.to_bits()).hash(&mut h);
            }
        }
        if self.spread > 0.0 {
            ("spread", self.spread.to_bits()).hash(&mut h);
        }
        if let Some((e, bpm)) = &self.echo {
            ("echo", e.beats.to_bits(), e.feedback.to_bits(), e.level_db.to_bits(), e.high_cut_hz.to_bits(), bpm.to_bits(), e.stereo).hash(&mut h);
        }
        if let Some(g) = &self.gate {
            ("gate", g.threshold_db.to_bits(), g.range_db.to_bits()).hash(&mut h);
        }
        if let Some(d) = &self.deess {
            ("deess", d.freq_hz.to_bits(), d.amount_db.to_bits()).hash(&mut h);
        }
        if self.active() { h.finish() | 1 } else { 0 }
    }

    /// Compresses `channels`, spreads them and adds the reverb. One channel with a spread
    /// or a send becomes two.
    pub fn run(&self, sample_rate: u32, channels: &mut Vec<Vec<f32>>) {
        if channels.is_empty() {
            return;
        }
        if let Some(g) = &self.gate {
            let (a, b) = channels.split_at_mut(1);
            Gater::default().run(g, sample_rate, &mut a[0], b.first_mut().map(|r| r.as_mut_slice()));
        }
        if self.comp.on {
            crate::master::compress(&self.comp, sample_rate, channels);
        }
        if let Some(d) = &self.deess {
            let (a, b) = channels.split_at_mut(1);
            DeEsser::default().run(d, sample_rate, &mut a[0], b.first_mut().map(|r| r.as_mut_slice()));
        }
        if let Some((e, bpm)) = &self.echo {
            let p = echo_params(e, *bpm, sample_rate);
            let mut line = Delay::new(sample_rate as f32);
            let dry: Vec<f32> = match channels.as_slice() {
                [m] => m.clone(),
                [l, r, ..] => l.iter().zip(r).map(|(a, b)| (a + b) * 0.5).collect(),
                [] => Vec::new(),
            };
            // A stereo echo needs two sides to go between.
            if channels.len() == 1 && e.stereo {
                channels.push(channels[0].clone());
            }
            if channels.len() == 1 {
                let mut other = vec![0.0; dry.len()];
                line.process(&p, &dry, &mut channels[0], &mut other);
            } else {
                let (a, b) = channels.split_at_mut(1);
                line.process(&p, &dry, &mut a[0], &mut b[0]);
            }
        }
        if self.spread > 0.0 {
            if channels.len() == 1 {
                channels.push(channels[0].clone());
            }
            let (a, b) = channels.split_at_mut(1);
            Spread::new(sample_rate).run(self.spread, &mut a[0], &mut b[0]);
        }
        if let Some((send, r)) = &self.send {
            let gain = send * 10f32.powf(r.level_db / 20.0);
            let mut verb = aquafire_studio_plugins::drummix::SendReverb::new(sample_rate as f32, r.kind.index(), r.decay_s, r.predelay_ms, r.tone, gain);
            if channels.len() == 1 {
                channels.push(channels[0].clone());
            }
            let (a, b) = channels.split_at_mut(1);
            // The swell turns up what goes into the reverb, so a tail already ringing is
            // left to ring.
            let line = crate::render::Rides(std::sync::Arc::new(self.swell.clone()));
            let mut g = 1.0f32;
            for (i, (l, r)) in a[0].iter_mut().zip(b[0].iter_mut()).enumerate() {
                if !self.swell.is_empty() && i % 64 == 0 {
                    g = line.at(i as u64);
                }
                let (wl, wr) = verb.run((*l + *r) * 0.5 * g);
                *l += wl;
                *r += wr;
            }
        }
    }
}

impl Chain {
    /// The strip of track `owner`; `None` when it does nothing.
    pub fn of(song: &Song, owner: usize) -> Option<Chain> {
        let t = song.tracks.get(owner)?;
        let group = song.stack_of(t).map(|s| Stage { tape: s.tape.clone(), eq: s.eq.clone(), comp: s.comp }).filter(|s| s.active());
        let c = Chain { group, tape: t.tape.clone(), eq: t.eq.clone(), post: Post::of(song, t) };
        (c.group.is_some() || c.tape.active() || c.eq.active() || c.post.active()).then_some(c)
    }

    /// A number that changes whenever what the strip does to a track does.
    pub fn key(&self) -> u64 {
        let own = self.eq.sound_key() ^ self.tape.sound_key().rotate_left(17) ^ self.post.key().rotate_left(31);
        match &self.group {
            Some(g) => own ^ g.key().rotate_left(7).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
            None => own,
        }
    }
}

fn tape_eq(tape: &Tape, eq: &Eq, sample_rate: u32, channels: &mut [Vec<f32>]) {
    if tape.active() && !channels.is_empty() {
        // One machine for both sides, so its wow and flutter move them together.
        let mut right = if channels.len() > 1 { std::mem::take(&mut channels[1]) } else { channels[0].clone() };
        if let Err(e) = crate::tape::run(tape, sample_rate, &mut channels[0], &mut right) {
            log::warn!("tape: {e}");
        }
        if channels.len() > 1 {
            channels[1] = right;
        }
    }
    if eq.active() {
        let coefs = dsp::eq_coefs(eq, sample_rate as f32);
        std::thread::scope(|s| {
            for c in channels.iter_mut() {
                let coefs = &coefs;
                s.spawn(move || dsp::eq_run(coefs, c));
            }
        });
    }
}

/// `audio` through the strip `c`: the group's tape, EQ and compressor, then the track's own,
/// then its reverb.
pub fn run(audio: &Audio, c: &Chain) -> Audio {
    let mut channels = audio.channels.clone();
    if let Some(g) = &c.group {
        tape_eq(&g.tape, &g.eq, audio.sample_rate, &mut channels);
        if g.comp.on && !channels.is_empty() {
            crate::master::compress(&g.comp, audio.sample_rate, &mut channels);
        }
    }
    tape_eq(&c.tape, &c.eq, audio.sample_rate, &mut channels);
    c.post.run(audio.sample_rate, &mut channels);
    Audio { sample_rate: audio.sample_rate, channels }
}

/// A track's send rides as its audio meets them: each point's place in the song as a frame
/// of the audio `t` plays there (the clip over it, or the nearest), with the gain it adds.
pub fn swell(song: &Song, t: &RenderTrack) -> Vec<(u64, f32)> {
    let Some(track) = song.tracks.get(t.owner) else { return Vec::new() };
    if track.strip.send_rides.is_empty() || track.strip.send_db.is_none() || t.clips.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<(u64, f32)> = track
        .strip
        .send_rides
        .iter()
        .map(|r| {
            let at = (r.t_s.max(0.0) * song.sample_rate as f64).round() as u64;
            let c = t.clips.iter().min_by_key(|c| if at < c.start { c.start - at } else { at.saturating_sub(c.start + c.len) }).unwrap();
            (c.src + at.clamp(c.start, c.start + c.len) - c.start, r.db)
        })
        .collect();
    out.sort_by_key(|p| p.0);
    out
}

impl EqCache {
    /// Swaps each track's audio for its EQ'd copy. `wait` makes missing copies now (a bounce);
    /// otherwise they are made in the background and [`EqCache::poll`] says when to call this
    /// again. `gc` forgets copies of audio that is no longer among `tracks`. Returns the
    /// tracks (by index) left playing something other than their strip as it is now.
    pub fn apply(&mut self, song: &Song, tracks: &mut [RenderTrack], wait: bool, gc: bool) -> Vec<usize> {
        let mut behind = Vec::new();
        for e in self.map.values_mut() {
            e.seen = false;
        }
        if wait {
            // Every copy that is missing, made side by side (a few at a time) instead of one
            // after another: a bounce right after opening a song has them all to make.
            let mut jobs: Vec<(usize, u64, Arc<Audio>, Chain)> = Vec::new();
            for t in tracks.iter() {
                let Some(mut chain) = Chain::of(song, t.owner) else { continue };
                chain.post.swell = swell(song, t);
                let ptr = Arc::as_ptr(&t.audio) as usize;
                let key = chain.key();
                // A track already swapped for its copy is found by the audio it came from.
                let src = self.map.get(&ptr).map(|e| e.src.clone()).unwrap_or_else(|| t.audio.clone());
                let have = self.map.get(&ptr).and_then(|e| e.out.as_ref()).is_some_and(|(k, _)| *k == key);
                if !have && !jobs.iter().any(|j| j.0 == ptr) {
                    jobs.push((ptr, key, src, chain));
                }
            }
            for batch in jobs.chunks(8) {
                let made: Vec<Audio> = std::thread::scope(|s| {
                    let hs: Vec<_> = batch.iter().map(|(_, _, src, chain)| s.spawn(move || run(src, chain))).collect();
                    hs.into_iter().map(|h| h.join().expect("track strip")).collect()
                });
                for ((ptr, key, src, _), audio) in batch.iter().zip(made) {
                    let e = self.map.entry(*ptr).or_insert_with(|| Entry { src: src.clone(), out: None, running: None, want: None, seen: true });
                    e.out = Some((*key, Arc::new(audio)));
                }
            }
        }
        for (i, t) in tracks.iter_mut().enumerate() {
            let Some(mut chain) = Chain::of(song, t.owner) else { continue };
            chain.post.swell = swell(song, t);
            let ptr = Arc::as_ptr(&t.audio) as usize;
            let key = chain.key();
            let e = self.map.entry(ptr).or_insert_with(|| Entry { src: t.audio.clone(), out: None, running: None, want: None, seen: true });
            e.seen = true;
            if let Some((k, a)) = &e.out
                && *k == key
            {
                t.audio = a.clone();
                e.want = None;
                continue;
            }
            if wait {
                let a = Arc::new(run(&e.src, &chain));
                e.out = Some((key, a.clone()));
                t.audio = a;
                continue;
            }
            behind.push(i);
            let now = Instant::now();
            let since = match e.want {
                Some((k, at)) if k == key => at,
                _ => {
                    e.want = Some((key, now));
                    now
                }
            };
            if e.running.is_none() {
                let ready = since + SETTLE;
                if e.out.is_none() || now >= ready {
                    e.running = Some(key);
                    let (src, tx) = (e.src.clone(), self.tx.clone());
                    std::thread::spawn(move || {
                        let _ = tx.send((ptr, key, run(&src, &chain)));
                    });
                } else {
                    self.due = Some(self.due.map_or(ready, |d| d.min(ready)));
                }
            }
            if let Some((_, a)) = &e.out {
                t.audio = a.clone();
            }
        }
        if gc {
            self.map.retain(|_, e| e.seen || e.running.is_some());
        }
        behind
    }

    /// Takes in the copies that were finished. True if there were any, or if one that was
    /// waiting for its settings to rest can be started: [`EqCache::apply`] is due again.
    pub fn poll(&mut self) -> bool {
        let mut any = false;
        if self.due.is_some_and(|d| Instant::now() >= d) {
            self.due = None;
            any = true;
        }
        while let Ok((ptr, key, audio)) = self.rx.try_recv() {
            if let Some(e) = self.map.get_mut(&ptr) {
                e.out = Some((key, Arc::new(audio)));
                e.running = None;
                any = true;
            }
        }
        any
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize) -> Vec<f32> {
        let mut x = 22_222u32;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 8) as f32 / (1u32 << 23) as f32 - 1.0
            })
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn a_gate_turns_down_what_is_quiet_and_leaves_the_singing() {
        let sr = 48_000;
        let tone = |amp: f32| -> Vec<f32> { (0..24_000).map(|i| (std::f32::consts::TAU * 300.0 * i as f32 / sr as f32).sin() * amp).collect() };
        let level = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        let post = Post { gate: Some(Gate { threshold_db: -40.0, range_db: 12.0 }), ..Default::default() };
        assert!(post.active() && post.key() != Post::default().key());
        // Over the threshold: as it was. 6 dB under: 6 dB down. Far under: the range, no more.
        for (amp, down) in [(0.1, 0.0), (0.005, 6.0), (0.0005, 12.0)] {
            let mut x = vec![tone(amp)];
            post.run(sr, &mut x);
            let got = -20.0 * (level(&x[0][12_000..]) / level(&tone(amp)[12_000..])).log10();
            assert!((got - down).abs() < 1.0, "{amp}: {got}");
        }
    }

    #[test]
    fn a_de_esser_turns_down_an_s_and_leaves_a_vowel() {
        let sr = 48_000;
        let tone = |hz: f32, n: usize| -> Vec<f32> { (0..n).map(|i| (std::f32::consts::TAU * hz * i as f32 / sr as f32).sin() * 0.3).collect() };
        let level = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        let post = Post { deess: Some(DeEss { freq_hz: 6000.0, amount_db: 10.0 }), ..Default::default() };
        assert!(post.active() && post.key() != Post::default().key());
        // A vowel (low) goes through as it was; an "s" (high) comes out about 10 dB down.
        let mut vowel = vec![tone(300.0, 24_000)];
        post.run(sr, &mut vowel);
        assert!((level(&vowel[0][12_000..]) / level(&tone(300.0, 12_000)) - 1.0).abs() < 0.02);
        let mut ess = vec![tone(9000.0, 24_000), tone(9000.0, 24_000)];
        post.run(sr, &mut ess);
        let down = 20.0 * (level(&ess[0][12_000..]) / level(&tone(9000.0, 12_000))).log10();
        assert!((-10.5..-6.0).contains(&down) && ess[0] == ess[1], "{down}");
        // A vowel with an "s" far under it is a vowel still.
        let mut both = vec![tone(300.0, 24_000).iter().zip(tone(9000.0, 24_000)).map(|(a, b)| a + b * 0.05).collect::<Vec<f32>>()];
        let before = both[0].clone();
        post.run(sr, &mut both);
        assert!(both[0][12_000..].iter().zip(&before[12_000..]).all(|(a, b)| (a - b).abs() < 2e-3));
    }

    #[test]
    fn a_swell_turns_the_reverb_up_where_it_is_and_nowhere_else() {
        // A steady tone with a send; the swell adds 12 dB over the second half.
        let tone: Vec<f32> = (0..96_000).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let wet = |swell: Vec<(u64, f32)>| {
            let post = Post { send: Some((0.5, Reverb::default().clamped())), swell, ..Default::default() };
            let mut ch = vec![tone.clone()];
            post.run(48_000, &mut ch);
            let rms = |a: usize, b: usize| (ch[0][a..b].iter().zip(&tone[a..b]).map(|(y, x)| (y - x) * (y - x)).sum::<f32>() / (b - a) as f32).sqrt();
            (rms(24_000, 40_000), rms(80_000, 96_000), post.key())
        };
        let (flat, up) = (wet(Vec::new()), wet(vec![(48_000, 0.0), (72_000, 12.0)]));
        assert!((up.0 / flat.0 - 1.0).abs() < 0.01, "before the swell {} {}", up.0, flat.0);
        assert!(up.1 / flat.1 > 3.0 && up.1 / flat.1 < 4.5, "after it {} {}", up.1, flat.1);
        assert_ne!(up.2, flat.2);
    }

    #[test]
    fn an_echo_repeats_a_track_in_time_with_the_song() {
        // One click; an eighth at 120 BPM is a quarter of a second.
        let mut ch = vec![vec![0.0f32; 48_000]];
        ch[0][0] = 1.0;
        let echo = Echo { beats: 0.5, feedback: 0.5, level_db: -6.0, high_cut_hz: 16_000.0, stereo: false };
        let post = Post { echo: Some((echo, 120.0)), ..Default::default() };
        assert!(post.active() && post.key() != 0);
        post.run(48_000, &mut ch);
        assert_eq!(ch.len(), 1, "a mono track stays mono");
        let peak = |at: usize| ch[0][at - 40..at + 40].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert_eq!(ch[0][0], 1.0);
        assert!((peak(12_000) - 0.5).abs() < 0.08, "first repeat {}", peak(12_000));
        // The second went through the line's filter, which rounds a click off.
        assert!(peak(24_000) > 0.1 && peak(24_000) < 0.3, "second repeat {}", peak(24_000));
        assert!(peak(6_000) < 0.01 && peak(18_000) < 0.01);
        assert_ne!(post.key(), Post { echo: Some((Echo { beats: 0.75, ..echo }, 120.0)), ..Default::default() }.key());
        // A stereo echo: the track becomes two channels, the first repeat mostly on the
        // left, the second mostly on the right.
        let wide = Post { echo: Some((Echo { stereo: true, ..echo }, 120.0)), ..Default::default() };
        assert_ne!(wide.key(), post.key());
        let mut ch = vec![vec![0.0f32; 48_000]];
        ch[0][0] = 1.0;
        wide.run(48_000, &mut ch);
        assert_eq!(ch.len(), 2);
        let peak = |c: usize, at: usize| ch[c][at - 40..at + 40].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((peak(0, 12_000) - 0.5).abs() < 0.08 && peak(1, 12_000) < 0.15, "first {} {}", peak(0, 12_000), peak(1, 12_000));
        assert!(peak(1, 24_000) > 3.0 * peak(0, 24_000) && peak(1, 24_000) > 0.1, "second {} {}", peak(0, 24_000), peak(1, 24_000));
    }

    #[test]
    fn a_spread_widens_a_mono_sound_and_adds_up_to_it_in_mono() {
        let mono: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.13).sin() * 0.5 + (i as f32 * 0.011).sin() * 0.3).collect();
        let (mut l, mut r) = (mono.clone(), mono.clone());
        Spread::new(48_000).run(1.0, &mut l, &mut r);
        let side: f32 = l.iter().zip(&r).map(|(a, b)| (a - b).abs()).sum();
        assert!(side > 100.0, "the sides differ: {side}");
        assert!(l.iter().zip(&r).zip(&mono).all(|((a, b), m)| ((a + b) * 0.5 - m).abs() < 1e-5), "left plus right is the sound as it was");
        // In the strip: one channel becomes two, and no spread leaves it alone.
        let mut ch = vec![mono.clone()];
        Post { comp: Compressor::default(), send: None, spread: 0.5, echo: None, deess: None, gate: None, swell: Vec::new() }.run(48_000, &mut ch);
        assert_eq!(ch.len(), 2);
        assert!(!Post { comp: Compressor::default(), send: None, spread: 0.0, echo: None, deess: None, gate: None, swell: Vec::new() }.active());
    }

    #[test]
    fn a_send_adds_a_stereo_reverb_under_the_track_and_a_tail_after_it() {
        let sr = 48_000usize;
        for kind in aquafire_studio_model::ReverbKind::ALL {
            let (decay_s, predelay_ms) = kind.defaults();
            let mut dry = noise(sr * 2).iter().map(|v| v * 0.25).collect::<Vec<_>>();
            dry.extend(vec![0.0; sr]);
            let post = Post { comp: Compressor::default(), spread: 0.0, echo: None, deess: None, gate: None, swell: Vec::new(), send: Some((1.0, Reverb { kind, decay_s, predelay_ms, ..Default::default() })) };
            let mut ch = vec![dry.clone()];
            post.run(sr as u32, &mut ch);
            assert_eq!(ch.len(), 2, "the reverb is stereo");
            let wet: Vec<f32> = ch[0].iter().zip(&dry).map(|(a, b)| a - b).collect();
            let under = 20.0 * (rms(&wet[sr..sr * 2]) / rms(&dry[sr..sr * 2])).log10();
            eprintln!("{kind:?}: reverb {under:.1} dB under the track");
            assert!((-9.0..-4.0).contains(&under), "{kind:?}: {under}");
            assert!(ch[0][sr..sr * 2].iter().zip(&ch[1][sr..sr * 2]).any(|(a, b)| (a - b).abs() > 1e-3), "the sides differ");
            if kind != aquafire_studio_model::ReverbKind::Gated {
                assert!(rms(&ch[0][sr * 2 + 2400..sr * 2 + 9600]) > 1e-4, "{kind:?} rings on after the track stops");
            }
        }
        // No send: the track is left alone.
        let mut ch = vec![noise(1000)];
        Post::default().run(48_000, &mut ch);
        assert_eq!(ch, vec![noise(1000)]);
    }

    #[test]
    fn the_compressor_turns_loud_parts_down_and_leaves_quiet_ones() {
        let tone = |a: f32| (0..48_000).map(|i| (i as f32 * 0.06).sin() * a).collect::<Vec<f32>>();
        let post = Post { comp: Compressor { on: true, threshold_db: -20.0, ratio: 4.0, ..Default::default() }, send: None, spread: 0.0, echo: None, deess: None, gate: None, swell: Vec::new() };
        let (mut loud, mut quiet) = (vec![tone(0.5)], vec![tone(0.02), tone(0.02)]);
        post.run(48_000, &mut loud);
        post.run(48_000, &mut quiet);
        // −6 dB in is 14 dB over: 4:1 leaves 3.5, so up to 10.5 dB comes off (a little less: it lets go between a wave's peaks).
        let down = 20.0 * (rms(&loud[0][24_000..]) / rms(&tone(0.5)[24_000..])).log10();
        assert!((-10.5..-8.0).contains(&down), "{down}");
        assert_eq!(quiet, vec![tone(0.02), tone(0.02)]);
        assert_ne!(Chain { post: post.clone(), ..Default::default() }.key(), Chain::default().key());
    }
}

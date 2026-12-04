//! MIDI tracks' instruments while the song plays.
//!
//! Each MIDI track has a [`Player`]. Its instrument (a DrumGizmo kit) loads on a thread of
//! its own and is then handed to the audio thread through `slot`, which the audio thread
//! only ever `try_lock`s: a block where the UI side holds it plays that track silent rather
//! than wait. Hits from the screen's pads come in through `pads`, a lock-free queue.
//! An instrument is never dropped on the audio thread: [`Player::retire`] takes it out first.

use aquafire_studio_plugins::{Event, Instrument};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

/// The most MIDI events one block takes (more are dropped).
pub const MAX_EVENTS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Loading,
    Ready,
    Failed,
}

pub struct Live {
    pub inst: Box<dyn Instrument>,
    pub events: Vec<Event>,
    pub l: Vec<f32>,
    pub r: Vec<f32>,
    pub pads: rtrb::Consumer<[u8; 3]>,
    /// A keyboard's controls moved from the screen: (index into its knobs, value).
    pub tweaks: rtrb::Consumer<(u16, f32)>,
    /// The part's keys that are down (a keyboard track), and the song frame expected next:
    /// when the song stops or jumps, they are let go.
    pub held: [u64; 2],
    pub next: u64,
}

/// What a keyboard track plays: the synth, its sound and the controls set on top.
#[derive(Debug, Clone, PartialEq)]
pub struct KeysSpec {
    pub synth: aquafire_studio_model::KeysSynth,
    pub sound: String,
    pub set: std::collections::BTreeMap<String, f32>,
}

impl KeysSpec {
    pub fn of(i: &aquafire_studio_model::Instrument) -> Option<KeysSpec> {
        match i {
            aquafire_studio_model::Instrument::Keys { synth, sound, set } => Some(KeysSpec { synth: *synth, sound: sound.clone(), set: set.clone() }),
            _ => None,
        }
    }

    /// What needs a new instrument when it changes: the synth, and its sound where a sound is
    /// a whole patch (the organ's and Vitrum's sounds are only their controls).
    pub fn identity(&self) -> (aquafire_studio_model::KeysSynth, String) {
        (self.synth, if matches!(self.synth, aquafire_studio_model::KeysSynth::Organ | aquafire_studio_model::KeysSynth::Vitrum) { String::new() } else { self.sound.clone() })
    }
}

pub struct Player {
    /// The plugin's own window, if open. First, so it closes before the instrument drops.
    window: Mutex<Option<aquafire_studio_plugins::PluginWindow>>,
    pub kit: PathBuf,
    /// A keyboard track's synth and patch ([`KeysSpec::identity`]); `kit` is empty then.
    pub keys: Option<(aquafire_studio_model::KeysSynth, String)>,
    /// A keyboard's controls as last sent to it, and the way to send more.
    tweaks: Mutex<(Vec<f32>, Option<rtrb::Producer<(u16, f32)>>)>,
    /// The block length it was loaded for. DrumGizmo stalls (reallocating) when run with
    /// another, so the audio thread skips it then, and the engine loads a new one.
    pub block: usize,
    pub slot: Mutex<Option<Live>>,
    pads: Mutex<rtrb::Producer<[u8; 3]>>,
    status: AtomicU8,
    error: Mutex<String>,
    /// Song frames of the last hits the audio thread played, by note, for lighting the pads.
    lit: [std::sync::atomic::AtomicU64; 128],
    /// The musician's level and EQ per drum, and the loaded kit's control that plays them.
    mix: Mutex<(Mix, Option<Arc<aquafire_studio_plugins::drummix::Control>>)>,
}

/// The musician's level and EQ per drum and the kit's reverb.
pub type Mix = aquafire_studio_plugins::drummix::Settings;

/// The kit mix settings a song's drum track asks for.
pub fn mix_of(m: &aquafire_studio_model::KitMix) -> Mix {
    Mix { parts: m.values(), reverb: m.reverb.values(), shape: m.shape.map(|s| s.values()), mics: m.mic_values(), bus: m.bus.values() }
}

impl std::fmt::Debug for Player {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Player").field("kit", &self.kit).field("status", &self.status()).finish()
    }
}

impl Player {
    /// Starts loading `kit` for blocks of `block` frames; it plays once loaded.
    pub fn load(kit: &Path, sample_rate: u32, block: usize) -> Arc<Player> {
        let (tx, rx) = rtrb::RingBuffer::new(256);
        let (_, tweaks) = rtrb::RingBuffer::new(1);
        let p = Arc::new(Player {
            window: Mutex::new(None),
            kit: kit.to_path_buf(),
            keys: None,
            tweaks: Mutex::new((Vec::new(), None)),
            block,
            slot: Mutex::new(None),
            pads: Mutex::new(tx),
            status: AtomicU8::new(Status::Loading as u8),
            error: Mutex::new(String::new()),
            lit: std::array::from_fn(|_| std::sync::atomic::AtomicU64::new(0)),
            mix: Mutex::new((Mix::default(), None)),
        });
        let me = p.clone();
        let kit = kit.to_path_buf();
        let spawned = std::thread::Builder::new().name("kit-loader".into()).spawn(move || match aquafire_studio_plugins::open_kit(&kit, sample_rate, block, false) {
            Ok(inst) => {
                if let (Ok(mut m), Some(c)) = (me.mix.lock(), inst.mix_control()) {
                    c.set_all(m.0);
                    m.1 = Some(c);
                }
                let live = Live { inst, events: Vec::with_capacity(MAX_EVENTS), l: vec![0.0; aquafire_studio_plugins::drumgizmo::MAX_BLOCK], r: vec![0.0; aquafire_studio_plugins::drumgizmo::MAX_BLOCK], pads: rx, tweaks, held: [0; 2], next: 0 };
                *me.slot.lock().unwrap() = Some(live);
                me.status.store(Status::Ready as u8, Ordering::Release);
            }
            Err(e) => {
                log::warn!("kit {}: {e}", kit.display());
                *me.error.lock().unwrap() = e;
                me.status.store(Status::Failed as u8, Ordering::Release);
            }
        });
        if spawned.is_err() {
            p.status.store(Status::Failed as u8, Ordering::Release);
        }
        p
    }

    /// Starts loading a keyboard synth with its sound; it plays once loaded.
    pub fn load_keys(spec: &KeysSpec, sample_rate: u32, block: usize) -> Arc<Player> {
        let (tx, rx) = rtrb::RingBuffer::new(256);
        let (ttx, trx) = rtrb::RingBuffer::new(1024);
        let applied = aquafire_studio_plugins::keys::values(spec.synth, &spec.sound, &spec.set).unwrap_or_default();
        let p = Arc::new(Player {
            window: Mutex::new(None),
            kit: PathBuf::new(),
            keys: Some(spec.identity()),
            tweaks: Mutex::new((applied, Some(ttx))),
            block,
            slot: Mutex::new(None),
            pads: Mutex::new(tx),
            status: AtomicU8::new(Status::Loading as u8),
            error: Mutex::new(String::new()),
            lit: std::array::from_fn(|_| std::sync::atomic::AtomicU64::new(0)),
            mix: Mutex::new((Mix::default(), None)),
        });
        let me = p.clone();
        let spec = spec.clone();
        let spawned = std::thread::Builder::new().name("keys-loader".into()).spawn(move || match aquafire_studio_plugins::keys::open(spec.synth, &spec.sound, &spec.set, sample_rate, false) {
            Ok(inst) => {
                let live = Live { inst, events: Vec::with_capacity(MAX_EVENTS), l: vec![0.0; aquafire_studio_plugins::drumgizmo::MAX_BLOCK], r: vec![0.0; aquafire_studio_plugins::drumgizmo::MAX_BLOCK], pads: rx, tweaks: trx, held: [0; 2], next: 0 };
                *me.slot.lock().unwrap() = Some(live);
                me.status.store(Status::Ready as u8, Ordering::Release);
            }
            Err(e) => {
                log::warn!("{}: {e}", spec.synth.label());
                *me.error.lock().unwrap() = e;
                me.status.store(Status::Failed as u8, Ordering::Release);
            }
        });
        if spawned.is_err() {
            p.status.store(Status::Failed as u8, Ordering::Release);
        }
        p
    }

    /// A keyboard's sound and controls as the song has them now: what changed since the last
    /// call is sent to the synth and heard on the next block.
    pub fn set_keys(&self, spec: &KeysSpec) {
        let Ok(want) = aquafire_studio_plugins::keys::values(spec.synth, &spec.sound, &spec.set) else { return };
        let Ok(mut t) = self.tweaks.lock() else { return };
        let (have, tx) = &mut *t;
        let Some(tx) = tx else { return };
        if have.len() != want.len() {
            *have = vec![f32::NAN; want.len()];
        }
        for (i, (h, w)) in have.iter_mut().zip(&want).enumerate() {
            if *h != *w && tx.push((i as u16, *w)).is_ok() {
                *h = *w;
            }
        }
    }

    /// A key down (velocity 1–127) or up (0) on a keyboard track, now.
    pub fn key(&self, key: u8, vel: u8) {
        if let Ok(mut q) = self.pads.lock() {
            let _ = q.push(aquafire_studio_plugins::Event::key(0, key, vel).data);
        }
    }

    /// Plays a key for `ms` on a keyboard track.
    pub fn tap(self: &Arc<Self>, key: u8, vel: u8, ms: u64) {
        self.key(key, vel.clamp(1, 127));
        let me = self.clone();
        let _ = std::thread::Builder::new().name("key-up".into()).spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms.clamp(20, 20_000)));
            me.key(key, 0);
        });
    }

    /// The musician's level and EQ per drum: heard on the next block.
    pub fn set_mix(&self, v: Mix) {
        if let Ok(mut m) = self.mix.lock() {
            m.0 = v;
            if let Some(c) = &m.1 {
                c.set_all(v);
            }
        }
    }

    pub fn status(&self) -> Status {
        match self.status.load(Ordering::Acquire) {
            0 => Status::Loading,
            1 => Status::Ready,
            _ => Status::Failed,
        }
    }

    pub fn error(&self) -> String {
        self.error.lock().map(|e| e.clone()).unwrap_or_default()
    }

    /// Plays a note now (a pad on the screen). Velocity 1–127.
    pub fn hit(&self, key: u8, vel: u8) {
        if self.keys.is_some() {
            return self.key(key, vel.clamp(1, 127));
        }
        if let Ok(mut q) = self.pads.lock() {
            let _ = q.push([0x99, key & 0x7f, vel.clamp(1, 127)]);
        }
    }

    /// Notes the audio thread played `key` (for the pads' light). `now` counts up forever.
    pub(crate) fn mark(&self, key: u8, now: u64) {
        self.lit[(key & 0x7f) as usize].store(now, Ordering::Relaxed);
    }

    /// When `key` last played, in [`crate::render::Transport::clock`] frames (0 = never).
    pub fn last_hit(&self, key: u8) -> u64 {
        self.lit[(key & 0x7f) as usize].load(Ordering::Relaxed)
    }

    /// Opens the plugin's own window (DrumGizmo's), once the kit is loaded.
    pub fn open_window(&self) -> Result<(), String> {
        let mut w = self.window.lock().map_err(|_| "window lock")?;
        if w.as_ref().is_some_and(|w| w.is_open()) {
            return Ok(());
        }
        *w = None;
        // Holding the slot for a moment silences one audio block at most.
        let target = self.slot.lock().map_err(|_| "kit lock")?.as_ref().and_then(|l| l.inst.ui());
        let target = target.ok_or(if self.status() == Status::Ready { "this instrument has no window" } else { "the kit is still loading" })?;
        *w = Some(aquafire_studio_plugins::PluginWindow::open(target)?);
        Ok(())
    }

    pub fn close_window(&self) {
        // Dropping it closes it (and waits for its thread).
        let w = self.window.lock().ok().and_then(|mut w| w.take());
        drop(w);
    }

    pub fn window_open(&self) -> bool {
        self.window.lock().is_ok_and(|w| w.as_ref().is_some_and(|w| w.is_open()))
    }

    /// Takes the instrument out and drops it on a thread of its own (never the audio thread,
    /// and never holding up the caller with a big kit's memory). Its window closes first.
    pub fn retire(&self) {
        self.close_window();
        let live = self.slot.lock().ok().and_then(|mut g| g.take());
        if let Some(l) = live {
            let _ = std::thread::Builder::new().name("kit-drop".into()).spawn(move || drop(l));
        }
    }
}

/// A MIDI track's part rendered ahead, like a bounce (DrumGizmo's offline mode, which never
/// drops a hit), so playback plays it as audio instead of running the kit on the audio
/// thread. The live instrument then only plays the pads and the keyboard. `key` says which
/// notes and kit it was rendered from; while it is being made (`audio` is `None`), or once
/// the part has changed, the live instrument plays the part as before.
pub struct Frozen {
    pub key: u64,
    pub audio: Option<Arc<aquafire_studio_project::Audio>>,
    /// The notes and kit it is for ([`raw_key`]): the part's raw mics, whatever the mix.
    pub raw_key: u64,
    /// The same part with the mix before this one, kept while this one is made: it plays
    /// where the live mix cannot (slowed down).
    pub stale: Option<Arc<aquafire_studio_project::Audio>>,
    /// Not started: a knob is still moving.
    pub idle: bool,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    /// How far the render is, in thousandths.
    done: Arc<std::sync::atomic::AtomicU32>,
}

/// A finished render: the track, the key it was made for, and the audio (or why not).
pub type Rendered = (u32, u64, Result<aquafire_studio_project::Audio, String>);

/// What a render depends on.
pub fn freeze_key(kit: &Path, sample_rate: u32, length: u64, notes: &[(u64, u8, u8)], mix: &Mix) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // Every setting the render hears: parts, reverb, shapes, mics and the whole-kit bus.
    (kit, sample_rate, length, notes).hash(&mut h);
    format!("{mix:?}").hash(&mut h);
    h.finish()
}

impl Frozen {
    /// Starts rendering `notes` (song frames) with `kit` over `length` frames, in the background.
    /// The result goes to `done`.
    #[allow(clippy::too_many_arguments)]
    pub fn start(track: u32, key: u64, kit: PathBuf, sample_rate: u32, length: u64, notes: Arc<Vec<(u64, u8, u8)>>, mix: Mix, done: std::sync::mpsc::Sender<Rendered>) -> Frozen {
        let raw_key = raw_key(&kit, sample_rate, length, &notes);
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = cancel.clone();
        let done_k = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let progress = done_k.clone();
        let spawned = std::thread::Builder::new().name("drum-render".into()).spawn(move || {
            let t0 = std::time::Instant::now();
            let r = render(track, key, &kit, sample_rate, length, &notes, &mix, &stop, &progress);
            if let Ok(a) = &r {
                log::info!("drum part rendered ahead: {} notes, {:.0} s of audio in {:.1} s", notes.len(), a.frames() as f64 / sample_rate as f64, t0.elapsed().as_secs_f64());
            }
            if !stop.load(Ordering::Relaxed) {
                let _ = done.send((track, key, r));
            }
        });
        if let Err(e) = spawned {
            log::warn!("drum render: {e}");
        }
        Frozen { key, audio: None, raw_key, stale: None, idle: false, cancel, done: done_k }
    }

    /// A render that waits for the mix to rest.
    pub fn idle(key: u64, raw_key: u64) -> Frozen {
        Frozen { key, audio: None, raw_key, stale: None, idle: true, cancel: Default::default(), done: Default::default() }
    }

    /// How far the render is, 0–1 (1 once its audio is in).
    pub fn progress(&self) -> f32 {
        if self.audio.is_some() { 1.0 } else { self.done.load(Ordering::Relaxed) as f32 / 1000.0 }
    }
}

impl Drop for Frozen {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        // The audio thread may still hold the last song view that plays it: let go of the
        // memory a moment later, off every thread that matters, so it is never freed there.
        let a = (self.audio.take(), self.stale.take());
        if a.0.is_some() || a.1.is_some() {
            let _ = std::thread::Builder::new().name("drum-render-drop".into()).spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(2));
                drop(a);
            });
        }
    }
}

/// A kit's raw mic channels over a whole part, before any mix: the slow half of a render.
/// Kept (in memory and on disk) so a change to the mix only runs the mix again.
pub(crate) struct Raw {
    pub(crate) channels: Vec<String>,
    pub(crate) mics: Vec<Vec<f32>>,
}

/// One part's raw mics being made, or made. A track has one at a time: starting another for
/// different notes or another kit ends the one before.
struct RawJob {
    key: u64,
    /// How far it is, in thousandths.
    progress: std::sync::atomic::AtomicU32,
    out: Mutex<Option<Result<Arc<Raw>, String>>>,
}

static RAW_JOBS: Mutex<Vec<(u32, Arc<RawJob>)>> = Mutex::new(Vec::new());

/// Where renders are kept between runs (`~/.cache/aquafire-studio/drums`).
fn cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).unwrap_or_else(|| std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".cache"));
    base.join("aquafire-studio/drums")
}

/// What the raw mics depend on: the kit (and when it was last written), the rate, the length
/// and the notes. Not the mix.
pub fn raw_key(kit: &Path, sample_rate: u32, length: u64, notes: &[(u64, u8, u8)]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (kit, sample_rate, length, notes).hash(&mut h);
    std::fs::metadata(kit).and_then(|m| m.modified()).ok().hash(&mut h);
    h.finish()
}

const MAGIC: &[u8; 8] = b"SFDRUMS1";

/// Writes channels of samples to `file` (through a temporary file, so a half-written one is
/// never read back).
fn write_cache(file: &Path, names: &[String], chans: &[Vec<f32>]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = file.with_extension("part");
    let mut w = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&tmp)?);
    w.write_all(MAGIC)?;
    w.write_all(&(chans.len() as u32).to_le_bytes())?;
    w.write_all(&(chans.first().map_or(0, |c| c.len()) as u64).to_le_bytes())?;
    for i in 0..chans.len() {
        let name = names.get(i).map(|s| s.as_bytes()).unwrap_or_default();
        w.write_all(&(name.len() as u32).to_le_bytes())?;
        w.write_all(name)?;
    }
    for c in chans {
        for x in c {
            w.write_all(&x.to_le_bytes())?;
        }
    }
    w.flush()?;
    drop(w);
    std::fs::rename(tmp, file)
}

fn read_cache(file: &Path, frames: usize) -> Option<(Vec<String>, Vec<Vec<f32>>)> {
    use std::io::Read;
    let mut r = std::io::BufReader::with_capacity(1 << 20, std::fs::File::open(file).ok()?);
    let mut head = [0u8; 20];
    r.read_exact(&mut head).ok()?;
    let n = u32::from_le_bytes(head[8..12].try_into().ok()?) as usize;
    let len = u64::from_le_bytes(head[12..20].try_into().ok()?) as usize;
    if &head[..8] != MAGIC || len != frames || n == 0 || n > 64 {
        return None;
    }
    let mut names = Vec::with_capacity(n);
    for _ in 0..n {
        let mut k = [0u8; 4];
        r.read_exact(&mut k).ok()?;
        let mut b = vec![0u8; (u32::from_le_bytes(k) as usize).min(256)];
        r.read_exact(&mut b).ok()?;
        names.push(String::from_utf8(b).ok()?);
    }
    let mut chans = Vec::with_capacity(n);
    let mut bytes = vec![0u8; len * 4];
    for _ in 0..n {
        r.read_exact(&mut bytes).ok()?;
        chans.push(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect());
    }
    // Used again: it stays among the newest.
    let _ = std::fs::File::open(file).and_then(|f| f.set_modified(std::time::SystemTime::now()));
    Some((names, chans))
}

/// Keeps the newest `keep` files named `prefix…` in the cache.
fn prune(prefix: &str, keep: usize) {
    let Ok(rd) = std::fs::read_dir(cache_dir()) else { return };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(prefix))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, f) in files.into_iter().skip(keep) {
        let _ = std::fs::remove_file(f);
    }
}

/// The raw mics of `track`'s part: from memory, from disk, or rendered now (on a thread of
/// its own, which carries on if the caller is cancelled: a mix change does not start it over).
fn raw_for(track: u32, kit: &Path, sample_rate: u32, length: u64, notes: &Arc<Vec<(u64, u8, u8)>>, stop: &std::sync::atomic::AtomicBool, progress: &std::sync::atomic::AtomicU32) -> Result<Arc<Raw>, String> {
    let job = raw_job(track, kit, sample_rate, length, notes)?;
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        if let Some(r) = job.out.lock().ok().and_then(|o| o.clone()) {
            return r;
        }
        // The raw mics are most of the wait: the mix after them is the last tenth.
        progress.store(job.progress.load(Ordering::Relaxed) * 9 / 10, Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
}

/// `track`'s raw mics for the part with this [`raw_key`], if they are in memory.
pub(crate) fn raw_ready(track: u32, key: u64) -> Option<Arc<Raw>> {
    let jobs = RAW_JOBS.lock().ok()?;
    let (_, j) = jobs.iter().find(|(t, j)| *t == track && j.key == key)?;
    j.out.lock().ok()?.clone()?.ok()
}

/// Reads `track`'s raw mics into memory if they were kept on disk, so a change to the mix can
/// be played from them at once. Does nothing while they are being made or when there are none
/// to read (a render makes them).
pub(crate) fn warm_raw(track: u32, kit: &Path, sample_rate: u32, length: u64, notes: &Arc<Vec<(u64, u8, u8)>>) {
    let key = raw_key(kit, sample_rate, length, notes);
    let there = RAW_JOBS.lock().is_ok_and(|jobs| jobs.iter().any(|(t, j)| *t == track && j.key == key));
    if !there && cache_dir().join(format!("raw_{key:016x}.f32")).is_file() {
        let _ = raw_job(track, kit, sample_rate, length, notes);
    }
}

/// `track`'s part through `mix`, made now from the part's raw mics (left, right; before the
/// track's fader). The raw mics are started if they are not there yet, and the error says how
/// far they are: ask again.
pub(crate) fn mix_now(track: u32, kit: &Path, sample_rate: u32, length: u64, notes: &Arc<Vec<(u64, u8, u8)>>, mix: &Mix) -> Result<(Vec<f32>, Vec<f32>), String> {
    use aquafire_studio_plugins::drumgizmo::{MAX_BLOCK, MIX_GAIN};
    let job = raw_job(track, kit, sample_rate, length, notes)?;
    let raw = match job.out.lock().ok().and_then(|o| o.clone()) {
        Some(r) => r?,
        None => return Err(format!("the kit's part is still being rendered ({}%); ask again in a few seconds", job.progress.load(Ordering::Relaxed) / 10)),
    };
    let n = length as usize;
    let control = aquafire_studio_plugins::drummix::Control::new();
    control.set_all(*mix);
    let mut m = aquafire_studio_plugins::drummix::DrumMix::new(&raw.channels, sample_rate as f32, control);
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    let mut buf = vec![vec![0.0f32; MAX_BLOCK]; raw.mics.len()];
    let mut i = 0usize;
    while i < n {
        let c = MAX_BLOCK.min(n - i);
        for (b, src) in buf.iter_mut().zip(&raw.mics) {
            let have = src.len().saturating_sub(i).min(c);
            b[..have].copy_from_slice(&src[i..i + have]);
            b[have..c].fill(0.0);
        }
        m.run(&mut buf, &mut l[i..i + c], &mut r[i..i + c], MIX_GAIN);
        i += c;
    }
    Ok((l, r))
}

/// The job making (or holding) `track`'s raw mics, started if there is none for this part.
fn raw_job(track: u32, kit: &Path, sample_rate: u32, length: u64, notes: &Arc<Vec<(u64, u8, u8)>>) -> Result<Arc<RawJob>, String> {
    let key = raw_key(kit, sample_rate, length, notes);
    let job = {
        let mut jobs = RAW_JOBS.lock().map_err(|_| "drum render: lock")?;
        match jobs.iter().find(|(t, j)| *t == track && j.key == key) {
            Some((_, j)) => j.clone(),
            None => {
                let j = Arc::new(RawJob { key, progress: Default::default(), out: Mutex::new(None) });
                jobs.retain(|(t, _)| *t != track);
                jobs.push((track, j.clone()));
                let (job, kit, notes) = (j.clone(), kit.to_path_buf(), notes.clone());
                std::thread::Builder::new()
                    .name("drum-raw".into())
                    .spawn(move || {
                        let current = || RAW_JOBS.lock().is_ok_and(|jobs| jobs.iter().any(|(_, j)| Arc::ptr_eq(j, &job)));
                        let r = render_raw(&kit, sample_rate, length, &notes, key, &current, &job.progress).map(Arc::new);
                        if let Ok(mut o) = job.out.lock() {
                            *o = Some(r);
                        }
                    })
                    .map_err(|e| format!("drum render: {e}"))?;
                j
            }
        }
    };
    Ok(job)
}

fn render_raw(kit_file: &Path, sample_rate: u32, length: u64, notes: &[(u64, u8, u8)], key: u64, current: &dyn Fn() -> bool, progress: &std::sync::atomic::AtomicU32) -> Result<Raw, String> {
    let n = length as usize;
    let file = cache_dir().join(format!("raw_{key:016x}.f32"));
    let t0 = std::time::Instant::now();
    if let Some((channels, mics)) = read_cache(&file, n) {
        log::info!("drum part's raw mics read back: {} mics in {:.1} s", mics.len(), t0.elapsed().as_secs_f64());
        return Ok(Raw { channels, mics });
    }
    const BLOCK: usize = 8192;
    let folder = kit_file.parent().ok_or("a kit file needs its folder")?;
    let kit = aquafire_studio_plugins::kit::kits_in(folder).into_iter().find(|k| k.file == kit_file).map(Ok).unwrap_or_else(|| aquafire_studio_plugins::read_kit(kit_file, None))?;
    let mut dg = aquafire_studio_plugins::DrumGizmo::load(&kit, sample_rate, BLOCK, true, std::time::Duration::from_secs(600))?;
    dg.keep_raw();
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut events = Vec::with_capacity(MAX_EVENTS);
    let (mut i, mut k) = (0usize, 0usize);
    while i < n {
        if !current() {
            return Err("cancelled".into());
        }
        let c = BLOCK.min(n - i);
        events.clear();
        while k < notes.len() && notes[k].0 < (i + c) as u64 {
            let (f, key, vel) = notes[k];
            if f >= i as u64 {
                events.push(Event::drum((f - i as u64) as u32, key, vel));
            }
            k += 1;
        }
        dg.run(&events, &mut l[..c], &mut r[..c]);
        i += c;
        progress.store((i as u64 * 1000 / n.max(1) as u64) as u32, Ordering::Relaxed);
    }
    let raw = Raw { channels: dg.channels().to_vec(), mics: dg.take_raw() };
    log::info!("drum part's raw mics: {} notes, {:.0} s of {} mics in {:.1} s", notes.len(), n as f64 / sample_rate as f64, raw.mics.len(), t0.elapsed().as_secs_f64());
    match write_cache(&file, &raw.channels, &raw.mics) {
        Ok(()) => prune("raw_", 3),
        Err(e) => log::warn!("drum render: could not keep {}: {e}", file.display()),
    }
    Ok(raw)
}

#[allow(clippy::too_many_arguments)]
fn render(track: u32, key: u64, kit: &Path, sample_rate: u32, length: u64, notes: &Arc<Vec<(u64, u8, u8)>>, mix: &Mix, stop: &std::sync::atomic::AtomicBool, progress: &std::sync::atomic::AtomicU32) -> Result<aquafire_studio_project::Audio, String> {
    use aquafire_studio_plugins::drumgizmo::{MAX_BLOCK, MIX_GAIN};
    let n = length as usize;
    // This very render, made before (a restart, or a setting put back).
    let file = cache_dir().join(format!("mix_{key:016x}.f32"));
    if let Some((_, mut c)) = read_cache(&file, n).filter(|(_, c)| c.len() == 2) {
        let r = c.pop().unwrap_or_default();
        return Ok(aquafire_studio_project::Audio { sample_rate, channels: vec![c.pop().unwrap_or_default(), r] });
    }
    let raw = raw_for(track, kit, sample_rate, length, notes, stop, progress)?;
    // With the raw mics already there, the mix is the whole of the wait.
    let (from, span) = if progress.load(Ordering::Relaxed) == 0 { (0u32, 1000u64) } else { (900, 100) };
    let control = aquafire_studio_plugins::drummix::Control::new();
    control.set_all(*mix);
    let mut m = aquafire_studio_plugins::drummix::DrumMix::new(&raw.channels, sample_rate as f32, control);
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    let mut buf = vec![vec![0.0f32; MAX_BLOCK]; raw.mics.len()];
    let mut i = 0usize;
    while i < n {
        if stop.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let c = MAX_BLOCK.min(n - i);
        for (b, src) in buf.iter_mut().zip(&raw.mics) {
            let have = src.len().saturating_sub(i).min(c);
            b[..have].copy_from_slice(&src[i..i + have]);
            b[have..c].fill(0.0);
        }
        m.run(&mut buf, &mut l[i..i + c], &mut r[i..i + c], MIX_GAIN);
        i += c;
        progress.store(from + (i as u64 * span / n.max(1) as u64) as u32, Ordering::Relaxed);
    }
    let chans = [l, r];
    match write_cache(&file, &[], &chans) {
        Ok(()) => prune("mix_", 6),
        Err(e) => log::warn!("drum render: could not keep {}: {e}", file.display()),
    }
    Ok(aquafire_studio_project::Audio { sample_rate, channels: chans.into() })
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn a_kept_render_reads_back_as_written_and_only_at_its_length() {
        let dir = std::env::temp_dir().join(format!("aquafire-studio-drum-cache-{}", std::process::id()));
        let file = dir.join("raw_test.f32");
        let chans = vec![vec![0.25f32, -1.0, 3.5], vec![0.0, 1e-9, -0.5]];
        write_cache(&file, &["Kick".into(), "Snare top".into()], &chans).unwrap();
        let (names, back) = read_cache(&file, 3).unwrap();
        assert_eq!(names, ["Kick", "Snare top"]);
        assert_eq!(back, chans);
        assert!(read_cache(&file, 4).is_none(), "another length is another render");
        std::fs::write(&file, b"junk").unwrap();
        assert!(read_cache(&file, 3).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn every_mix_setting_changes_the_render_key() {
        let kit = Path::new("/k.xml");
        let notes = [(0u64, 36u8, 100u8)];
        let base = Mix::default();
        let k0 = freeze_key(kit, 48_000, 100, &notes, &base);
        let mut m = base;
        m.mics[0][4] = 1.0;
        assert_ne!(freeze_key(kit, 48_000, 100, &notes, &m), k0, "mic model");
        let mut m = base;
        m.shape[1][0] = 6.0;
        assert_ne!(freeze_key(kit, 48_000, 100, &notes, &m), k0, "shape");
        let mut m = base;
        m.bus[0] = 0.5;
        assert_ne!(freeze_key(kit, 48_000, 100, &notes, &m), k0, "bus");
    }
}

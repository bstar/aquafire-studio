//! Recording: the audio thread hands every frame it hears to a writer thread, which saves
//! each pass as a take (what you heard through the tone, plus the clean DI).
//!
//! Lining up: the input sample that arrives with output frame `k` was played against output
//! frame `k − round trip` (the music left the interface, reached the player, and the guitar came
//! back in). So each input sample is given the song position the output had one round trip
//! earlier. Count-ins, stops and loop wraps then split the takes in the right places by
//! themselves: a pass ends exactly where the player heard the loop wrap.

use aquafire_studio_project::Audio;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// "No song position here" (stopped, counting in, slowed).
pub const NONE: u64 = u64::MAX;

/// Set on a position that is a take's lead-in: the click before a pass, where nothing of the
/// song plays but what is played (a slide into the first note) belongs to the take. The rest of
/// the bits are the song frame it stands for, just before where the pass starts.
pub const LEAD: u64 = 1 << 62;

/// Where the notes played on a MIDI track belong in the song, including the ones played a
/// little before the pass starts (coming in early on the first beat): those are kept, not
/// dropped. A note in the take's lead-in lands just before the start, where it was played; one
/// played in the last moments of a count-in that has no room before it (the pass starts at the
/// top of the song) lands on the start.
pub struct MidiPlacer {
    clock: u64,
    /// Notes played with no song position yet: (clock, key, velocity).
    waiting: [(u64, u8, u8); 16],
    n: usize,
    /// How long before the start still counts as coming in early, in frames.
    window: u64,
}

impl MidiPlacer {
    pub fn new(sample_rate: u32) -> MidiPlacer {
        MidiPlacer { clock: 0, waiting: [(0, 0, 0); 16], n: 0, window: sample_rate as u64 / 4 }
    }

    /// Not recording: nothing waits for the next take.
    pub fn idle(&mut self) {
        self.n = 0;
    }

    /// One block: `positions` per frame (see [`LEAD`], [`NONE`]), the notes played in it as
    /// (frame in the block, key, velocity; 0 is a key coming up), and the round trip to take
    /// off. `emit` gets (song frame, key, velocity). Allocates nothing.
    pub fn block(&mut self, positions: &[u64], events: impl Iterator<Item = (usize, u8, u8)>, latency: u64, mut emit: impl FnMut(u64, u8, u8)) {
        let first = positions.iter().position(|p| *p < LEAD);
        for (at, key, vel) in events {
            let p = positions.get(at).copied().unwrap_or(NONE);
            if p != NONE {
                emit((p & !LEAD).saturating_sub(latency), key, vel);
            } else if first.is_some_and(|f| f < at) {
                // The song stopped or wrapped inside this block: not a note of the take.
            } else if vel > 0 && self.n < self.waiting.len() {
                self.waiting[self.n] = (self.clock + at as u64, key, vel);
                self.n += 1;
            } else if vel == 0 {
                // Let go before the start: it was not coming in early.
                let mut kept = 0;
                for i in 0..self.n {
                    if self.waiting[i].1 != key {
                        self.waiting[kept] = self.waiting[i];
                        kept += 1;
                    }
                }
                self.n = kept;
            }
        }
        if let Some(f) = first {
            let now = self.clock + f as u64;
            for (t, key, vel) in &self.waiting[..self.n] {
                if now - t <= self.window {
                    emit(positions[f], *key, *vel);
                }
            }
            self.n = 0;
        }
        self.clock += positions.len() as u64;
    }
}

/// Passes shorter than this are dropped (a stop just after a loop wrap).
const MIN_TAKE_S: f64 = 0.5;

/// Louder than this in a lead-in (−40 dBFS) is playing, not the noise of an open input.
const PLAYED: f32 = 0.01;

/// Delay line for the positions: longer than any round trip we run with.
const DELAY: usize = 8192;

/// Four seconds of frames between the audio thread and the writer.
const RING_FRAMES: usize = 48_000 * 4;

#[derive(Debug, Clone, Copy, Default)]
pub struct Frame {
    /// Song frame this input sample belongs to (already latency-compensated; with [`LEAD`]
    /// set in a take's lead-in), or [`NONE`].
    pub pos: u64,
    pub di: f32,
    pub l: f32,
    pub r: f32,
}

/// Audio-thread side. Allocation-free after it is made.
pub struct Capture {
    tx: rtrb::Producer<Frame>,
    delay: Box<[u64]>,
    w: usize,
    active: bool,
    dropped: Arc<AtomicU64>,
}

impl Capture {
    /// Hands one block over. `pos` is the song frame each output sample played (or [`NONE`]),
    /// `di` the clean input, `l`/`r` the tone, `latency` the round trip in frames.
    pub fn push_block(&mut self, pos: &[u64], di: &[f32], l: &[f32], r: &[f32], latency: usize) {
        if !self.active {
            self.delay.fill(NONE);
            self.active = true;
        }
        let lat = latency.min(DELAY - 1);
        let n = pos.len().min(di.len()).min(l.len()).min(r.len());
        let mut lost = 0;
        for i in 0..n {
            self.delay[self.w % DELAY] = pos[i];
            let p = self.delay[(self.w + DELAY - lat) % DELAY];
            self.w = (self.w + 1) % DELAY;
            if self.tx.push(Frame { pos: p, di: di[i], l: l[i], r: r[i] }).is_err() {
                lost += 1;
            }
        }
        if lost > 0 {
            self.dropped.fetch_add(lost, Ordering::Relaxed);
        }
    }

    /// Not recording: the next block starts with an empty delay line.
    pub fn idle(&mut self) {
        self.active = false;
    }
}

/// Where the next takes go. Set by the engine when recording starts.
#[derive(Debug, Clone)]
pub struct Session {
    pub track: u32,
    /// The song folder.
    pub song_dir: PathBuf,
    /// Folder for the takes, relative to the song (`audio/Rhythm L`).
    pub rel_dir: PathBuf,
    pub next_number: u32,
    pub group: u32,
    pub sample_rate: u32,
}

/// A finished take, sent to the engine.
#[derive(Debug, Clone)]
pub struct TakeDone {
    pub track: u32,
    pub number: u32,
    pub group: u32,
    /// Relative to the song folder.
    pub file: PathBuf,
    pub di: PathBuf,
    pub start_frame: u64,
    pub frames: u64,
    /// How many of its first frames are the lead-in, before where the pass starts.
    pub lead_frames: u64,
    /// The first frame of the lead-in with playing in it, if any was played there.
    pub played_frame: Option<u64>,
    pub peak_db: f32,
    /// What was heard, for playing it back straight away.
    pub audio: Arc<Audio>,
}

#[derive(Debug)]
pub enum Event {
    Take(TakeDone),
    Error(String),
}

/// Engine side: start and stop sessions, collect finished takes.
pub struct Recorder {
    session: Arc<Mutex<Option<Session>>>,
    events: mpsc::Receiver<Event>,
    dropped: Arc<AtomicU64>,
    /// A take is being written now (first frame seen, not closed yet), as its number.
    live: Arc<AtomicU64>,
}

impl Recorder {
    /// Makes the pair and starts the writer thread.
    pub fn new() -> (Recorder, Capture) {
        let (tx, rx) = rtrb::RingBuffer::new(RING_FRAMES);
        let session = Arc::new(Mutex::new(None));
        let dropped = Arc::new(AtomicU64::new(0));
        let live = Arc::new(AtomicU64::new(0));
        let (etx, erx) = mpsc::channel();
        let (s2, l2) = (session.clone(), live.clone());
        std::thread::Builder::new()
            .name("aquafire-studio-recorder".into())
            .spawn(move || Writer { rx, session: s2, events: etx, open: None, live: l2 }.run())
            .expect("recorder thread");
        let cap = Capture { tx, delay: vec![NONE; DELAY].into_boxed_slice(), w: 0, active: false, dropped: dropped.clone() };
        (Recorder { session, events: erx, dropped, live }, cap)
    }

    pub fn start(&self, s: Session) {
        *self.session.lock().unwrap() = Some(s);
    }
    /// Takes still open are finished first (the writer closes them on the next silence).
    pub fn stop(&self) {
        *self.session.lock().unwrap() = None;
    }
    pub fn poll(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }
    /// Frames lost because the writer fell behind (should stay 0).
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
    /// The number of the take being written right now, if any.
    pub fn live_take(&self) -> Option<u32> {
        match self.live.load(Ordering::Relaxed) {
            0 => None,
            n => Some(n as u32),
        }
    }
}

struct Open {
    session: Session,
    number: u32,
    file: PathBuf,
    di: PathBuf,
    wet: hound::WavWriter<std::io::BufWriter<std::fs::File>>,
    dry: hound::WavWriter<std::io::BufWriter<std::fs::File>>,
    start: u64,
    last: u64,
    lead: u64,
    played: Option<u64>,
    l: Vec<f32>,
    r: Vec<f32>,
    peak: f32,
}

struct Writer {
    rx: rtrb::Consumer<Frame>,
    session: Arc<Mutex<Option<Session>>>,
    events: mpsc::Sender<Event>,
    open: Option<Open>,
    live: Arc<AtomicU64>,
}

impl Writer {
    fn run(mut self) {
        loop {
            let n = self.rx.slots();
            if n == 0 {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            let Ok(chunk) = self.rx.read_chunk(n) else { continue };
            let frames: Vec<Frame> = chunk.into_iter().collect();
            for f in frames {
                self.frame(f);
            }
        }
    }

    fn frame(&mut self, f: Frame) {
        if f.pos == NONE {
            self.close();
            return;
        }
        let lead = f.pos & LEAD != 0;
        let f = Frame { pos: f.pos & !LEAD, ..f };
        if let Some(o) = &self.open
            && f.pos != o.last + 1
        {
            // A loop wrap (or a locate): the next pass is a new take.
            self.close();
        }
        if self.open.is_none() {
            let s = self.session.lock().unwrap().clone();
            let Some(s) = s else { return };
            match open(s, f.pos) {
                Ok(o) => {
                    self.live.store(o.number as u64, Ordering::Relaxed);
                    // The next take gets the next number even if this session goes on.
                    if let Some(cur) = self.session.lock().unwrap().as_mut() {
                        cur.next_number = o.number + 1;
                    }
                    self.open = Some(o);
                }
                Err(e) => {
                    let _ = self.events.send(Event::Error(e));
                    // Stop trying until the engine starts again.
                    *self.session.lock().unwrap() = None;
                    return;
                }
            }
        }
        let o = self.open.as_mut().unwrap();
        o.last = f.pos;
        if lead {
            if o.played.is_none() && f.di.abs().max(f.l.abs()).max(f.r.abs()) > PLAYED {
                o.played = Some(o.l.len() as u64);
            }
            o.lead = o.l.len() as u64 + 1;
        }
        let ok = o.wet.write_sample(f.l).and_then(|_| o.wet.write_sample(f.r)).and_then(|_| o.dry.write_sample(f.di));
        if let Err(e) = ok {
            let _ = self.events.send(Event::Error(format!("writing {}: {e}", o.file.display())));
        }
        o.l.push(f.l);
        o.r.push(f.r);
        o.peak = o.peak.max(f.l.abs()).max(f.r.abs());
    }

    fn close(&mut self) {
        let Some(o) = self.open.take() else { return };
        self.live.store(0, Ordering::Relaxed);
        let frames = o.l.len() as u64;
        let sr = o.session.sample_rate;
        let dir = &o.session.song_dir;
        let fin = o.wet.finalize().and_then(|_| o.dry.finalize());
        if frames as f64 / (sr.max(1) as f64) < MIN_TAKE_S {
            let _ = std::fs::remove_file(dir.join(&o.file));
            let _ = std::fs::remove_file(dir.join(&o.di));
            return;
        }
        if let Err(e) = fin {
            let _ = self.events.send(Event::Error(format!("finishing {}: {e}", o.file.display())));
            return;
        }
        let audio = Arc::new(Audio { sample_rate: sr, channels: vec![o.l, o.r] });
        let _ = self.events.send(Event::Take(TakeDone {
            track: o.session.track,
            number: o.number,
            group: o.session.group,
            file: o.file,
            di: o.di,
            start_frame: o.start,
            frames,
            lead_frames: o.lead,
            played_frame: o.played,
            peak_db: 20.0 * o.peak.max(1e-6).log10(),
            audio,
        }));
    }
}

fn open(s: Session, start: u64) -> Result<Open, String> {
    let dir = s.song_dir.join(&s.rel_dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("making {}: {e}", dir.display()))?;
    // Never overwrite: a deleted take's file stays on disk (undo can bring it back).
    let mut number = s.next_number.max(1);
    while dir.join(format!("take-{number}.wav")).exists() || dir.join(format!("take-{number}-di.wav")).exists() {
        number += 1;
    }
    let file = s.rel_dir.join(format!("take-{number}.wav"));
    let di = s.rel_dir.join(format!("take-{number}-di.wav"));
    let spec = |channels| hound::WavSpec { channels, sample_rate: s.sample_rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let create = |p: &Path, ch| hound::WavWriter::create(s.song_dir.join(p), spec(ch)).map_err(|e| format!("creating {}: {e}", p.display()));
    let wet = create(&file, 2)?;
    let dry = create(&di, 1)?;
    let cap = (s.sample_rate as usize) * 30;
    Ok(Open { number, file, di, wet, dry, start, last: start.wrapping_sub(1), lead: 0, played: None, l: Vec::with_capacity(cap), r: Vec::with_capacity(cap), peak: 0.0, session: s })
}

/// Free space where the song is, as minutes of recording (stereo tone + mono DI, 32-bit float).
pub fn minutes_left(dir: &Path, sample_rate: u32) -> Option<f64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs fills the struct we pass; the path is a valid C string.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let bytes = st.f_bavail as f64 * st.f_frsize as f64;
    let per_s = sample_rate as f64 * 3.0 * 4.0;
    Some(bytes / per_s / 60.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_for(r: &Recorder, n: usize) -> Vec<TakeDone> {
        let mut got = Vec::new();
        for _ in 0..400 {
            for e in r.poll() {
                match e {
                    Event::Take(t) => got.push(t),
                    Event::Error(e) => panic!("{e}"),
                }
            }
            if got.len() >= n {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        got
    }

    #[test]
    fn takes_line_up_by_the_round_trip_and_split_at_the_loop_wrap() {
        let dir = std::env::temp_dir().join(format!("aquafire-studio-rec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (rec, mut cap) = Recorder::new();
        let sr = 1000;
        rec.start(Session { track: 7, song_dir: dir.clone(), rel_dir: "audio/Gtr".into(), next_number: 1, group: 1, sample_rate: sr });
        let lat = 10usize;
        // Count-in (100 frames), then a loop 500..1500 played twice, then stopped for a while.
        let mut pos = vec![NONE; 100];
        for pass in 0..2 {
            let _ = pass;
            pos.extend(500..1500u64);
        }
        pos.extend(std::iter::repeat_n(NONE, 50));
        // The "guitar" answers the music one round trip late: input k carries the position of
        // output k − lat, as a value we can check.
        let di: Vec<f32> = (0..pos.len()).map(|k| if k >= lat && pos[k - lat] != NONE { pos[k - lat] as f32 } else { -1.0 }).collect();
        for c in (0..pos.len()).step_by(64) {
            let e = (c + 64).min(pos.len());
            cap.push_block(&pos[c..e], &di[c..e], &di[c..e], &di[c..e], lat);
        }
        let takes = wait_for(&rec, 2);
        assert_eq!(takes.len(), 2);
        for (i, t) in takes.iter().enumerate() {
            assert_eq!(t.number, i as u32 + 1);
            assert_eq!(t.start_frame, 500);
            assert_eq!(t.frames, 1000);
            // Every sample sits at the song frame it was played against.
            for (k, v) in t.audio.channels[0].iter().enumerate() {
                assert_eq!(*v, (500 + k) as f32, "take {} frame {k}", t.number);
            }
            assert!(dir.join(&t.file).is_file() && dir.join(&t.di).is_file());
        }
        let back = aquafire_studio_project::read_wav(&dir.join(&takes[1].di)).unwrap();
        assert_eq!(back.frames(), 1000);
        assert_eq!(back.channels[0][0], 500.0);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn a_lead_in_before_each_pass_is_part_of_its_take() {
        let dir = std::env::temp_dir().join(format!("aquafire-studio-rec-lead-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (rec, mut cap) = Recorder::new();
        rec.start(Session { track: 7, song_dir: dir.clone(), rel_dir: "audio/Gtr".into(), next_number: 1, group: 1, sample_rate: 1000 });
        // A count-in whose last 200 frames are lead-in, then a loop 500..1500 twice with a
        // 200-frame gap (all lead-in) between the passes.
        let mut pos = vec![NONE; 100];
        for _ in 0..2 {
            pos.extend((300..500u64).map(|p| p | LEAD));
            pos.extend(500..1500u64);
        }
        pos.extend(std::iter::repeat_n(NONE, 50));
        let di: Vec<f32> = pos.iter().map(|p| if *p == NONE { -1.0 } else { (*p & !LEAD) as f32 }).collect();
        for c in (0..pos.len()).step_by(64) {
            let e = (c + 64).min(pos.len());
            cap.push_block(&pos[c..e], &di[c..e], &di[c..e], &di[c..e], 0);
        }
        let takes = wait_for(&rec, 2);
        assert_eq!(takes.len(), 2);
        for t in &takes {
            assert_eq!((t.start_frame, t.frames), (300, 1200), "the take starts with its lead-in");
            assert_eq!(t.audio.channels[0][0], 300.0);
            assert_eq!(t.audio.channels[0][200], 500.0);
            assert_eq!((t.lead_frames, t.played_frame), (200, Some(0)), "and says how much of it is lead-in");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_note_played_just_before_the_start_is_kept() {
        let mut out = Vec::new();
        // A lead-in before frame 1000: the note is where it was played, before the start.
        let mut m = MidiPlacer::new(48_000);
        let ps: Vec<u64> = (900..1000u64).map(|p| p | LEAD).chain(1000..1100).collect();
        m.block(&ps, [(50, 60, 100), (150, 62, 90), (160, 60, 0)].into_iter(), 10, |f, k, v| out.push((f, k, v)));
        assert_eq!(out, [(940, 60, 100), (1040, 62, 90), (1050, 60, 0)]);
        // No room before the start (the top of the song): early notes land on it; a note
        // played long before, or let go before the start, does not.
        let mut m = MidiPlacer::new(48_000);
        out.clear();
        m.block(&[NONE; 48_000], [(100, 40, 100), (200, 41, 100), (300, 41, 0)].into_iter(), 10, |f, k, v| out.push((f, k, v)));
        m.block(&[NONE; 480], [(100, 64, 100), (200, 65, 80)].into_iter(), 10, |f, k, v| out.push((f, k, v)));
        assert!(out.is_empty());
        let ps: Vec<u64> = [NONE; 100].into_iter().chain(0..380).collect();
        m.block(&ps, [(50, 67, 70), (300, 64, 0)].into_iter(), 10, |f, k, v| out.push((f, k, v)));
        assert_eq!(out, [(190, 64, 0), (0, 64, 100), (0, 65, 80), (0, 67, 70)]);
    }
}

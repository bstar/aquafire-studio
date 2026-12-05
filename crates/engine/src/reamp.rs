//! Takes are not printed: a take keeps the clean guitar it was played with, and what plays is
//! that guitar through its track's tone. The file recorded while playing is that sound for the
//! tone as it was then; once the track's tone differs, the clean guitar is run through the tone
//! again on a worker (one take at a time, so the audio thread keeps its cores) and kept next to
//! the take as `take-N.tone-<key>.wav`. Until that is ready the take plays as it did.

use crate::tone::{reamp, reamp_key};
use aquafire_studio_model::Song;
use aquafire_studio_model::tone::{Rig, Tone};
use aquafire_studio_project::{self as project, Audio};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// (track id, take id).
type Id = (u32, u32);
/// How long tone changes must stop before takes are rendered (a knob being turned).
const SETTLE: Duration = Duration::from_millis(700);
/// Takes made at the same time.
const WORKERS: usize = 4;
/// The key of a take's own recorded file.
const AS_RECORDED: &str = "";

struct Job {
    id: Id,
    key: String,
    file: PathBuf,
    di: Option<PathBuf>,
    album: PathBuf,
    rig: Rig,
    tone: Option<Tone>,
    bpm: f64,
    level_db: f32,
}

pub struct Reamp {
    /// What each take should sound like now; the worker drops jobs this has moved on from.
    wanted: Arc<Mutex<HashMap<Id, String>>>,
    /// What each take's loaded audio is (absent: its recorded file).
    loaded: HashMap<Id, String>,
    asked: HashMap<Id, String>,
    /// Keys that could not be rendered (a missing capture): not tried again.
    failed: HashMap<Id, String>,
    jobs: Sender<Job>,
    done: Receiver<(Id, String, Result<Audio, String>)>,
    check_at: Option<Instant>,
}

impl Reamp {
    pub fn new() -> Reamp {
        let (jobs, rx) = channel::<Job>();
        let (tx, done) = channel();
        let wanted: Arc<Mutex<HashMap<Id, String>>> = Arc::default();
        let w = wanted.clone();
        // Several takes at once, each on a core of its own.
        let rx = Arc::new(Mutex::new(rx));
        for i in 0..WORKERS {
            let (rx, w, tx) = (rx.clone(), w.clone(), tx.clone());
            let spawned = std::thread::Builder::new().name(format!("reamp-{i}")).spawn(move || {
                loop {
                    let next = rx.lock().ok().and_then(|q| q.recv().ok());
                    let Some(job) = next else { break };
                    if w.lock().unwrap().get(&job.id) != Some(&job.key) {
                        continue;
                    }
                    let r = run(&job);
                    if tx.send((job.id, job.key, r)).is_err() {
                        break;
                    }
                }
            });
            if let Err(e) = spawned {
                log::error!("no worker for take tones: {e}");
            }
        }
        Reamp { wanted, loaded: HashMap::new(), asked: HashMap::new(), failed: HashMap::new(), jobs, done, check_at: None }
    }

    /// Another song: nothing loaded is from here.
    pub fn reset(&mut self) {
        self.wanted.lock().unwrap().clear();
        self.loaded.clear();
        self.asked.clear();
        self.failed.clear();
        self.check_at = Some(Instant::now());
    }

    /// What `take`'s audio in memory sounds like: a key of [`reamp_key`], or `None` for a take
    /// recorded before tracks had tones that still plays as recorded.
    pub fn key_of(&self, id: Id, take: &aquafire_studio_model::Take) -> Option<String> {
        self.loaded.get(&id).cloned().or_else(|| take.tone_key.clone())
    }

    /// Something changed. `settle` waits for tone changes to stop first.
    pub fn touch(&mut self, settle: bool) {
        let at = Instant::now() + if settle { SETTLE } else { Duration::ZERO };
        if settle || self.check_at.is_none() {
            self.check_at = Some(at);
        }
    }

    pub fn due(&mut self) -> bool {
        if self.check_at.is_some_and(|t| t <= Instant::now()) {
            self.check_at = None;
            return true;
        }
        false
    }

    pub fn busy_tracks(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.asked.keys().map(|id| id.0).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Starts whatever each take needs to sound like its track's tone.
    pub fn check(&mut self, song: &Song, song_dir: &Path, album: &Path, rig: &Rig) {
        let mut wanted = self.wanted.lock().unwrap();
        wanted.clear();
        for t in &song.tracks {
            // The takes that play come first.
            let mut takes: Vec<_> = t.takes.iter().collect();
            takes.sort_by_key(|k| !t.clips().iter().any(|c| c.take == Some(k.id)));
            for k in takes {
                let id = (t.id, k.id);
                let key = match (song.tone_of(t), &k.di) {
                    (Some(tone), Some(_)) => {
                        let key = reamp_key(tone, song.bpm, k.level_db.unwrap_or(rig.monitor_db));
                        if k.tone_key.as_deref() == Some(&key) { AS_RECORDED.to_string() } else { key }
                    }
                    _ => AS_RECORDED.to_string(),
                };
                wanted.insert(id, key.clone());
                let have = self.loaded.get(&id).map_or(AS_RECORDED, |s| s.as_str());
                if have == key {
                    self.asked.remove(&id);
                    continue;
                }
                if self.asked.get(&id) == Some(&key) || self.failed.get(&id) == Some(&key) {
                    continue;
                }
                let job = Job {
                    id,
                    key: key.clone(),
                    file: song_dir.join(&k.file),
                    di: k.di.as_ref().map(|d| song_dir.join(d)),
                    album: album.to_path_buf(),
                    rig: rig.clone(),
                    tone: song.tone_of(t).cloned(),
                    bpm: song.bpm,
                    level_db: k.level_db.unwrap_or(rig.monitor_db),
                };
                if self.jobs.send(job).is_ok() {
                    self.asked.insert(id, key);
                }
            }
        }
        self.asked.retain(|id, key| wanted.get(id) == Some(key));
    }

    /// Takes whose sound is ready, to play from now on.
    pub fn finished(&mut self) -> Vec<(Id, Arc<Audio>)> {
        let mut out = Vec::new();
        while let Ok((id, key, r)) = self.done.try_recv() {
            if self.asked.get(&id) != Some(&key) {
                continue;
            }
            self.asked.remove(&id);
            match r {
                Ok(a) => {
                    if key == AS_RECORDED {
                        self.loaded.remove(&id);
                    } else {
                        self.loaded.insert(id, key);
                    }
                    out.push((id, Arc::new(a)));
                }
                Err(e) => {
                    log::warn!("take {} of track {} through its tone: {e} (it plays as it was)", id.1, id.0);
                    self.failed.insert(id, key);
                }
            }
        }
        out
    }
}

/// Where a take's sound through the tone with this key is kept.
fn cache_path(file: &Path, key: &str) -> PathBuf {
    let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("take");
    file.with_file_name(format!("{stem}.tone-{key}.wav"))
}

fn run(job: &Job) -> Result<Audio, String> {
    if job.key == AS_RECORDED {
        return project::read_wav(&job.file).map_err(|e| e.to_string());
    }
    let cache = cache_path(&job.file, &job.key);
    if cache.is_file()
        && let Ok(a) = project::read_wav(&cache)
    {
        return Ok(a);
    }
    let (Some(di), Some(tone)) = (&job.di, &job.tone) else { return Err("no clean guitar was kept".into()) };
    let di = project::read_wav(di).map_err(|e| e.to_string())?;
    let mono = di.channels.first().ok_or("the clean guitar file is empty")?;
    let [l, r] = reamp(&job.album, &job.rig, tone, job.bpm, job.level_db, mono, di.sample_rate)?;
    let audio = Audio { sample_rate: di.sample_rate, channels: vec![l, r] };
    // Written under another name first, so a half-written file is never read as the sound.
    let part = cache.with_extension("part");
    let wrote = project::write_wav(&part, &audio).map_err(|e| e.to_string()).and_then(|_| std::fs::rename(&part, &cache).map_err(|e| e.to_string()));
    match wrote {
        Err(e) => log::warn!("keeping {}: {e}", cache.display()),
        // One kept sound per take: older ones go.
        Ok(()) => {
            let stem = job.file.file_stem().and_then(|s| s.to_str()).unwrap_or("take").to_string();
            for e in job.file.parent().and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten() {
                let p = e.path();
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if p != cache && name.starts_with(&format!("{stem}.tone-")) && name.ends_with(".wav") {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    }
    Ok(audio)
}

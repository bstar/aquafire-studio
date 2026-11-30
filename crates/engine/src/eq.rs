//! Track EQ as the engine plays it. A track's audio (its file, each take, a drum part's
//! render) is run through its EQ once, in the background, and the result is what the audio
//! thread plays: so the EQ is heard the same in playback, scrubbing, slowed practice and
//! bounces, and costs nothing while playing. A change is heard when its copy is ready (a
//! fraction of a second); until then the copy before it keeps playing.

use crate::render::RenderTrack;
use aquafire_studio_devices::dsp;
use aquafire_studio_model::{Eq, Song};
use aquafire_studio_project::Audio;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

struct Entry {
    /// The audio as it is without EQ (kept so its address stays this entry's).
    src: Arc<Audio>,
    /// The newest copy made, and the EQ ([`Eq::sound_key`]) it was made with.
    out: Option<(u64, Arc<Audio>)>,
    /// The EQ a copy is being made for right now.
    running: Option<u64>,
    seen: bool,
}

pub struct EqCache {
    map: HashMap<usize, Entry>,
    tx: Sender<(usize, u64, Audio)>,
    rx: Receiver<(usize, u64, Audio)>,
}

impl Default for EqCache {
    fn default() -> EqCache {
        let (tx, rx) = channel();
        EqCache { map: HashMap::new(), tx, rx }
    }
}

/// `audio` through `eq`.
pub fn run(audio: &Audio, eq: &Eq) -> Audio {
    let coefs = dsp::eq_coefs(eq, audio.sample_rate as f32);
    let mut channels = audio.channels.clone();
    std::thread::scope(|s| {
        for c in &mut channels {
            let coefs = &coefs;
            s.spawn(move || dsp::eq_run(coefs, c));
        }
    });
    Audio { sample_rate: audio.sample_rate, channels }
}

impl EqCache {
    /// Swaps each track's audio for its EQ'd copy. `wait` makes missing copies now (a bounce);
    /// otherwise they are made in the background and [`EqCache::poll`] says when to call this
    /// again. `gc` forgets copies of audio that is no longer among `tracks`.
    pub fn apply(&mut self, song: &Song, tracks: &mut [RenderTrack], wait: bool, gc: bool) {
        for e in self.map.values_mut() {
            e.seen = false;
        }
        for t in tracks.iter_mut() {
            let Some(eq) = song.tracks.get(t.owner).map(|x| &x.eq).filter(|e| e.active()) else { continue };
            let ptr = Arc::as_ptr(&t.audio) as usize;
            let key = eq.sound_key();
            let e = self.map.entry(ptr).or_insert_with(|| Entry { src: t.audio.clone(), out: None, running: None, seen: true });
            e.seen = true;
            if let Some((k, a)) = &e.out
                && *k == key
            {
                t.audio = a.clone();
                continue;
            }
            if wait {
                let a = Arc::new(run(&e.src, eq));
                e.out = Some((key, a.clone()));
                t.audio = a;
                continue;
            }
            if e.running.is_none() {
                e.running = Some(key);
                let (src, eq, tx) = (e.src.clone(), eq.clone(), self.tx.clone());
                std::thread::spawn(move || {
                    let _ = tx.send((ptr, key, run(&src, &eq)));
                });
            }
            if let Some((_, a)) = &e.out {
                t.audio = a.clone();
            }
        }
        if gc {
            self.map.retain(|_, e| e.seen || e.running.is_some());
        }
    }

    /// Takes in the copies that were finished. True if there were any.
    pub fn poll(&mut self) -> bool {
        let mut any = false;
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

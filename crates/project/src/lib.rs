//! Albums, songs and stem import.
//!
//! On disk an album is a folder (`~/Music/Aquafire Studio/`) holding one folder per song:
//!
//! ```text
//! ~/Music/Aquafire Studio/First Song/
//!     song.aquafire-studio.json
//!     audio/Drums.wav  audio/Bass.wav  …
//! ```
//!
//! Import copies the stems out of a stem zip into `audio/`. The zips themselves are never
//! modified. When a song has two zips, the one with the BPM in its name is used.

pub mod albums;
pub mod stars;
pub mod tone3000;

use aquafire_studio_model::{Click, Role, Song, Source, SyncMode, Track, AUDIO_DIR, bpm_from_name};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("{path}: not a readable zip: {source}")]
    Zip { path: PathBuf, source: zip::result::ZipError },
    #[error("{path}: {source}")]
    Wav { path: PathBuf, source: hound::Error },
    #[error("{0}: the zip holds no .wav stems")]
    NoStems(PathBuf),
    #[error("{0}")]
    Model(#[from] aquafire_studio_model::Error),
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> Error + '_ {
    move |source| Error::Io { path: path.to_path_buf(), source }
}

/// The library folder (see [`aquafire_studio_model::folders`]).
pub fn default_album_dir() -> PathBuf {
    aquafire_studio_model::folders::library()
}

/// The folder the stem zips live in.
pub fn default_stems_dir() -> PathBuf {
    aquafire_studio_model::folders::stems()
}

/// One stem zip found on disk.
#[derive(Debug, Clone, PartialEq)]
pub struct StemZip {
    pub path: PathBuf,
    /// Song title from the file name: "First Song Stems (121BPM).zip" → "First Song".
    pub title: String,
    pub bpm: Option<f64>,
}

/// Song title from a stem zip name.
pub fn title_from_zip_name(name: &str) -> String {
    let stem = name.strip_suffix(".zip").unwrap_or(name);
    let cut = stem.find(" Stems").unwrap_or(stem.len());
    stem[..cut].trim().to_string()
}

/// Every `… Stems….zip` under `dir` (one level of sub-folders too), grouped by song title,
/// with the preferred zip for each song first (BPM in the name, then the newest).
pub fn find_stem_zips(dir: &Path) -> Vec<Vec<StemZip>> {
    let mut found: Vec<StemZip> = Vec::new();
    let mut visit = |d: &Path| {
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                let p = e.path();
                let Some(name) = p.file_name().and_then(|n| n.to_str()) else { continue };
                if name.starts_with("._") || !name.ends_with(".zip") || !name.contains(" Stems") {
                    continue;
                }
                found.push(StemZip { title: title_from_zip_name(name), bpm: bpm_from_name(name), path: p.clone() });
            }
        }
    };
    visit(dir);
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.path().is_dir() {
                visit(&e.path());
            }
        }
    }
    let mut by_title: BTreeMap<String, Vec<StemZip>> = BTreeMap::new();
    for z in found {
        by_title.entry(z.title.to_lowercase()).or_default().push(z);
    }
    let mtime = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    by_title
        .into_values()
        .map(|mut v| {
            v.sort_by(|a, b| b.bpm.is_some().cmp(&a.bpm.is_some()).then_with(|| mtime(&b.path).cmp(&mtime(&a.path))));
            v
        })
        .collect()
}

/// Stem name from a zip entry: "0 Lead Vocals.wav" → "Lead Vocals";
/// "Breed Not Like Me (Cover) (Bass).wav" → "Bass".
pub fn stem_name(entry: &str) -> String {
    let base = Path::new(entry).file_stem().and_then(|s| s.to_str()).unwrap_or(entry);
    if let (Some(open), true) = (base.rfind('('), base.ends_with(')')) {
        return base[open + 1..base.len() - 1].trim().to_string();
    }
    base.trim_start_matches(|c: char| c.is_ascii_digit()).trim().to_string()
}

/// Decoded audio, one `Vec` per channel.
#[derive(Debug, Clone)]
pub struct Audio {
    pub sample_rate: u32,
    pub channels: Vec<Vec<f32>>,
}

impl Audio {
    pub fn frames(&self) -> usize {
        self.channels.first().map(|c| c.len()).unwrap_or(0)
    }
    pub fn seconds(&self) -> f64 {
        self.frames() as f64 / self.sample_rate as f64
    }
}

/// Reads a WAV file (8/16/24/32-bit integer or 32-bit float) into planar f32.
pub fn read_wav(path: &Path) -> Result<Audio, Error> {
    let wav = |source| Error::Wav { path: path.to_path_buf(), source };
    let mut r = hound::WavReader::open(path).map_err(wav)?;
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let mut channels = vec![Vec::with_capacity(r.duration() as usize); ch];
    match spec.sample_format {
        hound::SampleFormat::Float => {
            for (i, s) in r.samples::<f32>().enumerate() {
                channels[i % ch].push(s.map_err(wav)?);
            }
        }
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
            for (i, s) in r.samples::<i32>().enumerate() {
                channels[i % ch].push(s.map_err(wav)? as f32 * scale);
            }
        }
    }
    Ok(Audio { sample_rate: spec.sample_rate, channels })
}

/// Writes 32-bit float WAV (for recordings).
pub fn write_wav(path: &Path, audio: &Audio) -> Result<(), Error> {
    let spec = hound::WavSpec { channels: audio.channels.len() as u16, sample_rate: audio.sample_rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let wav = |source| Error::Wav { path: path.to_path_buf(), source };
    let mut w = hound::WavWriter::create(path, spec).map_err(wav)?;
    for i in 0..audio.frames() {
        for c in &audio.channels {
            w.write_sample(c[i]).map_err(wav)?;
        }
    }
    w.finalize().map_err(wav)
}

/// Imports a stem zip into `album_dir/<title>/`. Returns the song folder and its new
/// document (not yet analysed: bar 1 at 0 s, BPM from the name or 120).
///
/// If the song folder already exists, the stems are replaced and a fresh document is returned;
/// the caller decides whether to keep the old sections.
pub fn import_zip(zip_path: &Path, album_dir: &Path) -> Result<(PathBuf, Song), Error> {
    let name = zip_path.file_name().and_then(|n| n.to_str()).unwrap_or("Song.zip");
    let title = title_from_zip_name(name);
    let song_dir = album_dir.join(&title);
    let audio_dir = song_dir.join(AUDIO_DIR);
    std::fs::create_dir_all(&audio_dir).map_err(io(&audio_dir))?;

    let file = File::open(zip_path).map_err(io(zip_path))?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).map_err(|source| Error::Zip { path: zip_path.to_path_buf(), source })?;
    let mut stems: Vec<(String, PathBuf)> = Vec::new();
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|source| Error::Zip { path: zip_path.to_path_buf(), source })?;
        let Some(inner) = entry.enclosed_name() else { continue };
        let inner_name = inner.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        if entry.is_dir() || inner_name.starts_with("._") || inner.components().any(|c| c.as_os_str() == "__MACOSX") || !inner_name.to_lowercase().ends_with(".wav") {
            continue;
        }
        let stem = stem_name(&inner_name);
        let out_path = audio_dir.join(format!("{stem}.wav"));
        let mut out = BufWriter::new(File::create(&out_path).map_err(io(&out_path))?);
        std::io::copy(&mut entry, &mut out).map_err(io(&out_path))?;
        stems.push((stem, out_path));
    }
    if stems.is_empty() {
        return Err(Error::NoStems(zip_path.to_path_buf()));
    }

    let mut tracks = Vec::new();
    let (mut rate, mut length) = (48_000u32, 0.0f64);
    for (stem, path) in &stems {
        let r = hound::WavReader::open(path).map_err(|source| Error::Wav { path: path.clone(), source })?;
        let spec = r.spec();
        rate = spec.sample_rate;
        length = length.max(r.duration() as f64 / spec.sample_rate as f64);
        tracks.push(Track {
            id: 0,
            name: stem.clone(),
            role: Role::from_stem_name(stem),
            source: Source::Stem,
            file: PathBuf::from(AUDIO_DIR).join(path.file_name().unwrap()),
            gain_db: 0.0,
            mute: false,
            solo: false,
            pan: 0.0,
            clips: None,
            takes: Vec::new(),
            group_id: None,
            midi: None,
            tab: None,
            tone: None,
            eq: Default::default(), tape: Default::default(), strip: Default::default(),
            reference: None,
            line_in: None, harmony: None, tune: None,
            grades: Vec::new(),
            dismissed: Vec::new(),
        });
    }
    tracks.sort_by_key(|t| (t.role.order(), t.name.clone()));
    for (i, t) in tracks.iter_mut().enumerate() {
        t.id = i as u32 + 1;
    }

    let song = Song {
        name: title,
        album: album_dir.file_name().and_then(|n| n.to_str()).unwrap_or("Album").to_string(),
        sample_rate: rate,
        length_s: length,
        bpm: bpm_from_name(name).unwrap_or(120.0),
        beats_per_bar: 4,
        bar1_offset_s: 0.0,
        sync_mode: SyncMode::FixedTempo,
        sync: None,
        tracks,
        sections: Vec::new(),
        imported_from: Some(zip_path.to_path_buf()),
        click: Click::default(),
        notes: Vec::new(),
        master_db: -6.0,
        master: Default::default(),
        practice: Default::default(),
        groups: Vec::new(),
        tempo_sections: Vec::new(),
            reverb: Default::default(),
    };
    song.save(&song_dir)?;
    Ok((song_dir, song))
}

/// Decodes every track of a song, in track order.
/// A track made in Aquafire Studio has no file (its audio is all takes) and is left out.
pub fn load_tracks(song_dir: &Path, song: &Song) -> Result<Vec<(u32, Arc<Audio>)>, Error> {
    song.tracks.iter().filter(|t| !t.file.as_os_str().is_empty()).map(|t| Ok((t.id, Arc::new(read_wav(&song_dir.join(&t.file))?)))).collect()
}

/// Decodes every take (what was heard; the DI stays on disk), by (track, take id). A missing
/// or broken take file is logged and left out, so the song still opens.
pub fn load_takes(song_dir: &Path, song: &Song) -> Vec<((u32, u32), Arc<Audio>)> {
    let mut out = Vec::new();
    for t in &song.tracks {
        for k in &t.takes {
            match read_wav(&song_dir.join(&k.file)) {
                Ok(a) => out.push(((t.id, k.id), Arc::new(a))),
                Err(e) => log::warn!("{} take {}: {e}", t.name, k.number),
            }
        }
    }
    out
}

/// Every song folder in an album (folders that hold a `song.aquafire-studio.json`), by name.
pub fn album_songs(album_dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(album_dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.join(aquafire_studio_model::SONG_FILE).is_file()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_and_stem_names() {
        assert_eq!(title_from_zip_name("First Song Stems (121BPM).zip"), "First Song");
        assert_eq!(title_from_zip_name("Third Song (full) Stems (125.00000000000001BPM).zip"), "Third Song (full)");
        assert_eq!(title_from_zip_name("Mark Bowen 2.zip"), "Mark Bowen 2");
        assert_eq!(stem_name("0 Lead Vocals.wav"), "Lead Vocals");
        assert_eq!(stem_name("Breed Not Like Me (Cover) (Bass).wav"), "Bass");
    }

    #[test]
    fn import_a_small_zip() {
        let dir = std::env::temp_dir().join(format!("aquafire-studio-project-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Two one-second stems in a zip named like the real ones.
        let zip_path = dir.join("Test Song Stems (100BPM).zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut z = zip::ZipWriter::new(f);
            for name in ["0 Lead Vocals.wav", "2 Drums.wav"] {
                let wav_path = dir.join(name);
                write_wav(&wav_path, &Audio { sample_rate: 48_000, channels: vec![vec![0.1; 48_000], vec![0.1; 48_000]] }).unwrap();
                z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                std::io::copy(&mut File::open(&wav_path).unwrap(), &mut z).unwrap();
            }
            z.finish().unwrap();
        }
        let album = dir.join("Album");
        let (song_dir, song) = import_zip(&zip_path, &album).unwrap();
        assert_eq!(song.name, "Test Song");
        assert_eq!(song.bpm, 100.0);
        assert_eq!(song.tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["Drums", "Lead Vocals"]);
        assert!((song.length_s - 1.0).abs() < 1e-6);
        let loaded = load_tracks(&song_dir, &song).unwrap();
        assert_eq!(loaded[0].1.frames(), 48_000);
        assert_eq!(album_songs(&album), vec![song_dir]);
        let groups = find_stem_zips(&dir);
        assert_eq!(groups.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }
}

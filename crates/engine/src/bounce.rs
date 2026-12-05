//! Bouncing: the song, or each track on its own, rendered offline to WAV, FLAC or MP3 in a
//! folder the user chose. The settings, folder included, are remembered per album in
//! `<album>/bounce.json`, so the app and the assistant bounce to the same place.
//!
//! FLAC and MP3 go through the `flac` and `lame` encoders (in the Nix dev shell): Aquafire Studio
//! writes a temporary WAV next to the result and hands it over.

use crate::render::{self, RenderState};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

pub const FILE: &str = "bounce.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Format {
    #[serde(rename = "wav16")]
    Wav16,
    #[default]
    #[serde(rename = "wav24")]
    Wav24,
    #[serde(rename = "wav32f")]
    Wav32f,
    #[serde(rename = "flac16")]
    Flac16,
    #[serde(rename = "flac24")]
    Flac24,
    #[serde(rename = "mp3_320")]
    Mp3Cbr320,
    #[serde(rename = "mp3_v0")]
    Mp3V0,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    Wav,
    Flac,
    Mp3,
}

impl Format {
    pub fn container(self) -> Container {
        match self {
            Format::Wav16 | Format::Wav24 | Format::Wav32f => Container::Wav,
            Format::Flac16 | Format::Flac24 => Container::Flac,
            Format::Mp3Cbr320 | Format::Mp3V0 => Container::Mp3,
        }
    }
    pub fn ext(self) -> &'static str {
        match self.container() {
            Container::Wav => "wav",
            Container::Flac => "flac",
            Container::Mp3 => "mp3",
        }
    }
    /// The quality part of the name: "24-bit", "320 kbps".
    pub fn quality(self) -> &'static str {
        match self {
            Format::Wav16 | Format::Flac16 => "16-bit",
            Format::Wav24 | Format::Flac24 => "24-bit",
            Format::Wav32f => "32-bit float",
            Format::Mp3Cbr320 => "320 kbps",
            Format::Mp3V0 => "V0 (VBR)",
        }
    }
    pub fn label(self) -> String {
        format!("{} {}", self.ext().to_uppercase(), self.quality())
    }
    /// Bits per sample of the PCM it is written (or encoded) from. MP3 is fed 16-bit.
    fn bits(self) -> u16 {
        match self {
            Format::Wav24 | Format::Flac24 => 24,
            Format::Wav32f => 32,
            _ => 16,
        }
    }
    /// Whether the dither setting matters (it is applied going down to 16 bits).
    pub fn dithers(self) -> bool {
        self.bits() == 16
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Range {
    #[default]
    Song,
    Loop,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    /// Where bounces go. `None` until the user picks a folder.
    pub folder: Option<PathBuf>,
    pub format: Format,
    /// Output sample rate in Hz; 0 is the song's own.
    pub rate: u32,
    pub range: Range,
    /// One file per audible track (in a folder) instead of the mix.
    pub stems: bool,
    /// TPDF dither when going down to 16 bits.
    pub dither: bool,
    /// Peak-normalise to this level in dBFS; `None` leaves the level as mixed.
    pub normalize_db: Option<f32>,
}

impl Default for Options {
    fn default() -> Options {
        Options { folder: None, format: Format::default(), rate: 0, range: Range::Song, stems: false, dither: true, normalize_db: None }
    }
}

impl Options {
    pub fn load(album: &Path) -> Options {
        std::fs::read(album.join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub fn save(&self, album: &Path) -> Result<(), String> {
        let p = album.join(FILE);
        let body = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&p, body).map_err(|e| format!("{}: {e}", p.display()))
    }
}

/// What to render, from [`crate::Engine::bounce_job`]. The audio inside is shared, not copied.
pub struct Job {
    pub title: String,
    pub album: String,
    pub sample_rate: u32,
    pub start: u64,
    pub end: u64,
    /// "bars 9–17" when only the loop is bounced.
    pub range: Option<String>,
    pub stems: bool,
    /// File name (song or track) and what it renders.
    pub parts: Vec<(String, RenderState)>,
}

#[derive(Debug, Clone)]
pub struct Report {
    pub files: Vec<PathBuf>,
    /// The file, or the stems' folder.
    pub out: PathBuf,
    pub format: Format,
    pub rate: u32,
    pub seconds: f64,
    /// Highest peak written, dBFS.
    pub peak_db: f32,
    /// Gain the normalising added, dB (0 when the level was left as mixed).
    pub gain_db: f32,
    /// Frames the safety limiter caught (summed over the parts).
    pub overs: u64,
}

impl Report {
    pub fn summary(&self) -> String {
        let name = self.out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let what = if self.files.len() == 1 { name } else { format!("{} files in {name}", self.files.len()) };
        let s = self.seconds.max(0.0);
        let mut out = format!(
            "Bounced {what} · {} {} kHz · {}:{:04.1} · peak {:.1} dBFS",
            self.format.label(),
            format!("{:.1}", self.rate as f64 / 1000.0).trim_end_matches(".0"),
            (s / 60.0) as u32,
            s % 60.0,
            self.peak_db
        );
        if self.gain_db.abs() >= 0.05 {
            out += &format!(" (normalised {:+.1} dB)", self.gain_db);
        }
        if self.overs > 0 {
            out += &format!(" · the limiter caught {} frames: the mix is hot", self.overs);
        }
        out
    }
}

fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// A name that is safe as a file name.
fn safe(name: &str) -> String {
    let s: String = name.chars().map(|c| if c == '/' || c == '\\' || c.is_control() { '-' } else { c }).collect();
    let s = s.trim().trim_start_matches('.').to_string();
    if s.is_empty() { "Untitled".into() } else { s }
}

/// Today as YYYY-MM-DD in local time.
fn today() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as libc::time_t).unwrap_or(0);
    // SAFETY: localtime_r only writes the tm it is given.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&now, &mut tm) };
    format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
}

/// `dir/base.ext`, or `dir/base 2.ext`, `dir/base 3.ext`… so nothing is overwritten.
fn unique(dir: &Path, base: &str, ext: &str) -> PathBuf {
    let name = |n: u32| {
        let b = if n == 1 { base.to_string() } else { format!("{base} {n}") };
        dir.join(if ext.is_empty() { b } else { format!("{b}.{ext}") })
    };
    (1..).map(name).find(|p| !p.exists()).unwrap_or_else(|| name(1))
}

/// Renders the job into `o.folder` (it runs on a low-priority thread of its own). `progress`
/// goes from 0 to 1000.
pub fn run(job: &Job, o: &Options, progress: &AtomicU32) -> Result<Report, String> {
    std::thread::scope(|sc| {
        sc.spawn(|| {
            // Below the audio and the UI: a bounce must never make playback crackle.
            // SAFETY: changes only this thread's nice value.
            unsafe { libc::setpriority(libc::PRIO_PROCESS, libc::gettid() as libc::id_t, 19) };
            run_here(job, o, progress)
        })
        .join()
        .unwrap_or_else(|_| Err("the bounce crashed".into()))
    })
}

fn run_here(job: &Job, o: &Options, progress: &AtomicU32) -> Result<Report, String> {
    let folder = o.folder.clone().ok_or("choose a folder to bounce into first")?;
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let rate = if o.rate == 0 { job.sample_rate } else { o.rate };
    let frames = job.end - job.start;
    // Normalising stems needs the loudest one's peak before writing any (one gain for all, so
    // they still add up to the mix): that is a measuring pass first.
    let measure_first = o.normalize_db.is_some() && job.parts.len() > 1;
    let passes = if measure_first { 2 } else { 1 };
    let total = (frames * job.parts.len() as u64 * passes).max(1);
    let done = std::sync::atomic::AtomicU64::new(0);
    let render = |state: &RenderState| -> (Vec<Vec<f32>>, u64) {
        let base = done.load(Ordering::Relaxed);
        let (l, r, overs) = render::render_offline(state, job.start, job.end, true, &mut |n| {
            progress.store(((base + n) * 1000 / total) as u32, Ordering::Relaxed);
        });
        done.fetch_add(frames, Ordering::Relaxed);
        let ch = if rate == job.sample_rate { vec![l, r] } else { vec![resample(&l, job.sample_rate, rate), resample(&r, job.sample_rate, rate)] };
        (ch, overs)
    };
    let peak_of = |ch: &[Vec<f32>]| ch.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()));
    let gain_for = |peak: f32| match o.normalize_db {
        Some(db) if peak > 1e-6 => db_to_gain(db.min(0.0)) / peak,
        _ => 1.0,
    };
    let mut gain = None;
    if measure_first {
        let peak = job.parts.iter().map(|(_, s)| peak_of(&render(s).0)).fold(0.0f32, f32::max);
        gain = Some(gain_for(peak));
    }

    let range = job.range.as_ref().map(|r| format!(" ({})", r.replace('–', "-"))).unwrap_or_default();
    let base = format!("{}{range} {}", safe(&job.title), today());
    let ext = o.format.ext();
    let (out, dir) = if job.stems {
        let d = unique(&folder, &format!("{base} stems"), "");
        std::fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        (d.clone(), d)
    } else {
        (unique(&folder, &base, ext), folder.clone())
    };
    let mut files = Vec::new();
    let (mut peak_out, mut overs_all, mut gain_used) = (0.0f32, 0u64, 1.0f32);
    for (i, (name, state)) in job.parts.iter().enumerate() {
        let (mut ch, overs) = render(state);
        let g = gain.unwrap_or_else(|| gain_for(peak_of(&ch)));
        if g != 1.0 {
            ch.iter_mut().flatten().for_each(|x| *x *= g);
        }
        gain_used = g;
        peak_out = peak_out.max(peak_of(&ch));
        overs_all += overs;
        let path = if job.stems { unique(&dir, &format!("{:02} {}", i + 1, safe(name)), ext) } else { out.clone() };
        let title = if job.stems { format!("{} ({name})", job.title) } else { job.title.clone() };
        if let Err(e) = write(&path, &ch, rate, o.format, o.dither, &title, &job.album) {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        files.push(path);
    }
    progress.store(1000, Ordering::Relaxed);
    let to_db = |g: f32| if g > 1e-9 { 20.0 * g.log10() } else { -120.0 };
    Ok(Report { files, out, format: o.format, rate, seconds: frames as f64 / job.sample_rate.max(1) as f64, peak_db: to_db(peak_out), gain_db: to_db(gain_used), overs: overs_all })
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Polyphase windowed-sinc resampling for whole songs: the filter is worked out once per phase
/// (48 kHz → 44.1 kHz has 147), so each output sample is 64 multiply-adds.
pub fn resample(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    let g = gcd(from, to).max(1);
    let (up, down) = ((to / g) as usize, (from / g) as usize);
    if up > 4096 {
        return aquafire_studio_devices::conv::resample(x, from, to);
    }
    const HALF: usize = 32;
    let cutoff = (to as f64 / from as f64).min(1.0) * 0.96;
    // Phase p is output time t = k + p/up in input samples; taps at k - HALF + 1 ..= k + HALF.
    let table: Vec<[f32; 2 * HALF]> = (0..up)
        .map(|p| {
            let frac = p as f64 / up as f64;
            let mut taps = [0f32; 2 * HALF];
            for (j, tap) in taps.iter_mut().enumerate() {
                let d = frac - (j as f64 - HALF as f64 + 1.0);
                let sinc = if d.abs() < 1e-12 { cutoff } else { (std::f64::consts::PI * d * cutoff).sin() / (std::f64::consts::PI * d) };
                let w = 0.5 + 0.5 * (std::f64::consts::PI * d / HALF as f64).cos();
                *tap = (sinc * w) as f32;
            }
            taps
        })
        .collect();
    let n = (x.len() as u64 * up as u64).div_ceil(down as u64) as usize;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let pos = i as u64 * down as u64;
        let k = (pos / up as u64) as usize;
        let taps = &table[(pos % up as u64) as usize];
        let first = k as isize - HALF as isize + 1;
        let acc: f32 = if first >= 0 && k + HALF < x.len() {
            x[first as usize..=k + HALF].iter().zip(taps).map(|(a, b)| a * b).sum()
        } else {
            taps.iter().enumerate().map(|(j, b)| x.get((first + j as isize) as usize).filter(|_| first + j as isize >= 0).map_or(0.0, |a| a * b)).sum()
        };
        out.push(acc);
    }
    out
}

/// Writes one file in `format`, encoding through `flac`/`lame` where needed.
fn write(path: &Path, ch: &[Vec<f32>], rate: u32, format: Format, dither: bool, title: &str, album: &str) -> Result<(), String> {
    let dither = dither && format.dithers();
    if format.container() == Container::Wav {
        return write_pcm(path, ch, rate, format.bits(), dither);
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{stem}.part.wav"));
    write_pcm(&tmp, ch, rate, format.bits(), dither)?;
    let (tool, args): (&str, Vec<String>) = match format {
        Format::Mp3Cbr320 | Format::Mp3V0 => {
            let q = if format == Format::Mp3V0 { vec!["-V".into(), "0".into()] } else { vec!["-b".into(), "320".into(), "--cbr".into()] };
            let mut a: Vec<String> = vec!["--quiet".into(), "-q".into(), "0".into()];
            a.extend(q);
            a.extend(["--tt".into(), title.into(), "--tl".into(), album.into(), "--ta".into(), album.into()]);
            a.extend([tmp.display().to_string(), path.display().to_string()]);
            ("lame", a)
        }
        _ => (
            "flac",
            vec!["--best".into(), "--silent".into(), "-f".into(), format!("--tag=TITLE={title}"), format!("--tag=ALBUM={album}"), format!("--tag=ARTIST={album}"), "-o".into(), path.display().to_string(), tmp.display().to_string()],
        ),
    };
    let r = std::process::Command::new(tool).args(&args).stdin(std::process::Stdio::null()).output();
    let _ = std::fs::remove_file(&tmp);
    match r {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(format!("{tool} failed: {}", String::from_utf8_lossy(&o.stderr).trim())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(format!("the {} encoder ({tool}) isn't installed", format.ext().to_uppercase())),
        Err(e) => Err(format!("{tool}: {e}")),
    }
}

/// A WAV at 16 or 24 bits (TPDF-dithered if asked) or 32-bit float.
fn write_pcm(path: &Path, ch: &[Vec<f32>], rate: u32, bits: u16, dither: bool) -> Result<(), String> {
    let float = bits == 32;
    let spec = hound::WavSpec { channels: ch.len() as u16, sample_rate: rate, bits_per_sample: bits, sample_format: if float { hound::SampleFormat::Float } else { hound::SampleFormat::Int } };
    let err = |e: hound::Error| format!("{}: {e}", path.display());
    let mut w = hound::WavWriter::create(path, spec).map_err(err)?;
    let n = ch.iter().map(Vec::len).min().unwrap_or(0);
    let full = ((1u32 << (bits.min(31) - 1)) - 1) as f32;
    let mut rng = 0x9E37_79B9_7F4A_7C15u64;
    let mut noise = || {
        // xorshift: two uniform draws make triangular noise of ±1 LSB.
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 40) as f32 / (1u64 << 24) as f32
        };
        next() - next()
    };
    for i in 0..n {
        for c in ch {
            let x = c[i];
            if float {
                w.write_sample(x).map_err(err)?;
            } else {
                let d = if dither { noise() } else { 0.0 };
                let v = (x * full + d).round().clamp(-full - 1.0, full) as i32;
                w.write_sample(v).map_err(err)?;
            }
        }
    }
    w.finalize().map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{RenderClip, RenderTrack};
    use aquafire_studio_project::Audio;
    use std::sync::Arc;

    fn job(stems: bool) -> Job {
        let sr = 48_000u32;
        let tone = |a: f32| Arc::new(Audio { sample_rate: sr, channels: vec![(0..sr).map(|i| (i as f32 * 0.05).sin() * a).collect()] });
        let tr = |a, owner| RenderTrack { audio: tone(a), gain: 1.0, clips: vec![RenderClip::whole(sr as u64)], owner, pan: render::pan_gains(0.0, true) };
        let state = |tracks| RenderState { rides: Vec::new(), master: None, live_tones: Vec::new(), live_drums: Vec::new(), live_strips: Vec::new(), sample_rate: sr, length_frames: sr as u64, master_gain: 1.0, tracks, click: None, part: None, speed: 1.0, count_in: None, midi: Vec::new(), focus: None };
        let parts = if stems { vec![("Guitar".into(), state(vec![tr(0.25, 0)])), ("Bass".into(), state(vec![tr(0.125, 1)]))] } else { vec![("Song".into(), state(vec![tr(0.25, 0), tr(0.125, 1)]))] };
        Job { title: "Test Song".into(), album: "My Album".into(), sample_rate: sr, start: 0, end: sr as u64, range: None, stems, parts }
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aquafire-studio-bounce-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn writes_a_24_bit_wav_and_never_overwrites() {
        let d = dir("wav");
        let o = Options { folder: Some(d.clone()), ..Options::default() };
        let a = run(&job(false), &o, &AtomicU32::new(0)).unwrap();
        let b = run(&job(false), &o, &AtomicU32::new(0)).unwrap();
        assert_ne!(a.out, b.out, "the second bounce gets its own name");
        let r = hound::WavReader::open(&a.out).unwrap();
        assert_eq!((r.spec().bits_per_sample, r.spec().channels, r.spec().sample_rate, r.duration()), (24, 2, 48_000, 48_000));
        assert!((a.peak_db - 20.0 * (0.375f32 * std::f32::consts::FRAC_1_SQRT_2 * std::f32::consts::SQRT_2).log10()).abs() < 0.1, "peak {}", a.peak_db);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn stems_normalise_together_and_resample() {
        let d = dir("stems");
        let o = Options { folder: Some(d.clone()), format: Format::Wav16, rate: 44_100, stems: true, normalize_db: Some(-1.0), ..Options::default() };
        let r = run(&job(true), &o, &AtomicU32::new(0)).unwrap();
        assert_eq!(r.files.len(), 2);
        assert!((r.peak_db + 1.0).abs() < 0.1, "the loudest stem peaks at −1 dBFS: {}", r.peak_db);
        let peak = |p: &Path| hound::WavReader::open(p).unwrap().samples::<i32>().map(|s| s.unwrap().abs()).max().unwrap() as f32 / 32767.0;
        let (g, b) = (peak(&r.files[0]), peak(&r.files[1]));
        assert!((g / b - 2.0).abs() < 0.05, "one gain for all stems keeps their balance: {g} vs {b}");
        assert_eq!(hound::WavReader::open(&r.files[0]).unwrap().spec().sample_rate, 44_100);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn encodes_flac_and_mp3() {
        let d = dir("enc");
        for f in [Format::Flac24, Format::Mp3V0] {
            if std::process::Command::new(if f == Format::Flac24 { "flac" } else { "lame" }).arg("--version").output().is_err() {
                continue;
            }
            let o = Options { folder: Some(d.clone()), format: f, ..Options::default() };
            let r = run(&job(false), &o, &AtomicU32::new(0)).unwrap();
            assert_eq!(r.out.extension().unwrap(), f.ext());
            assert!(std::fs::metadata(&r.out).unwrap().len() > 1000);
        }
        let left: Vec<_> = std::fs::read_dir(&d).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().ends_with(".part.wav")).collect();
        assert!(left.is_empty(), "no temporary files left behind");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn resampling_keeps_a_tone_and_its_length() {
        let x: Vec<f32> = (0..48_000).map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48_000.0).sin() * 0.5).collect();
        let y = resample(&x, 48_000, 44_100);
        assert_eq!(y.len(), 44_100);
        let err = y[1000..43_000].iter().enumerate().map(|(i, v)| (v - (2.0 * std::f32::consts::PI * 1000.0 * (i + 1000) as f32 / 44_100.0).sin() * 0.5).abs()).fold(0.0f32, f32::max);
        assert!(err < 0.002, "{err}");
    }

    #[test]
    fn options_round_trip() {
        let d = dir("opts");
        std::fs::create_dir_all(&d).unwrap();
        let o = Options { folder: Some("/x/y".into()), format: Format::Mp3Cbr320, rate: 44_100, range: Range::Loop, stems: true, dither: false, normalize_db: Some(-0.3) };
        o.save(&d).unwrap();
        assert_eq!(Options::load(&d), o);
        let _ = std::fs::remove_dir_all(&d);
    }
}

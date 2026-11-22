//! The STAR/FIRE engine.
//!
//! Every change to a song goes through [`Engine::execute`] with a [`Command`]. Buttons,
//! hotkeys and the assistant all use the same commands, so all of them are undoable and the
//! assistant can do anything the UI can. Commands are serde enums: the assistant sends them as
//! JSON (`{"cmd":"set_tempo","bpm":121}`).
//!
//! The audio thread never touches the engine. It reads a [`render::RenderState`] snapshot (swapped
//! atomically after each change) and the lock-free [`render::Transport`].

pub mod bounce;
pub mod record;
pub mod render;
pub mod tone;

use arc_swap::ArcSwap;
use render::{RenderState, RenderTrack, Transport};
use serde::{Deserialize, Serialize};
use starfire_analysis as an;
use starfire_model::{Clip, Role, Section, Snap, Song, Source, SyncMode, SyncReport, Take, Track, clip_edit, fmt_position, same_line};
use starfire_project::{self as project, Audio};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no song is open")]
    NoSong,
    #[error("no track named “{0}”")]
    NoTrack(String),
    #[error("no section named “{0}”")]
    NoSection(String),
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Project(#[from] project::Error),
    #[error(transparent)]
    Model(#[from] starfire_model::Error),
}

/// Who made a change (shown in Recent changes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Who {
    You,
    Ai,
}

/// A place in the song: a bar number (33.5 is beat 3 of bar 33), or text such as
/// `"Chorus 1+2s"`, `"Chorus 1 end-4 beats"`, `"bar 33+500ms"`, `"1:23.5"` or `"83.5s"`.
/// See [`resolve_pos`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Pos {
    Bar(f64),
    At(String),
}

impl From<f64> for Pos {
    fn from(bar: f64) -> Pos {
        Pos::Bar(bar)
    }
}

/// Song time (seconds) of a position. Text is a base and any number of `+`/`-` offsets.
/// Bases: a bar (`33`, `bar 33.5`), a time (`83.5s`, `1:23.5`), a section (`Chorus 1`,
/// `Chorus 1 end`, `end of Chorus 1`), or `song end`. Offsets: `2s`, `500ms`, `1 bar`, `2 beats`.
pub fn resolve_pos(s: &Song, pos: &Pos) -> Result<f64, String> {
    let text = match pos {
        Pos::Bar(b) if b.is_finite() => return Ok(s.bar_to_s(*b)),
        Pos::Bar(_) => return Err("a bar must be a number".into()),
        Pos::At(t) => t.trim(),
    };
    // Offsets start at a + or - followed by a number ("Pre-Chorus" is a name, not an offset).
    let mut cuts = vec![];
    for (i, ch) in text.char_indices() {
        if i > 0 && (ch == '+' || ch == '-') && text[i + 1..].trim_start().starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            cuts.push(i);
        }
    }
    let base = text[..cuts.first().copied().unwrap_or(text.len())].trim();
    let mut t = base_s(s, base)?;
    for (k, &i) in cuts.iter().enumerate() {
        let end = cuts.get(k + 1).copied().unwrap_or(text.len());
        let sign = if text[i..].starts_with('-') { -1.0 } else { 1.0 };
        t += sign * offset_s(s, text[i + 1..end].trim())?;
    }
    Ok(t)
}

fn num_unit(text: &str) -> Option<(f64, String)> {
    let split = text.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(text.len());
    let n: f64 = text[..split].parse().ok()?;
    Some((n, text[split..].trim().to_lowercase()))
}

fn offset_s(s: &Song, text: &str) -> Result<f64, String> {
    let (n, unit) = num_unit(text).ok_or_else(|| format!("“{text}” is not an offset like 2s, 500ms, 1 bar or 2 beats"))?;
    Ok(match unit.as_str() {
        "s" | "sec" | "secs" | "second" | "seconds" => n,
        "ms" => n / 1000.0,
        "bar" | "bars" => n * s.bar_s(),
        "beat" | "beats" => n * s.beat_s(),
        _ => return Err(format!("“{text}” needs a unit: s, ms, bars or beats")),
    })
}

fn base_s(s: &Song, text: &str) -> Result<f64, String> {
    let low = text.to_lowercase();
    if let Some((n, unit)) = num_unit(low.strip_prefix("bar ").unwrap_or(&low).trim()) {
        match unit.as_str() {
            "" => return Ok(s.bar_to_s(n)),
            "s" | "sec" | "secs" | "seconds" => return Ok(n),
            "ms" => return Ok(n / 1000.0),
            _ => {}
        }
    }
    if let Some((m, rest)) = low.split_once(':')
        && let (Ok(m), Ok(sec)) = (m.trim().parse::<f64>(), rest.trim().parse::<f64>())
    {
        return Ok(m * 60.0 + sec);
    }
    if low == "song end" || low == "end of song" {
        return Ok(s.length_s);
    }
    if low == "song start" || low == "start of song" {
        return Ok(0.0);
    }
    let (name, end) = if let Some(n) = low.strip_suffix(" end") {
        (n.trim(), true)
    } else if let Some(n) = low.strip_prefix("end of ") {
        (n.trim(), true)
    } else if let Some(n) = low.strip_suffix(" start") {
        (n.trim(), false)
    } else if let Some(n) = low.strip_prefix("start of ") {
        (n.trim(), false)
    } else {
        (low.as_str(), false)
    };
    let sec = s.sections.iter().find(|x| x.name.to_lowercase() == name).ok_or_else(|| {
        let names: Vec<&str> = s.sections.iter().map(|x| x.name.as_str()).collect();
        format!("“{text}” is not a bar, a time or a section (sections: {})", names.join(", "))
    })?;
    Ok(s.bar_to_s(if end { sec.end_bar } else { sec.start_bar }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FadeDir {
    In,
    Out,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionEdge {
    Start,
    End,
}

/// What happens to a deleted section's bars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionGap {
    /// The section before it grows to cover them.
    MergePrevious,
    /// The section after it grows back to cover them.
    MergeNext,
    /// They stay, with no section (the audio is untouched).
    #[default]
    LeaveGap,
    /// They are taken out of the song: their audio goes and every later bar, section and clip
    /// moves up (a ripple delete).
    CloseGap,
}

/// Everything that can be done to a song. The doc comments are shown to the assistant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// Import a stem zip into the album (replaces the open song). `path` must be one of the listed zips.
    ImportZip { path: PathBuf },
    /// Open a song folder from the album.
    OpenSong { path: PathBuf },
    /// Re-run the drum analysis: measure the grid, set bar 1, mark sections.
    AnalyzeSync,
    /// Set the song tempo in BPM (fixed tempo).
    SetTempo { bpm: f64 },
    /// Put bar 1 at this time in the audio, in seconds.
    SetBar1 { seconds: f64 },
    /// Move bar 1 by this many milliseconds (negative is earlier).
    NudgeBar1 { ms: f64 },
    /// Set a track's level in dB (0 is unity).
    SetGain { track: String, db: f32 },
    /// Set a track's left/right position: −1 hard left, 0 centre, +1 hard right.
    SetPan { track: String, pan: f32 },
    SetMute { track: String, on: bool },
    SetSolo { track: String, on: bool },
    /// Replace all sections. Bars are 1-based; `end_bar` is exclusive; sections must not overlap.
    SetSections { sections: Vec<Section> },
    RenameSection { from: String, to: String },
    /// Change the song's title (its folder keeps its name).
    RenameSong { name: String },
    /// Slice the section that holds `at_bar` in two there, moved to the nearest `snap` line
    /// (default: the nearest beat). The first part keeps its name; the second part is a new
    /// section called `name`.
    SplitSection { at_bar: Pos, name: String, #[serde(default)] snap: Snap },
    /// Move the start or end of the named section to `to_bar`, moved to the nearest `snap` line
    /// (default: the nearest beat). A neighbour that shares that border moves with it.
    MoveSectionEdge { name: String, edge: SectionEdge, to_bar: Pos, #[serde(default)] snap: Snap },
    /// Delete the named section; `then` says what happens to its bars.
    DeleteSection { name: String, #[serde(default)] then: SectionGap },
    /// Set the master level in dB (default -6 for headroom; the master has a safety limiter).
    SetMasterGain { db: f32 },
    /// Turn the click on or off.
    SetClick { on: bool },
    SetClickGain { db: f32 },
    /// Loop `start_bar..end_bar` (end exclusive; fractional bars are beats, 16.75 = beat 4 of
    /// bar 16 in 4/4) during playback.
    SetLoop { start_bar: f64, end_bar: f64 },
    /// Loop the named section.
    LoopSection { name: String },
    ClearLoop,
    /// Move the playhead. Every position below is a [`Pos`]: a bar or text like "Chorus 1+2s".
    Locate { bar: Pos },
    Play,
    Stop,
    /// Split the track's clip at a position. `track` may be "all".
    SplitClip { track: String, bar: Pos },
    /// Remove the audio from `start_bar` to `end_bar`, leaving a gap. `track` may be "all".
    CutRegion { track: String, start_bar: Pos, end_bar: Pos },
    /// Mute (or unmute) the audio from `start_bar` to `end_bar`; the clip stays, silent.
    /// `track` may be "all".
    MuteRegion { track: String, start_bar: Pos, end_bar: Pos, on: bool },
    /// Move the edges of the clip that plays at `at_bar`. Leave out an edge to keep it.
    /// A clip can't grow past its file or into its neighbours.
    TrimClip {
        track: String,
        at_bar: Pos,
        #[serde(default)]
        start_bar: Option<Pos>,
        #[serde(default)]
        end_bar: Option<Pos>,
    },
    /// Set the fade-in and/or fade-out of the clip at `at_bar`, in milliseconds (0 removes).
    SetFades {
        track: String,
        at_bar: Pos,
        #[serde(default)]
        fade_in_ms: Option<f64>,
        #[serde(default)]
        fade_out_ms: Option<f64>,
    },
    /// Fade anywhere, not only at a clip edge, and clip out the audio beyond it. `out`: full level
    /// at `from`, silence at `to`, and the audio removed until `silent_until` (default: the end of
    /// that section). `in`: removed from `silent_from` (default: the section's start), silence at
    /// `from`, full at `to`.
    /// `track` may be "all".
    Fade {
        track: String,
        direction: FadeDir,
        from: Pos,
        to: Pos,
        #[serde(default)]
        silent_until: Option<Pos>,
        #[serde(default)]
        silent_from: Option<Pos>,
    },
    /// Level of the clip at `at_bar`, in dB (0 is unity).
    SetClipGain { track: String, at_bar: Pos, db: f32 },
    /// Remove the whole clip at `at_bar`.
    DeleteClip { track: String, at_bar: Pos },
    /// Undo all clip edits on a track: the whole file plays again. `track` may be "all".
    RestoreTrack { track: String },
    /// Record: adds an empty track at the right and arms it. `kind` is guitar (default), bass
    /// or vocal.
    AddTrack { name: String, #[serde(default)] kind: Option<String> },
    /// Rename a track.
    RenameTrack { track: String, name: String },
    /// Remove a track from the song (its files stay on disk, so undo brings it back).
    DeleteTrack { track: String },
    /// Merge tracks into one new track: their audio as it plays (clips, fades, level and pan,
    /// heard even if muted) bounced to a file in the song's audio folder. The originals are
    /// removed (or only muted with `keep_originals`). One undo step.
    MergeTracks {
        tracks: Vec<String>,
        name: String,
        #[serde(default)]
        keep_originals: bool,
    },
    /// Put tracks into a group (a folder with its own mute, solo, level and pan over its
    /// tracks), making the group if there is none of that name. Grouped tracks sit side by side;
    /// added ones go after the group's last track. A track moves out of any group it was in.
    GroupTracks { tracks: Vec<String>, group: String },
    /// Take tracks out of their group (an emptied group goes away).
    UngroupTracks { tracks: Vec<String> },
    /// Change a group: any of its name, level (dB, added to each track's), pan (a balance,
    /// −1…+1), mute, solo, and folded (shown as one column).
    SetGroup {
        group: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        db: Option<f32>,
        #[serde(default)]
        pan: Option<f32>,
        #[serde(default)]
        mute: Option<bool>,
        #[serde(default)]
        solo: Option<bool>,
        #[serde(default)]
        folded: Option<bool>,
    },
    /// Remove a group; its tracks stay, ungrouped, with their own settings.
    DeleteGroup { group: String },
    /// Record: arms a track (one at a time) so Record records onto it; null disarms.
    Arm { track: Option<String> },
    /// Record: starts recording on the armed track, after the count-in. With a loop it starts at
    /// the loop and every pass is a new take; without one it records from the playhead until
    /// stop. Sent while recording, it stops.
    Record,
    /// Record: the take (by its number) plays where it was recorded, replacing what was there.
    PickTake { track: String, take: u32 },
    /// Record: removes a take from the song (its files stay on disk, so undo brings it back).
    DeleteTake { track: String, take: u32 },
    /// Record: plays one take on its own, once, from where it starts.
    ListenTake { track: String, take: u32 },
    /// Practice: bars of click (0–4) before playback starts; `each_pass` also counts in before
    /// every pass of the loop. Practice settings apply only in Practice mode and are not undone.
    SetCountIn { bars: u32, #[serde(default)] each_pass: Option<bool> },
    /// Practice: the track being learnt or replaced ("none" for no part).
    SetPracticePart { track: String },
    /// Practice: the part's level while practising, in dB (-60 or lower is silent; 0 is as mixed).
    SetPartLevel { db: f32 },
    /// Practice: playback speed in percent (50–100); the pitch stays.
    SetSpeed { percent: f64 },
    /// Practice A/B: `on` plays the part at its mix level to compare; `off` dims it again.
    ComparePart { on: bool },
    /// Tone: change one setting of the current guitar tone. `path` names it: `input_db`,
    /// `output_db`, `gate.on|threshold_db|hold_ms|release_ms`, `compressor.on|threshold_db|ratio|attack_ms|release_ms|level_db|blend`,
    /// `boost.on|level_db|tight_hz|mid_db`, `phaser.on|rate_hz|depth|feedback|mix`,
    /// `pedal.on|input_db|output_db|level`, `amp.on|input_db|output_db|level` (level is
    /// `raw`, `normalized` or `calibrated`), `eq.on|low_cut_hz|bass_db|mid_db|mid_hz|treble_db|high_cut_hz`,
    /// `cab.on|blend` (0 = IR A, 1 = IR B), `delay.on|beats|feedback|mix|high_cut_hz` (beats:
    /// 0.75 is a dotted eighth), `reverb.on|size|damping|mix`, `favourite`, `notes`. Tone
    /// changes are saved at once and are not undo steps.
    SetTone { path: String, value: serde_json::Value },
    /// Tone: load a NAM capture (`.nam`) into the `amp` or `pedal` slot; "none" empties it.
    /// A bare file name is looked for in the album's amps folder.
    LoadCapture { slot: String, path: String },
    /// Tone: load a cab impulse response (`.wav`) into slot `a` or `b`; "none" empties it.
    /// Two IRs are blended by `cab.blend`, time-aligned and level-matched.
    LoadCab { slot: String, path: String },
    /// Tone: switch to a saved tone by name.
    OpenTone { name: String },
    /// Tone: start a new tone; `copy` starts it from the current one instead of defaults.
    NewTone { name: String, #[serde(default)] copy: bool },
    RenameTone { name: String },
    /// Hear the guitar through the tone (`on`), at `db` (0 is unity).
    SetMonitor { #[serde(default)] on: Option<bool>, #[serde(default)] db: Option<f32> },
    /// The interface's level at 0 dBFS in dBu (the Scarlett's instrument input at minimum gain
    /// is about +12). With it, calibrated captures hear the guitar as hard as the real amp
    /// did. null clears it.
    SetInterfaceLevel { dbu: Option<f32> },
    /// Bounce the song to an audio file in the folder chosen in Mix mode. Anything not given
    /// uses the saved bounce settings.
    Bounce {
        #[serde(default)]
        range: Option<bounce::Range>,
        #[serde(default)]
        stems: Option<bool>,
        #[serde(default)]
        format: Option<bounce::Format>,
        #[serde(default)]
        rate: Option<u32>,
        /// Peak level to normalise to (dBFS); a number above 0 leaves the level as mixed.
        #[serde(default)]
        normalize_db: Option<f32>,
    },
}

impl Command {
    /// Transport and loop commands are not song edits: no undo entry.
    fn is_edit(&self) -> bool {
        !matches!(self, Command::Locate { .. } | Command::Play | Command::Stop | Command::Arm { .. } | Command::Record | Command::ListenTake { .. } | Command::SetLoop { .. } | Command::LoopSection { .. } | Command::ClearLoop | Command::OpenSong { .. } | Command::ComparePart { .. } | Command::Bounce { .. }) && !self.is_setting() && !self.is_tone()
    }
    /// Guitar tone and rig commands: they need no song and are saved to the tone, not undone.
    pub fn is_tone(&self) -> bool {
        matches!(self, Command::SetTone { .. } | Command::LoadCapture { .. } | Command::LoadCab { .. } | Command::OpenTone { .. } | Command::NewTone { .. } | Command::RenameTone { .. } | Command::SetMonitor { .. } | Command::SetInterfaceLevel { .. })
    }
    /// Practice settings: saved with the song but not undo steps.
    fn is_setting(&self) -> bool {
        matches!(self, Command::SetCountIn { .. } | Command::SetPracticePart { .. } | Command::SetPartLevel { .. } | Command::SetSpeed { .. })
    }
}

/// One row of Recent changes.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub who: Who,
    pub label: String,
    before: Arc<Song>,
}

/// A [`Change`] written to disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedChange {
    pub who: Who,
    pub label: String,
    pub before: Song,
}

/// What the assistant and the Sync card need about the open song.
#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub song: String,
    pub bpm: f64,
    pub bar1_offset_s: f64,
    pub bars: u32,
    pub tracks: Vec<String>,
    pub sections: Vec<Section>,
    pub sync: Option<SyncReport>,
    /// Edited tracks only: their clips in bars ("Guitar: bars 1–33, 41–150 (muted), fade out 200 ms").
    /// A track not listed plays its whole file.
    pub clips: Vec<String>,
    /// The waveform as text: each track's loudness on every beat, as it plays now (after cuts,
    /// mutes, fades and clip gain). See [`LEVEL_LEGEND`].
    pub levels: Vec<LevelMap>,
    pub level_legend: &'static str,
    /// Which stems play in each 4-bar phrase, e.g. "bars 17–20: drums bass guitar leadvocal".
    pub activity: Vec<String>,
    pub loop_bars: Option<(f64, f64)>,
    pub practice: PracticeSummary,
}

/// Practice settings as the assistant sees them.
#[derive(Debug, Clone, Serialize)]
pub struct PracticeSummary {
    /// Whether Practice mode is showing (the settings only apply then).
    pub active: bool,
    pub count_in_bars: u32,
    pub count_in_each_pass: bool,
    pub part: Option<String>,
    pub part_db: f32,
    pub speed_percent: f64,
    pub comparing: bool,
}

/// One track's per-beat loudness, 8 bars per line ("bars 1–8: .... 3355 6777 …").
#[derive(Debug, Clone, Serialize)]
pub struct LevelMap {
    pub track: String,
    /// Loudest beat, dBFS RMS.
    pub peak_db: f32,
    pub lines: Vec<String>,
}

pub const LEVEL_LEGEND: &str = "One character per beat, a space between bars. '.' is silence (below -54 dBFS RMS); 1-9 rise in 6 dB steps (1 = -54..-48 dBFS, 9 = -6 dBFS or louder). A run of dots is a gap; a jump from '.' to a high digit is an entry or a hit.";

pub struct Engine {
    album_dir: PathBuf,
    song_dir: Option<PathBuf>,
    song: Option<Arc<Song>>,
    audio: HashMap<u32, Arc<Audio>>,
    history: Vec<Change>,
    /// The last level change (track name, when, history length after it): a fader drag sends
    /// many, and those close together on one track become one undo step.
    last_gain: Option<(String, std::time::Instant, usize)>,
    /// Observations for the "STAR/FIRE noticed" card.
    pub notes: Vec<String>,
    activity: Option<an::Activity>,
    loop_bars: Option<(f64, f64)>,
    render: Arc<ArcSwap<RenderState>>,
    transport: Arc<Transport>,
    /// When false, edits change the song in memory only (tests and diagnostics).
    autosave: bool,
    /// Practice mode is showing: the practice settings apply.
    practicing: bool,
    /// The guitar tone and its gear.
    pub tone: tone::ToneRig,
    /// Practice A/B: the part plays at its mix level for now.
    comparing: bool,
    /// Recorded audio by (track, take id).
    takes: HashMap<(u32, u32), Arc<Audio>>,
    /// The track Record records onto.
    armed: Option<u32>,
    recorder: Option<record::Recorder>,
    rec: Option<Recording>,
    /// Record mode is showing: the count-in applies there too.
    record_mode: bool,
    audition: Option<Audition>,
}

/// A recording run in progress.
#[derive(Debug, Clone, Copy)]
struct Recording {
    track: u32,
    /// When the transport was first seen stopped (the tail is still coming in).
    stopped_at: Option<std::time::Instant>,
}

/// Listen: one take alone, until it ends.
#[derive(Debug, Clone, Copy)]
struct Audition {
    track: u32,
    take: u32,
    end_frame: u64,
}

/// What Record shows and the assistant reads.
#[derive(Debug, Clone, Serialize)]
pub struct RecordSummary {
    pub armed: Option<String>,
    pub recording: bool,
    /// "Rhythm L take 2: bars 9–17, 16.0 s (plays)".
    pub takes: Vec<String>,
}

impl Engine {
    pub fn new(album_dir: PathBuf) -> Engine {
        Engine {
            album_dir: album_dir.clone(),
            song_dir: None,
            song: None,
            audio: HashMap::new(),
            history: Vec::new(),
            last_gain: None,
            notes: Vec::new(),
            activity: None,
            loop_bars: None,
            render: Arc::new(ArcSwap::from_pointee(RenderState::default())),
            transport: Arc::new(Transport::default()),
            autosave: true,
            tone: tone::ToneRig::new(album_dir.clone(), true),
            practicing: false,
            comparing: false,
            takes: HashMap::new(),
            armed: None,
            recorder: None,
            rec: None,
            record_mode: false,
            audition: None,
        }
    }

    /// Connects the recorder (its capture side goes to the audio thread).
    pub fn attach_recorder(&mut self, r: record::Recorder) {
        self.recorder = Some(r);
    }
    /// Record mode shown or left: the count-in applies there as in Practice.
    pub fn set_record_mode(&mut self, on: bool) {
        if self.record_mode != on {
            self.record_mode = on;
            self.publish();
        }
    }
    pub fn armed(&self) -> Option<u32> {
        self.armed
    }
    /// The track being recorded onto now (from Record until the tail is in).
    pub fn recording(&self) -> Option<u32> {
        self.rec.map(|r| r.track)
    }
    /// The number of the take being written right now.
    pub fn live_take(&self) -> Option<u32> {
        self.recorder.as_ref().and_then(|r| r.live_take())
    }
    pub fn take_audio(&self, track: u32, take: u32) -> Option<&Arc<Audio>> {
        self.takes.get(&(track, take))
    }
    /// The take playing alone (Listen), as (track, take id).
    pub fn auditioning(&self) -> Option<(u32, u32)> {
        self.audition.map(|a| (a.track, a.take))
    }

    /// Call often (every UI frame): files finished takes into the song, ends a recording once its
    /// tail is in and a Listen once its take is over. Returns messages for the status line.
    pub fn poll(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let events = self.recorder.as_ref().map(|r| r.poll()).unwrap_or_default();
        for e in events {
            match e {
                record::Event::Take(t) => match self.add_take(t) {
                    Ok(m) => out.push(m),
                    Err(e) => out.push(format!("Recording: {e}")),
                },
                record::Event::Error(e) => out.push(format!("Recording: {e}")),
            }
        }
        if let Some(r) = &mut self.rec {
            if self.transport.playing() {
                r.stopped_at = None;
            } else {
                let t0 = *r.stopped_at.get_or_insert_with(std::time::Instant::now);
                // A round trip plus the writer's poll: well under this.
                if t0.elapsed() > std::time::Duration::from_millis(250) {
                    self.transport.set_recording(false);
                    if let Some(rc) = &self.recorder {
                        rc.stop();
                    }
                    self.rec = None;
                    self.publish();
                }
            }
        }
        if let Some(a) = self.audition
            && (!self.transport.playing() || self.transport.position() >= a.end_frame)
        {
            self.transport.set_playing(false);
            self.audition = None;
            self.publish();
        }
        out
    }

    /// Files a finished take: added to its track and, unless it is a short last pass, played.
    fn add_take(&mut self, d: record::TakeDone) -> Result<String, Error> {
        let s = self.song.clone().ok_or(Error::NoSong)?;
        let t = s.track(d.track).ok_or_else(|| Error::NoTrack(d.track.to_string()))?;
        let sr = s.sample_rate as f64;
        let id = t.takes.iter().map(|k| k.id).max().unwrap_or(0) + 1;
        let take = Take {
            id,
            number: d.number,
            group: d.group,
            file: d.file,
            di: Some(d.di),
            start_s: d.start_frame as f64 / sr,
            len_s: d.frames as f64 / sr,
            tone: self.tone.rig.tone.clone().unwrap_or_default(),
            peak_db: d.peak_db,
        };
        let longest = t.group(d.group).map(|k| k.len_s).fold(take.len_s, f64::max);
        let pick = take.len_s >= longest * 0.9;
        let (a, b) = (self.bar_of(take.start_s), self.bar_of(take.end_s()));
        let mut label = format!("{}: take {} recorded (bars {a}–{b})", t.name, take.number);
        if !pick {
            label.push_str(", a short last pass: the full one before it still plays");
        }
        self.takes.insert((d.track, id), d.audio);
        let before = s.clone();
        let track = d.track;
        self.edit(|song| {
            let t = song.track_mut(track).unwrap();
            if pick {
                clip_edit::place(t.clips.get_or_insert_with(Vec::new), Clip::of_take(&take));
            }
            t.takes.push(take);
            Ok(())
        })?;
        self.commit(Who::You, &label, before)?;
        Ok(label)
    }

    /// Saves an edit made outside [`Engine::execute`] and gives it an undo entry.
    fn commit(&mut self, who: Who, label: &str, before: Arc<Song>) -> Result<(), Error> {
        if let (Some(s), Some(dir), true) = (&self.song, &self.song_dir, self.autosave) {
            s.save(dir)?;
        }
        self.history.push(Change { who, label: label.to_string(), before });
        self.publish();
        Ok(())
    }

    /// A take on a track by its number.
    fn take_by_number(&self, track: &str, number: u32) -> Result<(u32, Take), Error> {
        let s = self.song.as_ref().ok_or(Error::NoSong)?;
        let id = Self::find_track(s, track)?;
        let t = s.track(id).unwrap();
        let k = t.takes.iter().find(|k| k.number == number).ok_or_else(|| Error::Invalid(format!("{} has no take {number}", t.name)))?;
        Ok((id, k.clone()))
    }

    /// Takes as the assistant and the Record cards see them.
    pub fn record_summary(&self) -> RecordSummary {
        let Some(s) = &self.song else { return RecordSummary { armed: None, recording: false, takes: Vec::new() } };
        let takes = s
            .tracks
            .iter()
            .flat_map(|t| {
                t.takes.iter().map(move |k| {
                    let plays = if t.picked(k.id) { " (plays)" } else { "" };
                    format!("{} take {}: bars {}–{}, {:.1} s{plays}", t.name, k.number, fmt_bar(s.s_to_bar(k.start_s)), fmt_bar(s.s_to_bar(k.end_s())), k.len_s)
                })
            })
            .collect();
        RecordSummary { armed: self.armed.and_then(|id| s.track(id)).map(|t| t.name.clone()), recording: self.rec.is_some(), takes }
    }

    /// Practice mode shown or left: the count-in, part level and speed apply only while it is.
    pub fn set_practicing(&mut self, on: bool) {
        if self.practicing != on {
            self.practicing = on;
            self.publish();
        }
    }
    pub fn practicing(&self) -> bool {
        self.practicing
    }
    pub fn comparing(&self) -> bool {
        self.comparing
    }

    /// Stops edits from being written to disk (for test and diagnostic runs).
    pub fn set_autosave(&mut self, on: bool) {
        self.autosave = on;
        self.tone.autosave = on;
    }

    pub fn album_dir(&self) -> &Path {
        &self.album_dir
    }
    pub fn song(&self) -> Option<&Arc<Song>> {
        self.song.as_ref()
    }
    pub fn song_dir(&self) -> Option<&Path> {
        self.song_dir.as_deref()
    }
    pub fn audio(&self, track: u32) -> Option<&Arc<Audio>> {
        self.audio.get(&track)
    }
    pub fn history(&self) -> &[Change] {
        &self.history
    }

    /// The undo history in a form that can be written out (for restarting into a new build
    /// without losing it).
    pub fn export_history(&self) -> Vec<SavedChange> {
        self.history.iter().map(|c| SavedChange { who: c.who, label: c.label.clone(), before: (*c.before).clone() }).collect()
    }

    /// Puts back a history from [`Engine::export_history`] (after the same song was opened).
    pub fn import_history(&mut self, v: Vec<SavedChange>) {
        self.history = v.into_iter().map(|c| Change { who: c.who, label: c.label, before: Arc::new(c.before) }).collect();
    }
    pub fn loop_bars(&self) -> Option<(f64, f64)> {
        self.loop_bars
    }
    /// Shared with the audio thread.
    pub fn render_state(&self) -> Arc<ArcSwap<RenderState>> {
        self.render.clone()
    }
    pub fn transport(&self) -> Arc<Transport> {
        self.transport.clone()
    }
    pub fn activity(&self) -> Option<&an::Activity> {
        self.activity.as_ref()
    }

    /// Runs one command. Edits are saved to disk and get an undo entry labelled for Recent changes.
    pub fn execute(&mut self, cmd: Command, who: Who) -> Result<String, Error> {
        if cmd.is_tone() {
            return self.apply_tone(&cmd);
        }
        let before = self.song.clone();
        let label = self.apply(&cmd)?;
        if cmd.is_setting() || matches!(cmd, Command::ComparePart { .. }) {
            if let (Some(s), Some(dir), true, true) = (&self.song, &self.song_dir, self.autosave, cmd.is_setting()) {
                s.save(dir)?;
            }
            self.publish();
        } else if cmd.is_edit() {
            if let (Some(s), Some(dir)) = (&self.song, &self.song_dir) {
                let changed = before.as_ref().is_none_or(|b| !Arc::ptr_eq(b, s));
                if changed {
                    // Always save: an import analyses a song that had no "before" at all.
                    if self.autosave {
                        s.save(dir)?;
                    }
                    // Loading a song is not undoable (its audio changed too); edits are.
                    let loads_song = matches!(cmd, Command::ImportZip { .. } | Command::OpenSong { .. });
                    if let (Some(b), false) = (before, loads_song) {
                        let gain_of = match &cmd {
                            Command::SetGain { track, .. } => Some(format!("gain:{}", track.to_lowercase())),
                            Command::SetPan { track, .. } => Some(format!("pan:{}", track.to_lowercase())),
                            Command::SetGroup { group, db: Some(_), name: None, pan: None, mute: None, solo: None, folded: None } => Some(format!("gdb:{}", group.to_lowercase())),
                            Command::SetGroup { group, pan: Some(_), name: None, db: None, mute: None, solo: None, folded: None } => Some(format!("gpan:{}", group.to_lowercase())),
                            _ => None,
                        };
                        let merge = matches!((&gain_of, &self.last_gain), (Some(g), Some((lg, at, n))) if g == lg && at.elapsed().as_secs_f32() < 1.5 && *n == self.history.len());
                        match self.history.last_mut() {
                            Some(last) if merge => last.label = label.clone(),
                            _ => self.history.push(Change { who, label: label.clone(), before: b }),
                        }
                        self.last_gain = gain_of.map(|g| (g, std::time::Instant::now(), self.history.len()));
                    }
                }
            }
            self.publish();
        }
        Ok(label)
    }

    /// Undoes the most recent change.
    pub fn undo(&mut self) -> Option<String> {
        let c = self.history.pop()?;
        // Practice settings are not undone: keep the current ones.
        let mut before = c.before;
        if let Some(now) = &self.song
            && now.practice != before.practice
        {
            Arc::make_mut(&mut before).practice = now.practice.clone();
        }
        self.song = Some(before);
        if let (Some(s), Some(dir)) = (&self.song, &self.song_dir)
            && let Err(e) = s.save(dir) {
                log::error!("saving after undo: {e}");
            }
        self.recompute_activity();
        self.publish();
        Some(c.label)
    }

    fn edit<R>(&mut self, f: impl FnOnce(&mut Song) -> Result<R, Error>) -> Result<R, Error> {
        let s = self.song.as_mut().ok_or(Error::NoSong)?;
        let mut next = (**s).clone();
        let r = f(&mut next)?;
        next.tidy_groups();
        *s = Arc::new(next);
        Ok(r)
    }

    fn find_group(song: &Song, name: &str) -> Result<u32, Error> {
        let n = name.trim().to_lowercase();
        song.groups
            .iter()
            .find(|g| g.name.to_lowercase() == n || g.id.to_string() == n)
            .or_else(|| (!n.is_empty()).then(|| song.groups.iter().find(|g| g.name.to_lowercase().contains(&n))).flatten())
            .map(|g| g.id)
            .ok_or_else(|| Error::Invalid(format!("there is no group called {name}{}", if song.groups.is_empty() { String::new() } else { format!(" (groups: {})", song.groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>().join(", ")) })))
    }

    fn find_track(song: &Song, name: &str) -> Result<u32, Error> {
        let n = name.trim().to_lowercase();
        song.tracks
            .iter()
            .find(|t| t.name.to_lowercase() == n || t.id.to_string() == n)
            .or_else(|| song.tracks.iter().find(|t| t.name.to_lowercase().contains(&n)))
            .map(|t| t.id)
            .ok_or_else(|| Error::NoTrack(name.to_string()))
    }

    /// Track ids for a name, or every track for "all".
    fn find_tracks(song: &Song, name: &str) -> Result<Vec<u32>, Error> {
        if name.trim().eq_ignore_ascii_case("all") {
            return Ok(song.tracks.iter().map(|t| t.id).collect());
        }
        Ok(vec![Self::find_track(song, name)?])
    }

    /// File length of a track, seconds.
    fn file_len(&self, id: u32) -> f64 {
        self.audio.get(&id).map(|a| a.seconds()).unwrap_or(0.0)
    }

    fn who_label(song: &Song, ids: &[u32]) -> String {
        if ids.len() == song.tracks.len() && ids.len() > 1 {
            "All tracks".into()
        } else {
            ids.iter().filter_map(|id| song.track(*id)).map(|t| t.name.clone()).collect::<Vec<_>>().join(", ")
        }
    }

    /// Runs a clip edit on each named track; fails if it changed nothing anywhere.
    fn edit_clips(&mut self, track: &str, nothing: &str, mut f: impl FnMut(&mut Vec<Clip>, &Song) -> usize) -> Result<String, Error> {
        let s = self.song.as_ref().ok_or(Error::NoSong)?;
        let ids = Self::find_tracks(s, track)?;
        let label = Self::who_label(s, &ids);
        let changed = self.edit(|song| {
            let snapshot = song.clone();
            let mut n = 0;
            for id in &ids {
                let t = song.track_mut(*id).unwrap();
                let clips = t.clips.get_or_insert_with(Vec::new);
                n += f(clips, &snapshot);
            }
            Ok(n)
        })?;
        if changed == 0 {
            return Err(Error::Invalid(nothing.to_string()));
        }
        Ok(label)
    }

    /// The clip at a position on one track, for the single-clip commands.
    fn clip_at(&self, track: &str, at: &Pos) -> Result<(u32, usize), Error> {
        let at = self.pos_s(at)?;
        let s = self.song.as_ref().ok_or(Error::NoSong)?;
        let id = Self::find_track(s, track)?;
        let t = s.track(id).unwrap();
        // Allow a beat of slack, so "the clip at bar 33" finds one that starts on beat 1.1.
        clip_edit::at(t.clips(), at, s.beat_s()).map(|i| (id, i)).ok_or_else(|| Error::Invalid(format!("{} has no clip at bar {}", t.name, self.bar_of(at))))
    }

    fn apply_tone(&mut self, cmd: &Command) -> Result<String, Error> {
        let t = &mut self.tone;
        match cmd {
            Command::SetTone { path, value } => t.set(path, value),
            Command::LoadCapture { slot, path } => t.load_capture(slot, path),
            Command::LoadCab { slot, path } => t.load_cab(slot, path),
            Command::OpenTone { name } => t.open(name),
            Command::NewTone { name, copy } => t.new_tone(name, *copy),
            Command::RenameTone { name } => t.rename(name),
            Command::SetMonitor { on, db } => t.set_monitor(*on, *db),
            Command::SetInterfaceLevel { dbu } => t.set_interface_level(*dbu),
            _ => unreachable!("not a tone command"),
        }
    }

    fn apply(&mut self, cmd: &Command) -> Result<String, Error> {
        Ok(match cmd {
            Command::ImportZip { path } => {
                let (dir, song) = project::import_zip(path, &self.album_dir)?;
                let n = song.tracks.len();
                self.open_loaded(dir, song)?;
                self.analyze_sync()?;
                format!("Imported {n} stems from {}", path.file_name().and_then(|f| f.to_str()).unwrap_or("zip"))
            }
            Command::OpenSong { path } => {
                let song = Song::load(path)?;
                let name = song.name.clone();
                self.open_loaded(path.clone(), song)?;
                format!("Opened {name}")
            }
            Command::AnalyzeSync => self.analyze_sync()?,
            Command::SetTempo { bpm } => {
                if !(30.0..=300.0).contains(bpm) {
                    return Err(Error::Invalid(format!("tempo {bpm} is outside 30–300 BPM")));
                }
                self.edit(|s| {
                    s.bpm = *bpm;
                    Ok(())
                })?;
                format!("Tempo {bpm:.2} BPM")
            }
            Command::SetBar1 { seconds } => {
                self.edit(|s| {
                    s.bar1_offset_s = seconds.max(0.0);
                    Ok(())
                })?;
                format!("Bar 1 at {seconds:.3} s")
            }
            Command::NudgeBar1 { ms } => {
                let v = self.edit(|s| {
                    s.bar1_offset_s = (s.bar1_offset_s + ms / 1000.0).max(0.0);
                    Ok(s.bar1_offset_s)
                })?;
                format!("Bar 1 nudged {ms:+.0} ms → {v:.3} s")
            }
            Command::SetGain { track, db } => {
                let name = self.edit(|s| {
                    let id = Self::find_track(s, track)?;
                    let t = s.track_mut(id).unwrap();
                    t.gain_db = db.clamp(-96.0, 12.0);
                    Ok(t.name.clone())
                })?;
                format!("{name} {db:+.1} dB")
            }
            Command::SetPan { track, pan } => {
                let (name, p) = self.edit(|s| {
                    let id = Self::find_track(s, track)?;
                    let t = s.track_mut(id).unwrap();
                    t.pan = if pan.is_finite() { pan.clamp(-1.0, 1.0) } else { 0.0 };
                    Ok((t.name.clone(), t.pan))
                })?;
                format!("{name} panned {}", starfire_model::pan_label(p))
            }
            Command::SetMute { track, on } => {
                let name = self.edit(|s| {
                    let id = Self::find_track(s, track)?;
                    let t = s.track_mut(id).unwrap();
                    t.mute = *on;
                    Ok(t.name.clone())
                })?;
                format!("{name} {}", if *on { "muted" } else { "unmuted" })
            }
            Command::SetSolo { track, on } => {
                let name = self.edit(|s| {
                    let id = Self::find_track(s, track)?;
                    let t = s.track_mut(id).unwrap();
                    t.solo = *on;
                    Ok(t.name.clone())
                })?;
                format!("{name} {}", if *on { "soloed" } else { "unsoloed" })
            }
            Command::SetSections { sections } => {
                let mut v = sections.clone();
                v.sort_by(|a, b| a.start_bar.total_cmp(&b.start_bar));
                for w in v.windows(2) {
                    if w[0].end_bar > w[1].start_bar + 1e-6 {
                        return Err(Error::Invalid(format!("sections “{}” and “{}” overlap", w[0].name, w[1].name)));
                    }
                }
                if v.iter().any(|s| s.end_bar <= s.start_bar || s.start_bar < 1.0 || !s.start_bar.is_finite() || !s.end_bar.is_finite()) {
                    return Err(Error::Invalid("each section needs 1 ≤ start_bar < end_bar".into()));
                }
                let n = v.len();
                self.edit(|s| {
                    s.sections = v;
                    Ok(())
                })?;
                format!("{n} sections marked")
            }
            Command::RenameSection { from, to } => {
                self.edit(|s| {
                    let sec = s.sections.iter_mut().find(|x| x.name.eq_ignore_ascii_case(from)).ok_or_else(|| Error::NoSection(from.clone()))?;
                    sec.name = to.clone();
                    Ok(())
                })?;
                format!("Renamed “{from}” to “{to}”")
            }
            Command::RenameSong { name } => {
                let name = name.trim().to_string();
                if name.is_empty() {
                    return Err(Error::Invalid("a song needs a name".into()));
                }
                let was = self.song.as_ref().ok_or(Error::NoSong)?.name.clone();
                self.edit(|s| {
                    s.name = name.clone();
                    Ok(())
                })?;
                format!("Song “{was}” renamed “{name}”")
            }
            Command::SplitSection { at_bar, name, snap } => {
                let name = name.trim().to_string();
                let t = self.pos_s(at_bar)?;
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let bpb = s.beats_per_bar;
                if name.is_empty() {
                    return Err(Error::Invalid("the new section needs a name".into()));
                }
                if s.sections.iter().any(|x| x.name.eq_ignore_ascii_case(&name)) {
                    return Err(Error::Invalid(format!("there is already a section called “{name}”")));
                }
                let bar = snap.apply(s.s_to_bar(t), bpb).max(1.0);
                let at = fmt_position(bar, bpb);
                let i = s.sections.iter().position(|x| x.start_bar + 1e-6 < bar && bar < x.end_bar - 1e-6).ok_or_else(|| {
                    Error::Invalid(match s.sections.iter().find(|x| same_line(x.start_bar, bar)) {
                        Some(x) => format!("{at} is already where {} starts; split inside a section", x.name),
                        None => format!("no section has {at} inside it to split"),
                    })
                })?;
                let (a, b) = self.edit(|song| {
                    let sec = &mut song.sections[i];
                    let end = sec.end_bar;
                    sec.end_bar = bar;
                    song.sections.insert(i + 1, Section { name: name.clone(), start_bar: bar, end_bar: end, note: String::new() });
                    Ok((song.sections[i].clone(), song.sections[i + 1].clone()))
                })?;
                format!("Split {} at {at}: {} {}, {name} {}", a.name, a.name, a.span(bpb), b.span(bpb))
            }
            Command::MoveSectionEdge { name, edge, to_bar, snap } => {
                let t = self.pos_s(to_bar)?;
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let bpb = s.beats_per_bar;
                let i = s.sections.iter().position(|x| x.name.eq_ignore_ascii_case(name)).ok_or_else(|| Error::NoSection(name.clone()))?;
                let start = *edge == SectionEdge::Start;
                let bar = snap.apply(s.s_to_bar(t), bpb).max(1.0);
                let min_len = section_min_len(*snap, bpb);
                let (lo, hi, nb) = starfire_model::section_edge_range(&s.sections, i, start, s.bar_count() as f64 + 1.0, min_len);
                if bar < lo - 1e-6 || bar > hi + 1e-6 {
                    return Err(Error::Invalid(format!(
                        "{}'s {} can go from {} to {}{}",
                        s.sections[i].name,
                        if start { "start" } else { "end" },
                        fmt_position(lo, bpb),
                        fmt_position(hi, bpb),
                        if nb.is_some() { if min_len >= 1.0 { " (every section keeps at least one bar)" } else { " (every section keeps at least one beat)" } } else { " (sections can't overlap)" }
                    )));
                }
                let (sec, other) = self.edit(|song| {
                    if start {
                        song.sections[i].start_bar = bar;
                    } else {
                        song.sections[i].end_bar = bar;
                    }
                    if let Some(n) = nb {
                        if start {
                            song.sections[n].end_bar = bar;
                        } else {
                            song.sections[n].start_bar = bar;
                        }
                    }
                    Ok((song.sections[i].clone(), nb.map(|n| song.sections[n].clone())))
                })?;
                let r = |x: &Section| format!("{} {}", x.name, x.span(bpb));
                match other {
                    Some(o) if start => format!("{}, {}", r(&o), r(&sec)),
                    Some(o) => format!("{}, {}", r(&sec), r(&o)),
                    None => r(&sec),
                }
            }
            Command::DeleteSection { name, then } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let i = s.sections.iter().position(|x| x.name.eq_ignore_ascii_case(name)).ok_or_else(|| Error::NoSection(name.clone()))?;
                let sec = s.sections[i].clone();
                let bpb = s.beats_per_bar;
                let bars = sec.span(bpb);
                match then {
                    SectionGap::MergePrevious => {
                        let p = i.checked_sub(1).ok_or_else(|| Error::Invalid(format!("{} is the first section; nothing comes before it to take its bars", sec.name)))?;
                        let prev = self.edit(|song| {
                            song.sections.remove(i);
                            song.sections[p].end_bar = sec.end_bar;
                            Ok(song.sections[p].clone())
                        })?;
                        format!("Deleted {}; {} now runs {}", sec.name, prev.name, prev.span(bpb))
                    }
                    SectionGap::MergeNext => {
                        if i + 1 >= s.sections.len() {
                            return Err(Error::Invalid(format!("{} is the last section; nothing comes after it to take its bars", sec.name)));
                        }
                        let next = self.edit(|song| {
                            song.sections.remove(i);
                            song.sections[i].start_bar = sec.start_bar;
                            Ok(song.sections[i].clone())
                        })?;
                        format!("Deleted {}; {} now runs {}", sec.name, next.name, next.span(bpb))
                    }
                    SectionGap::LeaveGap => {
                        self.edit(|song| {
                            song.sections.remove(i);
                            Ok(())
                        })?;
                        format!("Deleted {}; {bars} have no section now", sec.name)
                    }
                    SectionGap::CloseGap => {
                        let (a, b) = (s.bar_to_s(sec.start_bar), s.bar_to_s(sec.end_bar));
                        let n = sec.bars();
                        self.edit(|song| {
                            song.sections.remove(i);
                            for x in song.sections.iter_mut().filter(|x| x.start_bar >= sec.end_bar - 1e-6) {
                                x.start_bar -= n;
                                x.end_bar -= n;
                            }
                            for t in &mut song.tracks {
                                if let Some(c) = t.clips.as_mut() {
                                    clip_edit::remove_time(c, a, b);
                                }
                            }
                            song.length_s = (song.length_s - (b - a).min(song.length_s - a.max(0.0))).max(0.0);
                            Ok(())
                        })?;
                        // Loop bars no longer mean the same music.
                        if self.loop_bars.is_some() {
                            self.set_loop(None)?;
                        }
                        {
                            let n = fmt_bar(n);
                            let unit = if n == "1" { "bar" } else { "bars" };
                            format!("Deleted {} and took its {n} {unit} out ({bars}); everything after moved up {n} {unit}", sec.name)
                        }
                    }
                }
            }
            Command::SetMasterGain { db } => {
                self.edit(|s| {
                    s.master_db = db.clamp(-60.0, 6.0);
                    Ok(())
                })?;
                format!("Master {db:+.1} dB")
            }
            Command::SetClick { on } => {
                self.edit(|s| {
                    s.click.enabled = *on;
                    Ok(())
                })?;
                format!("Click {}", if *on { "on" } else { "off" })
            }
            Command::SetClickGain { db } => {
                self.edit(|s| {
                    s.click.gain_db = db.clamp(-60.0, 6.0);
                    Ok(())
                })?;
                format!("Click {db:+.0} dB")
            }
            Command::SetLoop { start_bar, end_bar } => {
                if end_bar <= start_bar || *start_bar < 1.0 || !start_bar.is_finite() || !end_bar.is_finite() {
                    return Err(Error::Invalid("loop needs 1 ≤ start_bar < end_bar".into()));
                }
                self.set_loop(Some((*start_bar, *end_bar)))?;
                let bpb = self.song.as_ref().map(|s| s.beats_per_bar).unwrap_or(4);
                let x = Section { name: String::new(), start_bar: *start_bar, end_bar: *end_bar, note: String::new() };
                format!("Loop {}", x.span(bpb))
            }
            Command::LoopSection { name } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let sec = s.sections.iter().find(|x| x.name.eq_ignore_ascii_case(name)).ok_or_else(|| Error::NoSection(name.clone()))?.clone();
                let bpb = s.beats_per_bar;
                self.set_loop(Some((sec.start_bar, sec.end_bar)))?;
                format!("Loop {} {}", sec.name, sec.span(bpb))
            }
            Command::ClearLoop => {
                self.set_loop(None)?;
                "Loop off".into()
            }
            Command::Locate { bar } => {
                let t = self.pos_s(bar)?;
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                self.transport.locate((t.max(0.0) * s.sample_rate as f64) as u64);
                format!("Go to bar {}", self.bar_of(t))
            }
            Command::Play => {
                self.transport.set_playing(true);
                "Play".into()
            }
            Command::Stop => {
                self.transport.set_playing(false);
                "Stop".into()
            }
            Command::Bounce { range, stems, format, rate, normalize_db } => {
                let mut o = bounce::Options::load(&self.album_dir);
                if o.folder.is_none() {
                    return Err(Error::Invalid("no bounce folder has been chosen yet: ask the user to pick one in Mix mode".into()));
                }
                o.range = range.unwrap_or(o.range);
                o.stems = stems.unwrap_or(o.stems);
                o.format = format.unwrap_or(o.format);
                o.rate = rate.unwrap_or(o.rate);
                if let Some(db) = normalize_db {
                    o.normalize_db = (*db <= 0.0).then_some(*db);
                }
                let job = self.bounce_job(&o)?;
                bounce::run(&job, &o, &std::sync::atomic::AtomicU32::new(0)).map_err(Error::Invalid)?.summary()
            }
            Command::SetCountIn { bars, each_pass } => {
                let bars = (*bars).min(4);
                let each = self.edit(|s| {
                    s.practice.count_in_bars = bars;
                    if let Some(e) = each_pass {
                        s.practice.count_in_each_pass = *e;
                    }
                    Ok(s.practice.count_in_each_pass)
                })?;
                let unit = if bars == 1 { "bar" } else { "bars" };
                match (bars, each) {
                    (0, _) => "Count-in off".to_string(),
                    (_, true) => format!("Count-in {bars} {unit}, before every pass"),
                    _ => format!("Count-in {bars} {unit}"),
                }
            }
            Command::SetPracticePart { track } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let id = if track.trim().eq_ignore_ascii_case("none") { None } else { Some(Self::find_track(s, track)?) };
                self.edit(|s| {
                    s.practice.part = id;
                    Ok(())
                })?;
                self.comparing = false;
                match id {
                    Some(id) => format!("Practising the {} part", self.track_name(id)),
                    None => "No practice part".into(),
                }
            }
            Command::SetPartLevel { db } => {
                let db = db.clamp(starfire_model::PART_OFF_DB, 0.0);
                self.edit(|s| {
                    s.practice.part_db = db;
                    Ok(())
                })?;
                self.comparing = false;
                if db <= starfire_model::PART_OFF_DB { "Part muted while practising".into() } else { format!("Part at {db:+.0} dB while practising") }
            }
            Command::SetSpeed { percent } => {
                if !percent.is_finite() {
                    return Err(Error::Invalid("speed must be a number of percent".into()));
                }
                let sp = (percent / 100.0).clamp(starfire_model::SPEED_MIN, 1.0);
                self.edit(|s| {
                    s.practice.speed = sp;
                    Ok(())
                })?;
                format!("Speed {:.0}%", sp * 100.0)
            }
            Command::ComparePart { on } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let id = s.practice.part.ok_or_else(|| Error::Invalid("choose a practice part first".into()))?;
                self.comparing = *on;
                let name = self.track_name(id);
                if *on { format!("Hearing the {name} part (A/B)") } else { format!("{name} part dimmed again") }
            }
            Command::SetTone { .. } | Command::LoadCapture { .. } | Command::LoadCab { .. } | Command::OpenTone { .. } | Command::NewTone { .. } | Command::RenameTone { .. } | Command::SetMonitor { .. } | Command::SetInterfaceLevel { .. } => unreachable!("tone commands go through apply_tone"),
            Command::SplitClip { track, bar } => {
                let t = self.pos_s(bar)?;
                let at = self.bar_of(t);
                let who = self.edit_clips(track, &format!("nothing plays at bar {at} to split"), |c, _| clip_edit::split(c, t))?;
                format!("{who}: split at bar {at}")
            }
            Command::CutRegion { track, start_bar, end_bar } => {
                let (a, b) = self.pos_range(start_bar, end_bar)?;
                const NOTHING: &str = "nothing plays there to cut";
                match self.edit_clips(track, NOTHING, |c, _| clip_edit::cut(c, a, b)) {
                    Ok(who) => format!("{who}: cut bars {}–{}", self.bar_of(a), self.bar_of(b)),
                    // Already silent (e.g. a fade just clipped it): the result the user wanted.
                    Err(Error::Invalid(m)) if m == NOTHING => format!("{track}: bars {}–{} already silent", self.bar_of(a), self.bar_of(b)),
                    Err(e) => return Err(e),
                }
            }
            Command::MuteRegion { track, start_bar, end_bar, on } => {
                let (a, b) = self.pos_range(start_bar, end_bar)?;
                let who = self.edit_clips(track, "nothing plays there to mute", |c, _| clip_edit::mute(c, a, b, *on))?;
                format!("{who}: {} bars {}–{}", if *on { "muted" } else { "unmuted" }, self.bar_of(a), self.bar_of(b))
            }
            Command::TrimClip { track, at_bar, start_bar, end_bar } => {
                let (id, i) = self.clip_at(track, at_bar)?;
                let start = start_bar.as_ref().map(|p| self.pos_s(p)).transpose()?;
                let end = end_bar.as_ref().map(|p| self.pos_s(p)).transpose()?;
                let file_len = self.song.as_ref().and_then(|s| s.track(id)).and_then(|t| t.clips().get(i)?.take.and_then(|k| t.take(k))).map(|k| k.len_s).unwrap_or_else(|| self.file_len(id));
                let (a, b) = self.edit(|song| {
                    let clips = song.track_mut(id).unwrap().clips.get_or_insert_with(Vec::new);
                    Ok(clip_edit::trim(clips, i, start, end, file_len))
                })?;
                format!("{}: clip now bars {}–{}", self.track_name(id), self.bar_of(a), self.bar_of(b))
            }
            Command::SetFades { track, at_bar, fade_in_ms, fade_out_ms } => {
                if fade_in_ms.is_none() && fade_out_ms.is_none() {
                    return Err(Error::Invalid("give fade_in_ms and/or fade_out_ms".into()));
                }
                let (id, i) = self.clip_at(track, at_bar)?;
                let (fi, fo) = self.edit(|song| {
                    let c = &mut song.track_mut(id).unwrap().clips.get_or_insert_with(Vec::new)[i];
                    clip_edit::set_fades(c, fade_in_ms.map(|v| v / 1000.0), fade_out_ms.map(|v| v / 1000.0));
                    Ok((c.fade_in_s, c.fade_out_s))
                })?;
                format!("{}: fades in {:.0} ms, out {:.0} ms", self.track_name(id), fi * 1000.0, fo * 1000.0)
            }
            Command::Fade { track, direction, from, to, silent_until, silent_from } => {
                let (a, b) = self.pos_range(from, to)?;
                // Default: silent for the rest of the section the fade is in, not the rest of the song.
                let song = self.song.clone().ok_or(Error::NoSong)?;
                let section_end = song.section_at_bar(song.s_to_bar(b - 0.001)).map(|x| song.bar_to_s(x.end_bar));
                let section_start = song.section_at_bar(song.s_to_bar(a)).map(|x| song.bar_to_s(x.start_bar));
                let until = silent_until.as_ref().map(|p| self.pos_s(p)).transpose()?.or(section_end);
                let since = silent_from.as_ref().map(|p| self.pos_s(p)).transpose()?.or(section_start);
                let mut why = None;
                let who = self.edit_clips(track, "nothing changed", |c, _| {
                    let r = match direction {
                        FadeDir::Out => clip_edit::fade_out(c, a, b, until),
                        FadeDir::In => clip_edit::fade_in(c, a, b, since),
                    };
                    r.map_err(|e| why.get_or_insert(e).clone()).map_or(0, |_| 1)
                });
                let who = who.map_err(|e| why.map(Error::Invalid).unwrap_or(e))?;
                let (ab, bb) = (self.bar_of(a), self.bar_of(b));
                match direction {
                    FadeDir::Out => {
                        let rest = until.filter(|u| *u > b + 0.001).map(|u| format!(", clipped out until bar {}", self.bar_of(u))).unwrap_or_default();
                        format!("{who}: fade out bars {ab}–{bb} ({:.1} s){rest}", b - a)
                    }
                    FadeDir::In => {
                        let rest = since.filter(|f| *f < a - 0.001).map(|f| format!(", clipped out from bar {}", self.bar_of(f))).unwrap_or_default();
                        format!("{who}: fade in bars {ab}–{bb} ({:.1} s){rest}", b - a)
                    }
                }
            }
            Command::SetClipGain { track, at_bar, db } => {
                let (id, i) = self.clip_at(track, at_bar)?;
                let db = db.clamp(-96.0, 12.0);
                self.edit(|song| {
                    song.track_mut(id).unwrap().clips.get_or_insert_with(Vec::new)[i].gain_db = db;
                    Ok(())
                })?;
                format!("{}: clip {db:+.1} dB", self.track_name(id))
            }
            Command::DeleteClip { track, at_bar } => {
                let (id, i) = self.clip_at(track, at_bar)?;
                self.edit(|song| {
                    song.track_mut(id).unwrap().clips.get_or_insert_with(Vec::new).remove(i);
                    Ok(())
                })?;
                format!("{}: clip deleted", self.track_name(id))
            }
            Command::AddTrack { name, kind } => {
                let name = name.trim();
                if name.is_empty() {
                    return Err(Error::Invalid("give the track a name".into()));
                }
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                if s.tracks.iter().any(|t| t.name.eq_ignore_ascii_case(name)) {
                    return Err(Error::Invalid(format!("there is already a track called {name}")));
                }
                let role = match kind.as_deref().map(|k| k.trim().to_lowercase()).as_deref() {
                    None | Some("") | Some("guitar") => Role::Guitar,
                    Some("bass") => Role::Bass,
                    Some("vocal") | Some("vocals") | Some("voice") => Role::LeadVocal,
                    Some(k) => return Err(Error::Invalid(format!("kind is guitar, bass or vocal, not {k}"))),
                };
                let id = s.tracks.iter().map(|t| t.id).max().map_or(0, |m| m + 1);
                let track = Track { id, name: name.to_string(), role, source: Source::Recorded, file: PathBuf::new(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: Some(Vec::new()), takes: Vec::new(), group_id: None };
                self.edit(|song| {
                    song.tracks.push(track);
                    Ok(())
                })?;
                self.armed = Some(id);
                format!("Added {name} ({}), armed", match role {
                    Role::Bass => "bass",
                    Role::LeadVocal => "vocal",
                    _ => "guitar",
                })
            }
            Command::RenameTrack { track, name } => {
                let name = name.trim();
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let id = Self::find_track(s, track)?;
                if name.is_empty() {
                    return Err(Error::Invalid("give the track a name".into()));
                }
                if s.tracks.iter().any(|t| t.id != id && t.name.eq_ignore_ascii_case(name)) {
                    return Err(Error::Invalid(format!("there is already a track called {name}")));
                }
                let old = self.track_name(id);
                self.edit(|song| {
                    song.track_mut(id).unwrap().name = name.to_string();
                    Ok(())
                })?;
                format!("Renamed {old} to {name}")
            }
            Command::DeleteTrack { track } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let id = Self::find_track(s, track)?;
                if self.rec.is_some_and(|r| r.track == id) {
                    return Err(Error::Invalid("stop recording first".into()));
                }
                let old = self.track_name(id);
                self.edit(|song| {
                    song.tracks.retain(|t| t.id != id);
                    if song.practice.part == Some(id) {
                        song.practice.part = None;
                    }
                    Ok(())
                })?;
                if self.armed == Some(id) {
                    self.armed = None;
                }
                format!("Deleted {old}")
            }
            Command::MergeTracks { tracks, name, keep_originals } => self.merge_tracks(tracks, name, *keep_originals)?,
            Command::GroupTracks { tracks, group } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let mut ids: Vec<u32> = Vec::new();
                for n in tracks {
                    let id = Self::find_track(s, n)?;
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                if ids.is_empty() {
                    return Err(Error::Invalid("name the tracks to group".into()));
                }
                let gname = group.trim().to_string();
                let existing = Self::find_group(s, &gname).ok();
                if existing.is_none() && gname.is_empty() {
                    return Err(Error::Invalid("give the group a name".into()));
                }
                if existing.is_none() && s.tracks.iter().any(|t| t.name.eq_ignore_ascii_case(&gname)) {
                    return Err(Error::Invalid(format!("there is a track called {gname}: pick another name for the group")));
                }
                let names = Self::who_label(s, &ids);
                self.edit(|song| {
                    let gid = match existing {
                        Some(g) => g,
                        None => {
                            let id = song.groups.iter().map(|g| g.id).max().map_or(1, |m| m + 1);
                            song.groups.push(starfire_model::Group { id, name: gname.clone(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, folded: false });
                            id
                        }
                    };
                    // The moved tracks go after the group's last track (or, for a new group,
                    // where the first of them is).
                    let moving: Vec<Track> = ids.iter().filter_map(|id| song.track(*id).cloned()).collect();
                    let anchor = song.tracks.iter().position(|t| ids.contains(&t.id)).unwrap_or(0);
                    let last_member = song.tracks.iter().rposition(|t| t.group_id == Some(gid) && !ids.contains(&t.id));
                    let before = |i: usize| song.tracks[..i].iter().filter(|t| ids.contains(&t.id)).count();
                    let at = match last_member {
                        Some(i) => i + 1 - before(i + 1),
                        None => anchor,
                    };
                    song.tracks.retain(|t| !ids.contains(&t.id));
                    for (k, mut t) in moving.into_iter().enumerate() {
                        t.group_id = Some(gid);
                        song.tracks.insert((at + k).min(song.tracks.len()), t);
                    }
                    Ok(format!("{names} → group {}", song.group(gid).unwrap().name))
                })?
            }
            Command::UngroupTracks { tracks } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let mut ids = Vec::new();
                for n in tracks {
                    ids.push(Self::find_track(s, n)?);
                }
                if !ids.iter().any(|id| s.track(*id).is_some_and(|t| t.group_id.is_some())) {
                    return Err(Error::Invalid("those tracks are not in a group".into()));
                }
                let names = Self::who_label(s, &ids);
                self.edit(|song| {
                    // Each goes just after its group's tracks, so it stays near them.
                    for id in &ids {
                        let Some(i) = song.tracks.iter().position(|t| t.id == *id) else { continue };
                        let Some(g) = song.tracks[i].group_id else { continue };
                        let mut t = song.tracks.remove(i);
                        t.group_id = None;
                        let end = song.tracks.iter().rposition(|x| x.group_id == Some(g)).map_or(i, |j| j + 1);
                        song.tracks.insert(end.min(song.tracks.len()), t);
                    }
                    Ok(())
                })?;
                format!("{names} out of the group")
            }
            Command::SetGroup { group, name, db, pan, mute, solo, folded } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let gid = Self::find_group(s, group)?;
                if let Some(n) = name {
                    let n = n.trim();
                    if n.is_empty() {
                        return Err(Error::Invalid("give the group a name".into()));
                    }
                    if s.groups.iter().any(|g| g.id != gid && g.name.eq_ignore_ascii_case(n)) {
                        return Err(Error::Invalid(format!("there is already a group called {n}")));
                    }
                }
                self.edit(|song| {
                    let g = song.group_mut(gid).unwrap();
                    let mut said = Vec::new();
                    if let Some(n) = name {
                        said.push(format!("renamed {} → {}", g.name, n.trim()));
                        g.name = n.trim().to_string();
                    }
                    if let Some(db) = db {
                        g.gain_db = db.clamp(-96.0, 12.0);
                        said.push(format!("{:+.1} dB", g.gain_db));
                    }
                    if let Some(p) = pan {
                        g.pan = if p.is_finite() { p.clamp(-1.0, 1.0) } else { 0.0 };
                        said.push(format!("panned {}", starfire_model::pan_label(g.pan)));
                    }
                    if let Some(m) = mute {
                        g.mute = *m;
                        said.push((if *m { "muted" } else { "unmuted" }).into());
                    }
                    if let Some(x) = solo {
                        g.solo = *x;
                        said.push((if *x { "soloed" } else { "unsoloed" }).into());
                    }
                    if let Some(f) = folded {
                        g.folded = *f;
                        said.push((if *f { "folded" } else { "unfolded" }).into());
                    }
                    if said.is_empty() {
                        return Err(Error::Invalid("say what to change: name, db, pan, mute, solo or folded".into()));
                    }
                    Ok(format!("Group {} {}", g.name, said.join(", ")))
                })?
            }
            Command::DeleteGroup { group } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let gid = Self::find_group(s, group)?;
                let gname = s.group(gid).map(|g| g.name.clone()).unwrap_or_default();
                self.edit(|song| {
                    song.groups.retain(|g| g.id != gid);
                    Ok(())
                })?;
                format!("Group {gname} removed (its tracks stay)")
            }
            Command::Arm { track } => match track.as_deref().map(str::trim).filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("none")) {
                None => {
                    if self.rec.is_some() {
                        return Err(Error::Invalid("stop recording first".into()));
                    }
                    self.armed = None;
                    "Nothing armed".into()
                }
                Some(name) => {
                    let s = self.song.as_ref().ok_or(Error::NoSong)?;
                    let id = Self::find_track(s, name)?;
                    if self.rec.is_some_and(|r| r.track != id) {
                        return Err(Error::Invalid("stop recording first".into()));
                    }
                    self.armed = Some(id);
                    format!("{} armed", self.track_name(id))
                }
            },
            Command::Record => {
                if self.rec.is_some() {
                    self.transport.set_playing(false);
                    return Ok("Recording stopped".into());
                }
                let s = self.song.clone().ok_or(Error::NoSong)?;
                let dir = self.song_dir.clone().ok_or(Error::NoSong)?;
                let id = self.armed.ok_or_else(|| Error::Invalid("arm a track first (R on its column), or add one with + Track".into()))?;
                let rc = self.recorder.as_ref().ok_or_else(|| Error::Invalid("no guitar input: recording needs the interface's input 1".into()))?;
                let t = s.track(id).ok_or_else(|| Error::NoTrack(id.to_string()))?;
                let group = t.takes.iter().map(|k| k.group).max().unwrap_or(0) + 1;
                let next_number = t.takes.iter().map(|k| k.number).max().unwrap_or(0) + 1;
                let folder: String = t.name.chars().map(|c| if c == '/' || c == '\\' || c.is_control() { '-' } else { c }).collect();
                rc.start(record::Session { track: id, song_dir: dir, rel_dir: PathBuf::from(starfire_model::AUDIO_DIR).join(folder.trim()), next_number, group, sample_rate: s.sample_rate });
                self.audition = None;
                if let Some((a, _)) = self.loop_bars
                    && !self.transport.playing()
                {
                    self.transport.locate((s.bar_to_s(a).max(0.0) * s.sample_rate as f64) as u64);
                }
                self.transport.set_recording(true);
                self.rec = Some(Recording { track: id, stopped_at: None });
                self.transport.set_playing(true);
                self.publish();
                let how = if self.loop_bars.is_some() { "every loop pass is a take" } else { "Space stops" };
                format!("Recording {} take {next_number}: {how}", t.name)
            }
            Command::PickTake { track, take } => {
                let (id, k) = self.take_by_number(track, *take)?;
                self.edit(|song| {
                    clip_edit::place(song.track_mut(id).unwrap().clips.get_or_insert_with(Vec::new), Clip::of_take(&k));
                    Ok(())
                })?;
                format!("{}: take {} plays (bars {}–{})", self.track_name(id), k.number, self.bar_of(k.start_s), self.bar_of(k.end_s()))
            }
            Command::DeleteTake { track, take } => {
                let (id, k) = self.take_by_number(track, *take)?;
                let mut instead = None;
                self.edit(|song| {
                    let t = song.track_mut(id).unwrap();
                    let was_playing = t.picked(k.id);
                    t.takes.retain(|x| x.id != k.id);
                    let clips = t.clips.get_or_insert_with(Vec::new);
                    clips.retain(|c| c.take != Some(k.id));
                    if was_playing && let Some(n) = t.takes.iter().rev().find(|x| x.group == k.group).cloned() {
                        clip_edit::place(t.clips.get_or_insert_with(Vec::new), Clip::of_take(&n));
                        instead = Some(n.number);
                    }
                    Ok(())
                })?;
                if self.audition.is_some_and(|a| a.track == id && a.take == k.id) {
                    self.audition = None;
                    self.transport.set_playing(false);
                }
                let then = instead.map(|n| format!("; take {n} plays")).unwrap_or_default();
                format!("{}: take {} deleted{then}", self.track_name(id), k.number)
            }
            Command::ListenTake { track, take } => {
                if self.rec.is_some() {
                    return Err(Error::Invalid("stop recording first".into()));
                }
                let (id, k) = self.take_by_number(track, *take)?;
                let sr = self.song.as_ref().map(|s| s.sample_rate as f64).unwrap_or(48_000.0);
                let start = (k.start_s * sr) as u64;
                self.audition = Some(Audition { track: id, take: k.id, end_frame: (k.end_s() * sr) as u64 });
                self.transport.set_playing(false);
                self.transport.locate(start);
                self.publish();
                self.transport.set_playing(true);
                format!("Listening to {} take {}", self.track_name(id), k.number)
            }
            Command::RestoreTrack { track } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let ids: Vec<u32> = Self::find_tracks(s, track)?.into_iter().filter(|id| self.audio.contains_key(id)).collect();
                if ids.is_empty() {
                    return Err(Error::Invalid("a recorded track has no file to restore; pick a take instead".into()));
                }
                let who = Self::who_label(s, &ids);
                let lens: Vec<f64> = ids.iter().map(|id| self.file_len(*id)).collect();
                self.edit(|song| {
                    for (id, len) in ids.iter().zip(&lens) {
                        song.track_mut(*id).unwrap().clips = Some(vec![Clip::whole(*len)]);
                    }
                    Ok(())
                })?;
                format!("{who}: whole file restored")
            }
        })
    }

    /// Song time of a position, for the clip and transport commands.
    fn pos_s(&self, p: &Pos) -> Result<f64, Error> {
        let s = self.song.as_ref().ok_or(Error::NoSong)?;
        resolve_pos(s, p).map_err(Error::Invalid)
    }

    fn pos_range(&self, a: &Pos, b: &Pos) -> Result<(f64, f64), Error> {
        let (a, b) = (self.pos_s(a)?, self.pos_s(b)?);
        if b.partial_cmp(&a) != Some(std::cmp::Ordering::Greater) {
            return Err(Error::Invalid(format!("the end (bar {}) must come after the start (bar {})", self.bar_of(b), self.bar_of(a))));
        }
        Ok((a, b))
    }

    /// "33.3" for a song time, for result messages.
    fn bar_of(&self, t: f64) -> String {
        self.song.as_ref().map(|s| fmt_bar(s.s_to_bar(t))).unwrap_or_default()
    }

    fn track_name(&self, id: u32) -> String {
        self.song.as_ref().and_then(|s| s.track(id)).map(|t| t.name.clone()).unwrap_or_default()
    }

    fn set_loop(&mut self, bars: Option<(f64, f64)>) -> Result<(), Error> {
        let s = self.song.as_ref().ok_or(Error::NoSong)?;
        self.loop_bars = bars;
        match bars {
            Some((a, b)) => {
                let fr = |bar: f64| (s.bar_to_s(bar).max(0.0) * s.sample_rate as f64) as u64;
                self.transport.set_loop(fr(a), fr(b));
            }
            None => self.transport.set_loop(0, 0),
        }
        Ok(())
    }

    fn open_loaded(&mut self, dir: PathBuf, song: Song) -> Result<(), Error> {
        let tracks = project::load_tracks(&dir, &song)?;
        self.takes = project::load_takes(&dir, &song).into_iter().collect();
        self.armed = None;
        self.audition = None;
        let mut song = song;
        // Songs from before clips: each track plays its whole file from the top.
        for t in &mut song.tracks {
            if t.clips.is_none() && t.file.as_os_str().is_empty() {
                t.clips = Some(Vec::new());
            } else if t.clips.is_none() {
                let len = tracks.iter().find(|(id, _)| *id == t.id).map(|(_, a)| a.seconds()).unwrap_or(song.length_s);
                t.clips = Some(vec![Clip::whole(len)]);
            }
        }
        self.transport.set_playing(false);
        self.transport.locate(0);
        self.audio = tracks.into_iter().collect();
        self.song = Some(Arc::new(song));
        self.song_dir = Some(dir);
        self.history.clear();
        self.notes = self.song.as_ref().map(|s| s.notes.clone()).unwrap_or_default();
        self.loop_bars = None;
        self.comparing = false;
        self.transport.set_loop(0, 0);
        self.recompute_activity();
        self.publish();
        Ok(())
    }

    /// Measures the drum stem against the song's BPM, sets bar 1 and the sync report, marks
    /// sections, and writes observations for the noticed card. One undo step.
    fn analyze_sync(&mut self) -> Result<String, Error> {
        let song = self.song.clone().ok_or(Error::NoSong)?;
        let drum = song.tracks.iter().find(|t| t.role == Role::Drums).or_else(|| song.tracks.iter().find(|t| t.role == Role::Percussion)).ok_or_else(|| Error::Invalid("no drum stem to analyse".into()))?;
        let audio = self.audio.get(&drum.id).ok_or(Error::NoSong)?.clone();
        let mono = an::to_mono(&audio.channels);
        let hits = an::onsets(&mono, audio.sample_rate);
        let fit = an::fit_grid(&hits, song.bpm);
        let bar1 = an::downbeat(&hits, &fit, song.beats_per_bar);
        let on_the_grid = fit.on_grid >= 0.9 && fit.drift_ms_per_min.abs() <= 2.0;
        let report = SyncReport {
            analysed_track: drum.id,
            hits: fit.hits,
            on_grid: fit.on_grid,
            drift_ms_per_min: fit.drift_ms_per_min,
            measured_bpm: fit.measured_bpm,
            windows_ms: fit.windows_ms.clone(),
            on_the_grid,
        };
        self.edit(|s| {
            s.bar1_offset_s = bar1;
            s.sync = Some(report.clone());
            s.sync_mode = SyncMode::FixedTempo;
            Ok(())
        })?;
        self.recompute_activity();
        if let Some(act) = &self.activity {
            let secs = an::sections(act);
            self.edit(|s| {
                s.sections = secs;
                Ok(())
            })?;
        }

        let s = self.song.clone().unwrap();
        self.notes.clear();
        if on_the_grid {
            self.notes.push(format!(
                "The drums sit on a fixed {:.2} BPM grid: {:.0}% of hits within 30 ms, drift {:.1} ms per minute. No tempo map needed.",
                s.bpm,
                report.on_grid * 100.0,
                report.drift_ms_per_min
            ));
        } else {
            self.notes.push(format!(
                "The drums wander from a fixed grid ({:.0}% of hits within 30 ms, drift {:+.1} ms per minute). A tempo map or warping will be needed; the measured tempo is {:.3} BPM.",
                report.on_grid * 100.0,
                report.drift_ms_per_min,
                report.measured_bpm
            ));
        }
        let first_hit = hits.first().map(|h| h.t).unwrap_or(0.0);
        if (first_hit - bar1).abs() > 0.05 {
            let (b, beat) = s.bar_beat(first_hit + 0.01);
            self.notes.push(format!(
                "Bar 1 is at {bar1:.3} s; the drums first play at {first_hit:.3} s (bar {b}, beat {beat}). Check the downbeat by ear with Play bar 1."
            ));
        } else {
            self.notes.push("Bar 1 comes from the drum grid. Check the downbeat by ear with Play bar 1.".into());
        }
        if let Some(act) = &self.activity {
            for (i, (r, a)) in act.roles.iter().zip(&act.active).enumerate() {
                let on = a.iter().filter(|x| **x).count();
                if on > 0 && on * 6 < a.len() {
                    let name = s.tracks.get(i).map(|t| t.name.clone()).unwrap_or_else(|| format!("{r:?}"));
                    let first = a.iter().position(|x| *x).unwrap_or(0) + 1;
                    let last = a.len() - a.iter().rev().position(|x| *x).unwrap_or(0);
                    self.notes.push(format!("The {name} stem is mostly silent; it plays around bars {first}–{last}."));
                }
            }
        }
        let notes = self.notes.clone();
        self.edit(|s| {
            s.notes = notes;
            Ok(())
        })?;
        Ok(format!("Synced: {:.0}% on the grid, bar 1 at {bar1:.3} s, {} sections", report.on_grid * 100.0, s.sections.len()))
    }

    fn recompute_activity(&mut self) {
        let Some(s) = &self.song else {
            self.activity = None;
            return;
        };
        let bars = s.bar_count();
        let mut roles = Vec::new();
        let mut levels = Vec::new();
        for t in &s.tracks {
            if let Some(a) = self.audio.get(&t.id) {
                roles.push(t.role);
                levels.push(an::bar_levels(&an::to_mono(&a.channels), a.sample_rate, s.bar1_offset_s, s.bar_s(), bars));
            }
        }
        self.activity = Some(an::Activity::from_levels(roles, &levels));
    }

    /// The song's tracks as the audio thread plays them: one render track per source (the file,
    /// and each take that has clips), with mute, solo, level and pan applied. `silent` is a track
    /// that plays nothing (the one being recorded: you hear yourself live).
    fn mix_tracks(&self, s: &Song, silent: Option<u32>) -> Vec<RenderTrack> {
        let sr_f = s.sample_rate as f64;
        let mut tracks = Vec::new();
        for (owner, t) in s.tracks.iter().enumerate() {
            let audible = s.audible(t) && silent != Some(t.id);
            let group = s.group_of(t);
            let gain = if audible { db_to_gain(t.gain_db + group.map_or(0.0, |g| g.gain_db)) } else { 0.0 };
            // The group's pan balances its tracks' mix, after each track's own pan.
            let balance = group.filter(|g| g.pan != 0.0).map(|g| render::pan_gains(g.pan, false));
            let mut sources: Vec<Option<u32>> = Vec::new();
            for c in t.clips() {
                if !sources.contains(&c.take) {
                    sources.push(c.take);
                }
            }
            for src in sources {
                let audio = match src {
                    None => self.audio.get(&t.id),
                    Some(k) => self.takes.get(&(t.id, k)),
                };
                let Some(audio) = audio else { continue };
                let mine: Vec<Clip> = t.clips().iter().filter(|c| c.take == src).cloned().collect();
                let clips = render_clips(&mine, audio.frames() as u64, sr_f);
                let mut pan = render::pan_gains(t.pan, audio.channels.len() == 1);
                if let Some(b) = balance {
                    pan = [pan[0] * b[0], pan[1] * b[1]];
                }
                tracks.push(RenderTrack { pan, audio: audio.clone(), gain, clips, owner });
            }
        }
        tracks
    }

    /// [`Command::MergeTracks`]: bounces the tracks to `audio/<name>.wav` (32-bit float, no
    /// limiter, no master) and puts a track playing it where the first of them was.
    fn merge_tracks(&mut self, names: &[String], name: &str, keep: bool) -> Result<String, Error> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::Invalid("give the merged track a name".into()));
        }
        if self.rec.is_some() {
            return Err(Error::Invalid("stop recording first".into()));
        }
        let s = self.song.clone().ok_or(Error::NoSong)?;
        let dir = self.song_dir.clone().ok_or(Error::NoSong)?;
        let mut ids: Vec<u32> = Vec::new();
        for n in names {
            let id = Self::find_track(&s, n)?;
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        if ids.len() < 2 {
            return Err(Error::Invalid("name at least two different tracks to merge".into()));
        }
        let taken = |n: &str| s.tracks.iter().any(|t| t.name.eq_ignore_ascii_case(n) && (keep || !ids.contains(&t.id)));
        if taken(name) {
            return Err(Error::Invalid(format!("there is already a track called {name}")));
        }
        // Every merged track heard at its own level and pan, whatever mute and solo say.
        // Tracks all from one group: the new track joins it, so the group's level and pan stay
        // out of the render (it adds them again). Otherwise they are mixed in, as heard.
        let groups: Vec<Option<u32>> = s.tracks.iter().filter(|t| ids.contains(&t.id)).map(|t| t.group_id).collect();
        let join = groups[0].filter(|_| groups.iter().all(|g| *g == groups[0]));
        let mut heard = (*s).clone();
        for t in &mut heard.tracks {
            t.mute = !ids.contains(&t.id);
            t.solo = false;
        }
        for g in &mut heard.groups {
            (g.mute, g.solo) = (false, false);
            if join == Some(g.id) {
                (g.gain_db, g.pan) = (0.0, 0.0);
            }
        }
        let sr = s.sample_rate as f64;
        let length = (s.length_s * sr) as u64;
        let state = RenderState { sample_rate: s.sample_rate, length_frames: length, master_gain: 1.0, tracks: self.mix_tracks(&heard, None).into_iter().filter(|t| t.gain > 0.0).collect(), click: None, part: None, speed: 1.0, count_in: None };
        if state.tracks.is_empty() {
            return Err(Error::Invalid("those tracks have no audio to merge".into()));
        }
        let (l, r, _) = render::render_offline(&state, 0, length, false, &mut |_| {});
        let audio = Arc::new(project::Audio { sample_rate: s.sample_rate, channels: vec![l, r] });
        let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' { c } else { '_' }).collect();
        let rel = (1..)
            .map(|n: u32| PathBuf::from("audio").join(if n == 1 { format!("{safe} (merged).wav") } else { format!("{safe} (merged {n}).wav") }))
            .find(|p| !dir.join(p).exists())
            .unwrap_or_default();
        std::fs::create_dir_all(dir.join("audio")).map_err(|e| Error::Invalid(format!("{}: {e}", dir.display())))?;
        project::write_wav(&dir.join(&rel), &audio)?;

        let first = s.tracks.iter().position(|t| ids.contains(&t.id)).unwrap_or(s.tracks.len());
        let roles: Vec<Role> = s.tracks.iter().filter(|t| ids.contains(&t.id)).map(|t| t.role).collect();
        // The new track takes the first one's place, so it keeps its role (and colour).
        let role = roles[0];
        let id = s.tracks.iter().map(|t| t.id).max().map_or(0, |m| m + 1);
        let track = Track { id, name: name.to_string(), role, source: Source::Stem, file: rel.clone(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: Some(vec![Clip::whole(audio.seconds())]), takes: Vec::new(), group_id: join };
        self.audio.insert(id, audio);
        let merged: Vec<String> = s.tracks.iter().filter(|t| ids.contains(&t.id)).map(|t| t.name.clone()).collect();
        self.edit(|song| {
            if keep {
                for t in song.tracks.iter_mut().filter(|t| ids.contains(&t.id)) {
                    t.mute = true;
                }
            } else {
                song.tracks.retain(|t| !ids.contains(&t.id));
                if song.practice.part.is_some_and(|p| ids.contains(&p)) {
                    song.practice.part = Some(id);
                }
            }
            song.tracks.insert(first.min(song.tracks.len()), track);
            Ok(())
        })?;
        if self.armed.is_some_and(|a| ids.contains(&a)) && !keep {
            self.armed = None;
        }
        Ok(format!("Merged {} into {name}{}", merged.join(" + "), if keep { " (originals muted)" } else { "" }))
    }

    /// What a bounce renders: the song as it sounds now (mute, solo, levels, pan; never the
    /// click, practice changes, a take being auditioned or a recording in progress), over the
    /// whole song or the loop, as one mix or one part per audible track. Cheap: the audio is
    /// shared, not copied, so the render itself can run on a worker without the engine.
    pub fn bounce_job(&self, o: &bounce::Options) -> Result<bounce::Job, Error> {
        self.bounce_job_for(o, None)
    }

    /// [`Engine::bounce_job`] for one track on its own (heard even if it is muted), named
    /// "Song - Track".
    pub fn bounce_track_job(&self, o: &bounce::Options, track: u32) -> Result<bounce::Job, Error> {
        self.bounce_job_for(o, Some(track))
    }

    fn bounce_job_for(&self, o: &bounce::Options, only: Option<u32>) -> Result<bounce::Job, Error> {
        let mut s = self.song.clone().ok_or(Error::NoSong)?;
        if let Some(id) = only {
            let m = Arc::make_mut(&mut s);
            if m.track(id).is_none() {
                return Err(Error::NoTrack(id.to_string()));
            }
            for t in &mut m.tracks {
                t.mute = t.id != id;
                t.solo = false;
            }
            for g in &mut m.groups {
                (g.mute, g.solo) = (false, false);
            }
        }
        let s = &s;
        let sr = s.sample_rate as f64;
        let length = (s.length_s * sr) as u64;
        let (start, end, range) = match o.range {
            bounce::Range::Song => (0, length, None),
            bounce::Range::Loop => {
                let (a, b) = self.loop_bars.ok_or_else(|| Error::Invalid("there is no loop to bounce: set one first, or bounce the whole song".into()))?;
                let f = |bar: f64| (s.bar_to_s(bar).max(0.0) * sr) as u64;
                (f(a), f(b).min(length), Some(format!("bars {}–{}", fmt_bar((a * 100.0).round() / 100.0), fmt_bar((b * 100.0).round() / 100.0))))
            }
        };
        if end <= start {
            return Err(Error::Invalid("nothing to bounce: the range is empty".into()));
        }
        let tracks = self.mix_tracks(s, None);
        let state = |tracks: Vec<RenderTrack>| RenderState { sample_rate: s.sample_rate, length_frames: length, master_gain: db_to_gain(s.master_db), tracks, click: None, part: None, speed: 1.0, count_in: None };
        let stems = o.stems && only.is_none();
        let parts = if stems {
            s.tracks
                .iter()
                .enumerate()
                .filter_map(|(owner, t)| {
                    let mine: Vec<RenderTrack> = tracks.iter().filter(|r| r.owner == owner && r.gain > 0.0 && !r.clips.is_empty()).cloned().collect();
                    (!mine.is_empty()).then(|| (t.name.clone(), state(mine)))
                })
                .collect::<Vec<_>>()
        } else {
            vec![(s.name.clone(), state(tracks))]
        };
        if parts.is_empty() || parts.iter().all(|(_, p)| p.tracks.iter().all(|t| t.gain == 0.0)) {
            return Err(Error::Invalid("nothing to bounce: every track is muted".into()));
        }
        let title = match only.and_then(|id| s.track(id)) {
            Some(t) => format!("{} - {}", s.name, t.name),
            None => s.name.clone(),
        };
        Ok(bounce::Job { title, album: s.album.clone(), sample_rate: s.sample_rate, start, end, range, stems, parts })
    }

    /// Builds the audio thread's view of the song.
    fn publish(&mut self) {
        if let Some(bpm) = self.song.as_ref().map(|s| s.bpm) {
            self.tone.set_bpm(bpm);
        }
        let Some(s) = &self.song else {
            self.render.store(Arc::new(RenderState::default()));
            return;
        };
        let part = s.tracks.iter().position(|t| s.practice.part == Some(t.id));
        let sr_f = s.sample_rate as f64;
        let mut tracks: Vec<RenderTrack> = Vec::new();
        if let Some(a) = self.audition {
            // Listen: that take alone.
            if let (Some(t), Some(audio)) = (s.track(a.track), self.takes.get(&(a.track, a.take)))
                && let Some(k) = t.take(a.take)
            {
                let owner = s.tracks.iter().position(|x| x.id == t.id).unwrap_or(0);
                let clips = render_clips(&[Clip::of_take(k)], audio.frames() as u64, sr_f);
                tracks.push(RenderTrack { pan: render::pan_gains(t.pan, audio.channels.len() == 1), audio: audio.clone(), gain: db_to_gain(t.gain_db), clips, owner });
            }
        } else {
            tracks = self.mix_tracks(s, self.rec.map(|r| r.track));
        }
        let sr = s.sample_rate as f64;
        let grid = render::ClickParams { bar1_frame: s.bar1_offset_s * sr, beat_frames: s.beat_s() * sr, beats_per_bar: s.beats_per_bar, gain: db_to_gain(s.click.gain_db) };
        let p = &s.practice;
        let on = self.practicing;
        let part_gain = if self.comparing || p.part_db >= 0.0 { 1.0 } else if p.part_db <= starfire_model::PART_OFF_DB { 0.0 } else { db_to_gain(p.part_db) };
        self.render.store(Arc::new(RenderState {
            sample_rate: s.sample_rate,
            length_frames: (s.length_s * sr) as u64,
            master_gain: db_to_gain(s.master_db),
            tracks,
            click: s.click.enabled.then_some(grid),
            part: part.filter(|_| on).map(|i| (i, part_gain)),
            speed: if on { p.speed } else { 1.0 },
            count_in: ((on || self.record_mode) && self.audition.is_none() && p.count_in_bars > 0).then(|| render::CountIn { frames: p.count_in_bars as f64 * s.bar_s() * sr, each_pass: p.count_in_each_pass, grid }),
        }));
    }

    /// Per-beat loudness of a track as it plays (clips, fades and gains applied).
    fn level_map(&self, s: &Song, t: &starfire_model::Track) -> Option<LevelMap> {
        let audio = self.audio.get(&t.id)?;
        let sr = audio.sample_rate as f64;
        let clips = render_clips(t.clips(), audio.frames() as u64, sr);
        let beats = (s.bar_count() * s.beats_per_bar) as usize;
        let beat_fr = s.beat_s() * sr;
        let bar1 = s.bar1_offset_s * sr;
        let ch = &audio.channels;
        let gain = db_to_gain(t.gain_db);
        let mut dbs = Vec::with_capacity(beats);
        for b in 0..beats {
            let w0 = (bar1 + b as f64 * beat_fr).max(0.0) as u64;
            let w1 = (bar1 + (b + 1) as f64 * beat_fr).max(0.0) as u64;
            let mut e = 0.0f64;
            for c in &clips {
                let (a, z) = (w0.max(c.start), w1.min(c.start + c.len));
                // Every 4th frame is plenty for a level.
                let mut f = a;
                while f < z {
                    let k = f - c.start;
                    let mut g = c.gain * gain;
                    if k < c.fade_in {
                        g *= k as f32 / c.fade_in as f32;
                    }
                    if c.len - k <= c.fade_out {
                        g *= (c.len - k) as f32 / c.fade_out as f32;
                    }
                    let i = (c.src + k) as usize;
                    let m = ch.iter().map(|x| x.get(i).copied().unwrap_or(0.0)).sum::<f32>() / ch.len().max(1) as f32;
                    e += ((m * g) as f64).powi(2) * 4.0;
                    f += 4;
                }
            }
            let mean = e / (w1 - w0).max(1) as f64;
            dbs.push(if mean > 0.0 { 10.0 * mean.log10() } else { -120.0 } as f32);
        }
        let ch_of = |db: f32| if db < -54.0 { '.' } else { char::from(b'1' + (((db + 54.0) / 6.0).floor() as u8).min(8)) };
        let bpb = s.beats_per_bar as usize;
        let lines = dbs
            .chunks(bpb * 8)
            .enumerate()
            .map(|(k, chunk)| {
                let first = k * 8 + 1;
                let last = first + chunk.len().div_ceil(bpb) - 1;
                let body: Vec<String> = chunk.chunks(bpb).map(|bar| bar.iter().map(|d| ch_of(*d)).collect()).collect();
                format!("bars {first}–{last}: {}", body.join(" "))
            })
            .collect();
        Some(LevelMap { track: t.name.clone(), peak_db: dbs.iter().copied().fold(-120.0, f32::max), lines })
    }

    /// The song as the assistant sees it.
    pub fn summary(&self) -> Option<Summary> {
        let s = self.song.as_ref()?;
        let activity = self
            .activity
            .as_ref()
            .map(|a| {
                let bars = s.bar_count() as usize;
                (0..bars.div_ceil(4)).map(|k| format!("bars {}–{}: {}", k * 4 + 1, (k * 4 + 4).min(bars), a.describe(k * 4..(k * 4 + 4).min(bars)))).collect()
            })
            .unwrap_or_default();
        Some(Summary {
            song: s.name.clone(),
            bpm: s.bpm,
            bar1_offset_s: s.bar1_offset_s,
            bars: s.bar_count(),
            tracks: s.tracks.iter().map(|t| format!("{} ({:?}, {:+.1} dB{}{}{})", t.name, t.role, t.gain_db, if t.mute { ", muted" } else { "" }, if t.solo { ", solo" } else { "" }, s.group_of(t).map(|g| format!(", in group {}", g.name)).unwrap_or_default())).collect(),
            sections: s.sections.clone(),
            sync: s.sync.clone(),
            clips: s.tracks.iter().filter_map(|t| describe_clips(s, t, self.file_len(t.id)).map(|d| format!("{}: {d}", t.name))).collect(),
            levels: s.tracks.iter().filter_map(|t| self.level_map(s, t)).collect(),
            level_legend: LEVEL_LEGEND,
            activity,
            loop_bars: self.loop_bars,
            practice: PracticeSummary {
                active: self.practicing,
                count_in_bars: s.practice.count_in_bars,
                count_in_each_pass: s.practice.count_in_each_pass,
                part: s.practice.part.and_then(|id| s.track(id)).map(|t| t.name.clone()),
                part_db: s.practice.part_db,
                speed_percent: (s.practice.speed * 100.0).round(),
                comparing: self.comparing,
            },
        })
    }
}

/// The shortest a section can get by dragging or moving an edge: one bar when snapping to bars,
/// else one beat.
pub fn section_min_len(snap: Snap, beats_per_bar: u32) -> f64 {
    if snap == Snap::Bar { 1.0 } else { 1.0 / beats_per_bar.max(1) as f64 }
}

/// "33", "33.5", "33.25": bars without float noise.
pub fn fmt_bar(b: f64) -> String {
    let r = (b * 1000.0).round() / 1000.0;
    if r.fract() == 0.0 { format!("{r:.0}") } else { format!("{r}").trim_end_matches('0').to_string() }
}

/// Clip edges shorter than this get a tiny fade so a cut never clicks (2 ms at 48 kHz).
const DECLICK_FRAMES: u64 = 96;

/// The audio thread's view of a track's clips: frames, muted clips left out, and a short
/// declick fade on every edge that is a real cut (not where a split left two clips touching,
/// and not at the very start or end of the file).
fn render_clips(clips: &[Clip], file_frames: u64, sr: f64) -> Vec<render::RenderClip> {
    let fr = |s: f64| (s * sr).round().max(0.0) as u64;
    let touches = |a: &Clip, b: &Clip| !a.mute && !b.mute && a.take == b.take && (a.end_s() - b.start_s).abs() < 1e-6 && (a.src_s + a.len_s - b.src_s).abs() < 1e-6 && (a.gain_db - b.gain_db).abs() < 1e-3;
    clips
        .iter()
        .enumerate()
        .filter(|(_, c)| !c.mute)
        .filter_map(|(i, c)| {
            let src = fr(c.src_s);
            let len = fr(c.len_s).min(file_frames.saturating_sub(src));
            if len == 0 {
                return None;
            }
            let joined_before = i > 0 && touches(&clips[i - 1], c) && c.fade_in_s == 0.0 && clips[i - 1].fade_out_s == 0.0;
            let joined_after = clips.get(i + 1).is_some_and(|n| touches(c, n) && c.fade_out_s == 0.0 && n.fade_in_s == 0.0);
            let mut fade_in = fr(c.fade_in_s);
            if !joined_before && src > 0 {
                fade_in = fade_in.max(DECLICK_FRAMES);
            }
            let mut fade_out = fr(c.fade_out_s);
            if !joined_after && src + len < file_frames {
                fade_out = fade_out.max(DECLICK_FRAMES);
            }
            Some(render::RenderClip { start: fr(c.start_s), src, len, fade_in: fade_in.min(len), fade_out: fade_out.min(len), gain: db_to_gain(c.gain_db) })
        })
        .collect()
}

/// A short description of a track's clips for the assistant; `None` when it plays the whole file.
fn describe_clips(s: &Song, t: &starfire_model::Track, file_len: f64) -> Option<String> {
    let c = t.clips();
    if c.len() == 1 && (c[0].start_s == 0.0 && c[0].src_s == 0.0 && (c[0].len_s - file_len).abs() < 1e-6 && c[0].fade_in_s == 0.0 && c[0].fade_out_s == 0.0 && !c[0].mute && c[0].gain_db == 0.0) {
        return None;
    }
    if c.is_empty() {
        return Some("everything cut (silent)".into());
    }
    Some(
        c.iter()
            .map(|c| {
                let mut d = format!("bars {}–{}", fmt_bar(s.s_to_bar(c.start_s)), fmt_bar(s.s_to_bar(c.end_s())));
                if c.mute {
                    d.push_str(" (muted)");
                }
                if c.gain_db != 0.0 {
                    d.push_str(&format!(" {:+.1} dB", c.gain_db));
                }
                if c.fade_in_s > 0.0 {
                    d.push_str(&format!(" fade in {:.0} ms", c.fade_in_s * 1000.0));
                }
                if c.fade_out_s > 0.0 {
                    d.push_str(&format!(" fade out {:.0} ms", c.fade_out_s * 1000.0));
                }
                d
            })
            .collect::<Vec<_>>()
            .join(", "),
    )
}

pub fn db_to_gain(db: f32) -> f32 {
    if db <= -96.0 { 0.0 } else { 10f32.powf(db / 20.0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take_done(track: u32, number: u32, group: u32, start_s: f64, len_s: f64) -> record::TakeDone {
        let frames = (len_s * 48_000.0) as u64;
        record::TakeDone {
            track,
            number,
            group,
            file: format!("audio/Gtr/take-{number}.wav").into(),
            di: format!("audio/Gtr/take-{number}-di.wav").into(),
            start_frame: (start_s * 48_000.0) as u64,
            frames,
            peak_db: -6.0,
            audio: Arc::new(Audio { sample_rate: 48_000, channels: vec![vec![0.1; frames as usize]; 2] }),
        }
    }

    fn empty_song() -> Song {
        Song {
            name: "T".into(),
            album: "A".into(),
            sample_rate: 48_000,
            length_s: 60.0,
            bpm: 120.0,
            beats_per_bar: 4,
            bar1_offset_s: 0.0,
            sync_mode: SyncMode::FixedTempo,
            sync: None,
            tracks: vec![],
            sections: vec![],
            imported_from: None,
            click: Default::default(),
            notes: vec![],
            master_db: -6.0,
            practice: Default::default(),
            groups: Vec::new(),
        }
    }

    #[test]
    fn a_fader_drag_is_one_undo_step() {
        let mut e = Engine::new(std::env::temp_dir().join("starfire-no-album"));
        e.set_autosave(false);
        e.song = Some(Arc::new(empty_song()));
        e.song_dir = Some(std::env::temp_dir());
        e.execute(Command::AddTrack { name: "Gtr".into(), kind: None }, Who::You).unwrap();
        e.execute(Command::AddTrack { name: "Bass".into(), kind: None }, Who::You).unwrap();
        let n = e.history().len();
        for db in [-1.0, -2.5, -4.0] {
            e.execute(Command::SetGain { track: "Gtr".into(), db }, Who::You).unwrap();
        }
        assert_eq!(e.history().len(), n + 1, "one drag, one step");
        assert_eq!(e.history().last().unwrap().label, "Gtr -4.0 dB");
        e.execute(Command::SetGain { track: "Bass".into(), db: -3.0 }, Who::You).unwrap();
        assert_eq!(e.history().len(), n + 2, "another track is its own step");
        e.undo();
        e.undo();
        assert_eq!(e.song().unwrap().tracks.iter().map(|t| t.gain_db).collect::<Vec<_>>(), [0.0, 0.0]);
    }

    #[test]
    fn merging_tracks_bounces_them_into_one_and_undoes() {
        let dir = std::env::temp_dir().join(format!("starfire-merge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = Engine::new(dir.clone());
        e.set_autosave(false);
        let mut song = empty_song();
        song.length_s = 1.0;
        let stem = |id: u32, name: &str, pan: f32, mute: bool| Track { id, name: name.into(), role: Role::Guitar, source: Source::Stem, file: PathBuf::new(), gain_db: -6.0, pan, mute, solo: false, clips: Some(vec![Clip::whole(1.0)]), takes: vec![], group_id: None };
        song.tracks = vec![stem(0, "Drums", 0.0, false), stem(1, "Gtr L", -1.0, false), stem(2, "Gtr R", 1.0, true)];
        song.tracks[0].role = Role::Drums;
        e.song = Some(Arc::new(song));
        e.song_dir = Some(dir.clone());
        for id in 0..3 {
            e.audio.insert(id, Arc::new(project::Audio { sample_rate: 48_000, channels: vec![vec![0.5; 48_000]] }));
        }
        let label = e.execute(Command::MergeTracks { tracks: vec!["gtr l".into(), "Gtr R".into()], name: "Guitars".into(), keep_originals: false }, Who::Ai).unwrap();
        assert_eq!(label, "Merged Gtr L + Gtr R into Guitars");
        let s = e.song().unwrap().clone();
        assert_eq!(s.tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Drums", "Guitars"]);
        let g = &s.tracks[1];
        assert_eq!((g.role, g.gain_db, g.mute), (Role::Guitar, 0.0, false));
        let a = project::read_wav(&dir.join(&g.file)).unwrap();
        // Hard left and hard right at −6 dB, heard although Gtr R was muted.
        let half = 0.5 * 10f32.powf(-6.0 / 20.0) * std::f32::consts::SQRT_2;
        assert!((a.channels[0][100] - half).abs() < 1e-3 && (a.channels[1][100] - half).abs() < 1e-3, "{} {}", a.channels[0][100], a.channels[1][100]);
        e.undo();
        assert_eq!(e.song().unwrap().tracks.len(), 3, "undo brings the originals back");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn groups_keep_their_tracks_together_and_act_on_them() {
        let mut e = Engine::new(std::env::temp_dir().join("starfire-no-album"));
        e.set_autosave(false);
        let mut song = empty_song();
        let tr = |id: u32, name: &str| Track { id, name: name.into(), role: Role::Guitar, source: Source::Stem, file: PathBuf::new(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: Some(vec![Clip::whole(1.0)]), takes: vec![], group_id: None };
        song.tracks = vec![tr(0, "Gtr L"), tr(1, "Drums"), tr(2, "Gtr R"), tr(3, "Bass")];
        e.song = Some(Arc::new(song));
        e.song_dir = Some(std::env::temp_dir());
        for id in 0..4 {
            e.audio.insert(id, Arc::new(project::Audio { sample_rate: 48_000, channels: vec![vec![0.5; 48_000]] }));
        }
        let order = |e: &Engine| e.song().unwrap().tracks.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
        e.execute(Command::GroupTracks { tracks: vec!["Gtr L".into(), "Gtr R".into()], group: "Guitars".into() }, Who::You).unwrap();
        assert_eq!(order(&e), ["Gtr L", "Gtr R", "Drums", "Bass"], "a group's tracks sit side by side");
        e.execute(Command::GroupTracks { tracks: vec!["Bass".into()], group: "guitars".into() }, Who::You).unwrap();
        assert_eq!(order(&e), ["Gtr L", "Gtr R", "Bass", "Drums"], "joining goes after the last member");
        assert_eq!(e.song().unwrap().groups.len(), 1);

        // Group level adds to each track; group mute silences them; group solo plays them all.
        e.execute(Command::SetGroup { group: "Guitars".into(), name: None, db: Some(-6.0), pan: None, mute: None, solo: None, folded: None }, Who::You).unwrap();
        let s = e.song().unwrap().clone();
        let gains: Vec<f32> = e.mix_tracks(&s, None).iter().map(|t| t.gain).collect();
        assert!((gains[0] - db_to_gain(-6.0)).abs() < 1e-6 && (gains[3] - 1.0).abs() < 1e-6, "{gains:?}");
        e.execute(Command::SetGroup { group: "Guitars".into(), name: None, db: None, pan: None, mute: None, solo: Some(true), folded: None }, Who::You).unwrap();
        let s = e.song().unwrap().clone();
        let heard: Vec<bool> = e.mix_tracks(&s, None).iter().map(|t| t.gain > 0.0).collect();
        assert_eq!(heard, [true, true, true, false], "a soloed group plays all its tracks, nothing else");
        e.execute(Command::SetGroup { group: "Guitars".into(), name: None, db: None, pan: None, mute: Some(true), solo: Some(false), folded: None }, Who::You).unwrap();
        let s = e.song().unwrap().clone();
        let heard: Vec<bool> = e.mix_tracks(&s, None).iter().map(|t| t.gain > 0.0).collect();
        assert_eq!(heard, [false, false, false, true]);

        e.execute(Command::UngroupTracks { tracks: vec!["Gtr L".into()] }, Who::You).unwrap();
        assert_eq!(order(&e), ["Gtr R", "Bass", "Gtr L", "Drums"], "an ungrouped track lands just after its old group");
        e.execute(Command::UngroupTracks { tracks: vec!["Gtr R".into(), "Bass".into()] }, Who::You).unwrap();
        assert!(e.song().unwrap().groups.is_empty(), "an emptied group goes away");
        e.undo();
        e.undo();
        assert_eq!(e.song().unwrap().members(e.song().unwrap().groups[0].id).count(), 3, "undo brings the group back");
        e.execute(Command::DeleteGroup { group: "Guitars".into() }, Who::You).unwrap();
        assert!(e.song().unwrap().groups.is_empty() && e.song().unwrap().tracks.iter().all(|t| t.group_id.is_none()));
    }

    #[test]
    fn takes_play_where_they_were_recorded_and_can_be_picked_deleted_and_undone() {
        let mut e = Engine::new(std::env::temp_dir().join("starfire-no-album"));
        e.set_autosave(false);
        e.song = Some(Arc::new(Song {
            name: "T".into(),
            album: "A".into(),
            sample_rate: 48_000,
            length_s: 60.0,
            bpm: 120.0,
            beats_per_bar: 4,
            bar1_offset_s: 0.0,
            sync_mode: SyncMode::FixedTempo,
            sync: None,
            tracks: vec![],
            sections: vec![],
            imported_from: None,
            click: Default::default(),
            notes: vec![],
            master_db: -6.0,
            practice: Default::default(),
            groups: Vec::new(),
        }));
        e.song_dir = Some(std::env::temp_dir());
        e.execute(Command::AddTrack { name: "Gtr".into(), kind: None }, Who::You).unwrap();
        let id = e.armed().unwrap();
        // Three passes over bars 5–9 (8 s at 120 BPM from 8 s); the last is cut short.
        e.add_take(take_done(id, 1, 1, 8.0, 8.0)).unwrap();
        e.add_take(take_done(id, 2, 1, 8.0, 8.0)).unwrap();
        let m = e.add_take(take_done(id, 3, 1, 8.0, 2.0)).unwrap();
        assert!(m.contains("short"), "{m}");
        let t = e.song().unwrap().track(id).unwrap().clone();
        assert_eq!(t.takes.len(), 3);
        assert_eq!(t.clips().len(), 1);
        assert_eq!(t.take_at(9.0), Some(2), "the last full pass plays");
        // It reaches the audio thread from the take's audio.
        assert_eq!(e.render.load().tracks.len(), 1);
        assert_eq!(e.render.load().tracks[0].clips[0].start, 8 * 48_000);

        e.execute(Command::PickTake { track: "Gtr".into(), take: 1 }, Who::You).unwrap();
        assert_eq!(e.song().unwrap().track(id).unwrap().take_at(9.0), Some(1));
        let m = e.execute(Command::DeleteTake { track: "Gtr".into(), take: 1 }, Who::You).unwrap();
        assert!(m.contains("take 3 plays"), "{m}");
        let t = e.song().unwrap().track(id).unwrap();
        assert_eq!(t.takes.len(), 2);
        assert_eq!(t.take_at(8.5), Some(3));
        assert_eq!(t.take_at(11.0), None, "take 3 is short: the rest of the loop is empty");
        e.undo();
        assert_eq!(e.song().unwrap().track(id).unwrap().take_at(9.0), Some(1), "undo brings take 1 back");

        // A second run elsewhere leaves the first one alone.
        e.add_take(take_done(id, 4, 2, 20.0, 4.0)).unwrap();
        let t = e.song().unwrap().track(id).unwrap();
        assert_eq!((t.take_at(9.0), t.take_at(21.0)), (Some(1), Some(4)));
        assert_eq!(e.render.load().tracks.len(), 2, "one render track per take that plays");
        assert!(e.execute(Command::AddTrack { name: "gtr".into(), kind: None }, Who::You).is_err(), "names are unique");
    }

    #[test]
    fn a_split_plays_seamlessly_but_a_cut_gets_a_declick() {
        let sr = 48_000.0;
        let mut c = vec![Clip::whole(10.0)];
        clip_edit::split(&mut c, 4.0);
        let r = render_clips(&c, 480_000, sr);
        assert_eq!((r[0].fade_in, r[0].fade_out, r[1].fade_in, r[1].fade_out), (0, 0, 0, 0), "no dip at a split");
        clip_edit::cut(&mut c, 4.0, 5.0);
        let r = render_clips(&c, 480_000, sr);
        assert_eq!((r[0].fade_out, r[1].start, r[1].fade_in), (DECLICK_FRAMES, 240_000, DECLICK_FRAMES));
        assert_eq!(r[1].fade_out, 0, "the file's own end needs none");
        clip_edit::mute(&mut c, 6.0, 7.0, true);
        assert_eq!(render_clips(&c, 480_000, sr).len(), 3, "the muted clip is left out");
    }

    #[test]
    fn positions_read_like_the_user_says_them() {
        use starfire_model::{Click, Section, SyncMode};
        // 120 BPM, 4/4, bar 1 at 1 s: a bar is 2 s, a beat 0.5 s.
        let sec = |name: &str, a, b| Section { name: name.into(), start_bar: a, end_bar: b, note: String::new() };
        let s = Song {
            name: "T".into(),
            album: "A".into(),
            sample_rate: 48_000,
            length_s: 200.0,
            bpm: 120.0,
            beats_per_bar: 4,
            bar1_offset_s: 1.0,
            sync_mode: SyncMode::FixedTempo,
            sync: None,
            tracks: vec![],
            sections: vec![sec("Pre-Chorus", 9.0, 13.0), sec("Chorus 1", 13.0, 21.0)],
            imported_from: None,
            click: Click::default(),
            notes: vec![],
            master_db: -6.0,
            practice: Default::default(),
            groups: Vec::new(),
        };
        let at = |t: &str| resolve_pos(&s, &Pos::At(t.into())).unwrap();
        assert_eq!(resolve_pos(&s, &Pos::Bar(2.5)).unwrap(), 4.0);
        assert_eq!(at("chorus 1"), 25.0);
        assert_eq!(at("Chorus 1+2s"), 27.0);
        assert_eq!(at("Chorus 1 + 2 seconds"), 27.0);
        assert_eq!(at("Chorus 1 end-4 beats"), 39.0);
        assert_eq!(at("end of Pre-Chorus"), 25.0);
        assert_eq!(at("Pre-Chorus+1 bar"), 19.0);
        assert_eq!(at("bar 33+500ms"), 65.5);
        assert_eq!(at("1:23.5"), 83.5);
        assert_eq!(at("83.5s-1.5s"), 82.0);
        assert_eq!(at("song end"), 200.0);
        assert!(resolve_pos(&s, &Pos::At("Bridge".into())).unwrap_err().contains("Chorus 1"));
        assert!(resolve_pos(&s, &Pos::At("Chorus 1+2".into())).is_err());
        // JSON takes numbers or text.
        let c: Command = serde_json::from_str(r#"{"cmd":"fade","track":"Vocals","direction":"out","from":"Chorus 1+2s","to":33.5}"#).unwrap();
        assert!(matches!(c, Command::Fade { to: Pos::Bar(_), .. }));
    }

    #[test]
    fn bars_print_without_float_noise() {
        assert_eq!(fmt_bar(33.0), "33");
        assert_eq!(fmt_bar(33.5), "33.5");
        assert_eq!(fmt_bar(32.999_999_9), "33");
    }
}
